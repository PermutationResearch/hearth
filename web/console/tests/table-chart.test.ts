// @vitest-environment node
import { describe, expect, it } from "vitest";
import { Worker } from "node:worker_threads";
import { changeLabel, formatValue, planChart, readNumber, ticks } from "../src/tableChart";

describe("reading a cell as a number", () => {
  it("reads durations, sizes, money, percentages, scores and counts", () => {
    expect(readNumber("7m 48s")).toEqual({ n: 468, unit: "duration" });
    expect(readNumber("7m48s")).toEqual({ n: 468, unit: "duration" });
    expect(readNumber("10,176s")).toEqual({ n: 10176, unit: "duration" });
    expect(readNumber("120 ms")).toEqual({ n: 0.12, unit: "duration" });
    expect(readNumber("1.5 min")).toEqual({ n: 90, unit: "duration" });
    expect(readNumber("8.9 GB")).toEqual({ n: 8.9e9, unit: "bytes" });
    expect(readNumber("809 MB")).toEqual({ n: 809e6, unit: "bytes" });
    expect(readNumber("$0.30")).toEqual({ n: 0.3, unit: "money" });
    expect(readNumber("−$1.2k")).toEqual({ n: -1200, unit: "money" });
    expect(readNumber("41%")).toEqual({ n: 41, unit: "percent" });
    expect(readNumber("12/12")).toEqual({ n: 12, unit: "score", total: 12 });
    expect(readNumber("23×")).toEqual({ n: 23, unit: "factor" });
    expect(readNumber("1,232")).toEqual({ n: 1232, unit: "count" });
    expect(readNumber("−0.256")).toEqual({ n: -0.256, unit: "count" });
  });

  it("keeps a single letter's case: minutes are m, millions are M", () => {
    expect(readNumber("5m")).toEqual({ n: 300, unit: "duration" });
    expect(readNumber("1.36M")).toEqual({ n: 1.36e6, unit: "count" });
    expect(readNumber("85.0k")).toEqual({ n: 85000, unit: "count" });
  });

  it("leaves text as text", () => {
    for (const cell of ["Gemini 3 Flash", "tern 0.7.0 (9ca00e4)", "", "v1.2.3", "high", "3 apples"]) {
      expect(readNumber(cell), cell).toBeNull();
    }
  });
});

describe("choosing the chart a table asks for", () => {
  it("charts rows that are metrics as the change between two columns (your screenshot)", () => {
    const table = {
      head: ["", "0.7.0 cold", "0.7.1 warm"],
      rows: [
        ["Wall time", "7m 48s", "5m 14s"],
        ["CPU time (user)", "10,176s", "5,131s"],
        ["Build units", "935", "40"],
        ["Avg threads busy (of 40)", "22.6", "16.8"],
        ["Peak memory (one process)", "8.9 GB", "9.1 GB"],
        ["tern binary", "809 MB", "810 MB"],
      ],
    };
    expect(planChart(table)).toEqual({ kind: "change", label: 0, before: 1, after: 2 });
  });

  it("says each change as the screenshot does", () => {
    expect(changeLabel(468, 314)).toBe("−33%");
    expect(changeLabel(10176, 5131)).toBe("−50%");
    expect(changeLabel(935, 40)).toBe("23× less");
    expect(changeLabel(8.9, 9.1)).toBe("+2%");
    expect(changeLabel(809, 810)).toBe("same");
    expect(changeLabel(10, 250)).toBe("25× more");
  });

  it("puts measures of one unit on one plot and other units on their own", () => {
    const table = {
      head: ["Model", "p50", "p99", "Cost"],
      rows: [
        ["Gemini 3 Flash", "120 ms", "410 ms", "$0.30"],
        ["Grok Code Fast", "95 ms", "380 ms", "$0.20"],
        ["Kimi K2", "210 ms", "1.2 s", "$0.60"],
      ],
    };
    expect(planChart(table)).toEqual({
      kind: "bars",
      label: 0,
      panels: [
        { unit: "duration", series: [1, 2] },
        { unit: "money", series: [3] },
      ],
    });
  });

  it("draws shares, progress, lines over ordered rows, and signed values", () => {
    expect(
      planChart({ head: ["Harness", "Share"], rows: [["Claude Code", "51%"], ["Codex", "28%"], ["Other", "21%"]] }),
    ).toEqual({ kind: "share", label: 0, series: 1 });
    expect(planChart({ head: ["Check", "Passed"], rows: [["unit", "12/12"], ["e2e", "5/6"], ["lint", "3/3"]] })).toEqual({
      kind: "progress",
      label: 0,
      series: 1,
    });
    expect(
      planChart({
        head: ["Date", "Turns"],
        rows: [["2026-09-01", "120"], ["2026-09-08", "180"], ["2026-09-15", "260"], ["2026-09-22", "410"]],
      }),
    ).toEqual({ kind: "line", label: 0, series: [1] });
    expect(
      planChart({ head: ["Team", "Delta"], rows: [["a", "-12"], ["b", "30"], ["c", "-4"], ["d", "8"]] }),
    ).toEqual({ kind: "diverging", label: 0, series: 1 });
  });

  it("draws nothing when a chart would say nothing the table does not", () => {
    // Identifiers and settings.
    expect(planChart({ head: ["Port", "Name"], rows: [["8080", "api"], ["5432", "db"], ["6379", "cache"]] }).kind).toBe("none");
    // Too few rows.
    expect(planChart({ head: ["Name", "Size"], rows: [["a", "1 MB"], ["b", "2 MB"]] }).kind).toBe("none");
    // Values that barely differ.
    expect(planChart({ head: ["Run", "Time"], rows: [["x", "100 s"], ["y", "100 s"], ["z", "99 s"]] }).kind).toBe("none");
    // Text only.
    expect(planChart({ head: ["File", "Owner"], rows: [["a.rs", "ann"], ["b.rs", "bo"], ["c.rs", "cy"]] }).kind).toBe("none");
  });
});

describe("axis values", () => {
  it("formats values in their unit and picks clean ticks", () => {
    expect(formatValue(468, "duration")).toBe("7.8 min");
    expect(formatValue(0.12, "duration")).toBe("120 ms");
    expect(formatValue(8.9e9, "bytes")).toBe("8.9 GB");
    expect(formatValue(1500, "count")).toBe("1.5K");
    expect(formatValue(0.3, "money")).toBe("$0.30");
    expect(ticks(0, 410)).toEqual([0, 200, 400, 600]);
    expect(ticks(-12, 30)).toEqual([-20, 0, 20, 40]);
  });
});


describe("untrusted numeric table boundaries", () => {
  const huge = `17${"0".repeat(307)}`;
  const tiny = `0.${"0".repeat(322)}5`;
  const padded = `8${"0".repeat(307)}`;

  it("rejects non-finite parses, scaled underflow and invalid score ratios", () => {
    for (const cell of ["9".repeat(400), `$${huge}b`, `${huge} TB`, `${huge} h`, `${tiny} ms`, "1/0", `${huge}/${tiny}`]) {
      expect(readNumber(cell), cell).toBeNull();
    }
    expect(readNumber("0/12")).toEqual({ n: 0, unit: "score", total: 12 });
  });

  it("leaves unsafe persisted ranges and ratios as readable tables", () => {
    const ordered = (values: string[]) => ({ head: ["Run", "Value"], rows: values.map((v, i) => [`step-${i}`, v]) });
    for (const values of [["0", "1", huge, "2"], [`-${huge}`, "0", huge, "1"], [`-${padded}`, "0", padded, "1"], [tiny, tiny, tiny, tiny], ["1", "2", "3", "9".repeat(400)]]) {
      expect(planChart(ordered(values)), JSON.stringify(values)).toEqual({ kind: "none" });
    }
    expect(planChart({ head: ["Metric", "Before", "After"], rows: [["Size", "1 B", `${huge} B`], ["Time", `${tiny} s`, "1 s"]] })).toEqual({ kind: "none" });
  });

  it("bounds tick generation even for overflowing endpoints and adversarial counts", async () => {
    const worker = new Worker(`const { parentPort } = require("node:worker_threads"); const ticks = ${ticks.toString()}; parentPort.postMessage([[0, 1.7e308], [-1.7e308, 1.7e308], [0, Number.MIN_VALUE], [0, Infinity], [NaN, 1], [0, 1, 0], [0, 1, 1e9]].map(a => ticks(...a)));`, { eval: true, resourceLimits: { maxOldGenerationSizeMb: 32 } });
    let timer: ReturnType<typeof setTimeout>;
    try {
      const results = await new Promise<number[][]>((resolve, reject) => {
        timer = setTimeout(() => reject(new Error("tick generation exceeded its one-second bound")), 1000);
        worker.once("message", resolve);
        worker.once("error", reject);
      });
      for (const values of results) {
        expect(values.length).toBeLessThanOrEqual(256);
        expect(values.every(Number.isFinite)).toBe(true);
        expect(values.every((value, i) => i === 0 || value > values[i - 1])).toBe(true);
      }
    } finally {
      clearTimeout(timer!);
      await worker.terminate();
    }
  });
});

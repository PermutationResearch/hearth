/**
 * Charts for the numeric tables in a reply (docs/plans/console-c2-chat.md
 * C2-D7): read each cell as a number with a unit, then choose the chart the
 * table asks for by local rules, after the `dataviz` skill's method. Pure, so
 * it is tested without a browser. The table stays beside the chart as its
 * table view.
 */

export type Unit = "duration" | "bytes" | "money" | "percent" | "score" | "factor" | "count";

/** A cell read as a number: seconds for durations, bytes for sizes. */
export interface Num {
  n: number;
  unit: Unit;
  /** For a score ("12/12"), its total. */
  total?: number;
}

const DURATION: Record<string, number> = {
  ms: 0.001,
  s: 1,
  sec: 1,
  secs: 1,
  second: 1,
  seconds: 1,
  m: 60,
  min: 60,
  mins: 60,
  minute: 60,
  minutes: 60,
  h: 3600,
  hr: 3600,
  hrs: 3600,
  hour: 3600,
  hours: 3600,
  d: 86400,
  day: 86400,
  days: 86400,
};

const BYTES: Record<string, number> = {
  b: 1,
  kb: 1e3,
  mb: 1e6,
  gb: 1e9,
  tb: 1e12,
  kib: 1024,
  mib: 1024 ** 2,
  gib: 1024 ** 3,
  tib: 1024 ** 4,
};

const SCALE: Record<string, number> = { k: 1e3, m: 1e6, b: 1e9 };

const NUMBER = String.raw`[+-]?\d[\d,]*(?:\.\d+)?|[+-]?\.\d+`;
const SCORE = new RegExp(`^(${NUMBER})\\s*/\\s*(${NUMBER})$`);
const PERCENT = new RegExp(`^(${NUMBER})\\s*%$`);
const MONEY = new RegExp(`^([+-]?)[$€£]\\s*(${NUMBER})\\s*([kmb])?$`, "i");
const BYTE_VALUE = new RegExp(`^(${NUMBER})\\s*(b|kb|mb|gb|tb|kib|mib|gib|tib)$`, "i");
const FACTOR = new RegExp(`^(${NUMBER})\\s*[×x]$`, "i");
const DURATION_PART = new RegExp(`(${NUMBER})\\s*([a-z]+)`, "gi");
const COUNT = new RegExp(`^(${NUMBER})\\s*([kmb])?$`, "i");
const NONZERO_DIGIT = /[1-9]/;
const WHITESPACE = /\s+/g;
const DATE = /^\d{4}-\d{2}(-\d{2})?$/;
const VERSION = /^v?\d+(\.\d+)+$/;

function num(text: string): number {
  const n = Number(text.replaceAll(",", ""));
  return n === 0 && NONZERO_DIGIT.test(text) ? NaN : n;
}

function scaled(n: number, factor: number): number {
  const result = n * factor;
  return n !== 0 && result === 0 ? NaN : result;
}

function safeNumber(value: Num): boolean {
  if (!Number.isFinite(value.n)) return false;
  if (value.total === undefined) return true;
  const ratio = value.n / value.total;
  return Number.isFinite(value.total) && value.total > 0 && Number.isFinite(ratio) && (value.n === 0 || ratio !== 0);
}

/** A cell as a representable number with its unit, or null. */
export function readNumber(cell: string): Num | null {
  const value = parseNumber(cell);
  return value && safeNumber(value) ? value : null;
}

function parseNumber(cell: string): Num | null {
  const t = cell
    .trim()
    .replaceAll("−", "-")
    .replace(WHITESPACE, " ");
  if (!t) return null;
  let m = SCORE.exec(t);
  if (m) return { n: num(m[1]), unit: "score", total: num(m[2]) };
  m = PERCENT.exec(t);
  if (m) return { n: num(m[1]), unit: "percent" };
  m = MONEY.exec(t);
  if (m) return { n: scaled((m[1] === "-" ? -1 : 1) * num(m[2]), m[3] ? SCALE[m[3].toLowerCase()] : 1), unit: "money" };
  m = BYTE_VALUE.exec(t);
  if (m) return { n: scaled(num(m[1]), BYTES[m[2].toLowerCase()]), unit: "bytes" };
  m = FACTOR.exec(t);
  if (m) return { n: num(m[1]), unit: "factor" };
  // Durations, alone or compound: "120 ms", "1.2 s", "7m 48s", "1h 2m". A
  // single letter keeps its case: "5m" is minutes, "1.36M" a million.
  const parts = [...t.matchAll(DURATION_PART)];
  if (parts.length > 0 && parts.map((p) => p[0]).join("").replaceAll(" ", "") === t.replaceAll(" ", "")) {
    const units = parts.map((p) => (p[2].length === 1 ? DURATION[p[2]] : DURATION[p[2].toLowerCase()]));
    if (units.every((u) => u !== undefined)) {
      return { n: parts.reduce((sum, p, i) => sum + scaled(num(p[1]), units[i] as number), 0), unit: "duration" };
    }
  }
  m = COUNT.exec(t);
  if (m) return { n: scaled(num(m[1]), m[2] ? SCALE[m[2].toLowerCase()] : 1), unit: "count" };
  return null;
}

export interface Table {
  head: string[];
  rows: string[][];
}

interface Column {
  index: number;
  name: string;
  values: (Num | null)[];
  /** The unit every value shares, or null when the column mixes them. */
  unit: Unit | null;
}

export type Plan =
  | { kind: "none" }
  /** One bar chart per unit: one bar per row, or up to four grouped. */
  | { kind: "bars"; label: number; panels: { unit: Unit; series: number[] }[] }
  /** Rows are metrics; two columns are before and after (a factor chart). */
  | { kind: "change"; label: number; before: number; after: number }
  | { kind: "share"; label: number; series: number }
  | { kind: "line"; label: number; series: number[] }
  | { kind: "progress"; label: number; series: number }
  | { kind: "diverging"; label: number; series: number };

/** Columns that name or number rows, or hold settings: never charted. */
const IDENTIFIER = /^(#|no\.?|id|ids?|rank|index|idx|port|pid|row|line|code|sha|commit|version|v)$/i;
/** A first column that orders the rows in time or sequence. */
const ORDERED = /^(date|day|days|week|weeks|month|months|year|years|quarter|time|hour|run|runs|step|steps|build|release|iteration|epoch|version|commit)$/i;

function columnsOf(table: Table): Column[] {
  return table.head.map((name, index) => {
    const values = table.rows.map((r) => readNumber(r[index] ?? ""));
    const units = new Set(values.filter((v): v is Num => v !== null).map((v) => v.unit));
    return { index, name: name.trim(), values, unit: units.size === 1 ? [...units][0] : null };
  });
}

/** A column is a measure when nearly every cell reads as a number. */
function isMeasure(c: Column, rows: number): boolean {
  if (IDENTIFIER.test(c.name)) return false;
  const read = c.values.filter((v) => v !== null).length;
  return read >= 2 && read >= Math.ceil(rows * 0.8);
}

function isOrdered(label: Column, table: Table): boolean {
  if (ORDERED.test(label.name)) return true;
  const cells = table.rows.map((r) => (r[label.index] ?? "").trim());
  return cells.every((c) => DATE.test(c) || VERSION.test(c));
}

/** The chart a table asks for, by the job its numbers do. */
export function planChart(table: Table): Plan {
  const rows = table.rows.length;
  if (rows < 2 || rows > 40 || table.head.length < 2) return { kind: "none" };
  // Unsafe numeric input is not a missing cell: keep the original table.
  for (const row of table.rows) {
    for (const cell of row) {
      const value = parseNumber(cell);
      if (value && !safeNumber(value)) return { kind: "none" };
    }
  }
  const columns = columnsOf(table);
  const measures = columns.filter((c) => isMeasure(c, rows));
  if (measures.length === 0) return { kind: "none" };
  const values = measures.flatMap(c => c.values.flatMap(v => v ? [v.n] : []));
  if (ticks(Math.min(...values), Math.max(...values)).length < 2) return { kind: "none" };
  const label = columns.find((c) => !measures.includes(c))?.index ?? -1;

  // Rows are metrics, each in its own unit, compared across two columns:
  // the change from one to the other ("7m 48s → 5m 14s").
  if (measures.length === 2) {
    const [a, b] = measures;
    const rowWise = table.rows.every((_, i) => {
      const x = a.values[i];
      const y = b.values[i];
      return x !== null && y !== null && x.unit === y.unit && x.n > 0 && y.n > 0;
    });
    if (rowWise && (a.unit === null || b.unit === null)) {
      if (!table.rows.every((_, i) => {
        const ratio = b.values[i]!.n / a.values[i]!.n;
        return ratio > 0 && Number.isFinite(ratio) && Number.isFinite(1 / ratio)
          && Number.isFinite(10 ** Math.ceil(Math.abs(Math.log10(ratio))));
      })) return { kind: "none" };
      return { kind: "change", label, before: a.index, after: b.index };
    }
  }
  // Past here every measure must keep one unit down its column.
  const usable = measures.filter((c) => c.unit !== null);
  if (usable.length === 0 || rows < 3) return { kind: "none" };
  const first = usable[0];

  if (usable.length === 1 && first.unit === "score") return { kind: "progress", label, series: first.index };
  if (usable.length === 1 && first.unit === "percent") {
    const sum = first.values.reduce((s, v) => s + (v?.n ?? 0), 0);
    if (sum >= 95 && sum <= 105 && first.values.every((v) => (v?.n ?? 0) >= 0)) {
      return { kind: "share", label, series: first.index };
    }
  }
  const labelColumn = columns.find((c) => c.index === label);
  if (labelColumn && rows >= 4 && isOrdered(labelColumn, table)) {
    const unit = first.unit;
    const series = usable.filter((c) => c.unit === unit).slice(0, 4).map((c) => c.index);
    return { kind: "line", label, series };
  }
  if (usable.length === 1) {
    const ns = first.values.map((v) => v?.n ?? 0);
    if (Math.min(...ns) < 0 && Math.max(...ns) > 0) return { kind: "diverging", label, series: first.index };
  }
  // Bars: one panel per unit, never two scales on one plot; at most four
  // series per panel and four panels.
  const panels: { unit: Unit; series: number[] }[] = [];
  for (const c of usable) {
    if (c.unit === "score") continue;
    const panel = panels.find((p) => p.unit === c.unit);
    if (panel) {
      if (panel.series.length < 4) panel.series.push(c.index);
    } else if (panels.length < 4) {
      panels.push({ unit: c.unit as Unit, series: [c.index] });
    }
  }
  if (panels.length === 0) return { kind: "none" };
  // A bar chart of values that barely differ says nothing the table doesn't.
  const spread = panels.some((p) =>
    p.series.some((s) => {
      const ns = columns[s].values.map((v) => v?.n ?? 0);
      const max = Math.max(...ns);
      return max > 0 && Math.min(...ns) / max < 0.97;
    }),
  );
  return spread ? { kind: "bars", label, panels } : { kind: "none" };
}

/** "−33%", "23× less", "+2%", "same": the change from `before` to `after`. */
export function changeLabel(before: number, after: number): string {
  const r = after / before;
  if (Math.abs(r - 1) < 0.005) return "same";
  if (r < 1) return r <= 0.1 ? `${Math.round(1 / r)}× less` : `−${Math.round((1 - r) * 100)}%`;
  return r >= 10 ? `${Math.round(r)}× more` : `+${Math.round((r - 1) * 100)}%`;
}

/** A value for an axis or a label, in its unit: 1.2K, 3.4 s, 8.9 GB, $0.30. */
export function formatValue(v: number, unit: Unit): string {
  const compact = (x: number) =>
    Math.abs(x) >= 1e9
      ? `${trim(x / 1e9)}B`
      : Math.abs(x) >= 1e6
        ? `${trim(x / 1e6)}M`
        : Math.abs(x) >= 1e3
          ? `${trim(x / 1e3)}K`
          : trim(x);
  switch (unit) {
    case "percent":
      return `${trim(v)}%`;
    case "money":
      return `${v < 0 ? "−" : ""}$${Math.abs(v) >= 1e3 ? compact(Math.abs(v)) : Math.abs(v).toFixed(Math.abs(v) < 10 ? 2 : 0)}`;
    case "factor":
      return `${trim(v)}×`;
    case "bytes":
      return v >= 1e12 ? `${trim(v / 1e12)} TB` : v >= 1e9 ? `${trim(v / 1e9)} GB` : v >= 1e6 ? `${trim(v / 1e6)} MB` : v >= 1e3 ? `${trim(v / 1e3)} KB` : `${trim(v)} B`;
    case "duration":
      return v >= 3600 ? `${trim(v / 3600)} h` : v >= 60 ? `${trim(v / 60)} min` : v >= 1 ? `${trim(v)} s` : `${trim(v * 1000)} ms`;
    default:
      return compact(v);
  }
}

function trim(x: number): string {
  const abs = Math.abs(x);
  const digits = abs >= 100 ? 0 : abs >= 10 ? 1 : 2;
  return Number(x.toFixed(digits)).toLocaleString("en-US", { maximumFractionDigits: digits });
}

/** Clean axis ticks from 0 (or the minimum) to just past the maximum. */
export function ticks(min: number, max: number, count = 4): number[] {
  if (!Number.isFinite(min) || !Number.isFinite(max) || min > max || !Number.isSafeInteger(count) || count < 1 || count > 128) return [];
  const lo = Math.min(0, min);
  const span = max - lo || 1;
  const raw = span / count;
  const mag = 10 ** Math.floor(Math.log10(raw));
  if (!Number.isFinite(span) || !Number.isFinite(mag) || mag <= 0 || raw <= 0) return [];
  const step = [1, 2, 2.5, 5, 10].map((f) => f * mag).find((s) => s >= raw) ?? raw;
  const start = Math.floor(lo / step) * step;
  const end = max + step * 0.999;
  if (!Number.isFinite(step) || !Number.isFinite(start) || !Number.isFinite(end)) return [];
  const out: number[] = [];
  // Indexing avoids accumulated rounding stalls; the explicit cap is the
  // termination guarantee even if a future scale change breaks our bounds.
  for (let i = 0; i < 256; i++) {
    const value = start + i * step;
    if (!Number.isFinite(value)) return [];
    if (value > end) {
      const range = out.length > 1 ? out[out.length - 1] - out[0] : 0;
      return Number.isFinite(range) ? out : [];
    }
    const tick = Number(value.toPrecision(12));
    if (!Number.isFinite(tick) || (out.length > 0 && tick <= out[out.length - 1])) return [];
    out.push(tick);
  }
  return [];
}

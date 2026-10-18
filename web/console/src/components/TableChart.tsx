import { type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { type Num, type Plan, type Table, type Unit, changeLabel, formatValue, planChart, readNumber, ticks } from "../tableChart";

/**
 * The chart under a numeric table in a reply (C2-D7), drawn from the parsed
 * cells: the table above it is its table view. Marks follow the `dataviz`
 * method: thin bars with a 4px rounded data-end, 2px lines, hairline grid,
 * one axis per plot, series colours in a fixed order, text in text colours,
 * values labelled at the tips, and a tooltip on every mark.
 */
export function TableChart({ table }: { table: Table }) {
  const plan = useMemo(() => planChart(table), [table]);
  const ref = useRef<HTMLElement>(null);
  const width = useWidth(ref);
  if (plan.kind === "none") return null;
  return (
    <figure className="table-chart" ref={ref}>
      <Chart plan={plan} table={table} width={width} />
    </figure>
  );
}

/** The figure's width, kept current; 640 where nothing measures (tests). */
function useWidth(ref: React.RefObject<HTMLElement | null>): number {
  const [width, setWidth] = useState(640);
  useEffect(() => {
    const el = ref.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => {
      const w = Math.round(entry.contentRect.width);
      if (w > 0) setWidth(w);
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [ref]);
  return width;
}

const ROW = 26;
const CHAR = 6.6;
const VALUE = 64;

function Chart({ plan, table, width }: { plan: Exclude<Plan, { kind: "none" }>; table: Table; width: number }) {
  const labels = table.rows.map((r, i) => (plan.label >= 0 ? (r[plan.label] ?? "").trim() : String(i + 1)));
  const read = (column: number) => table.rows.map((r) => readNumber(r[column] ?? ""));
  const name = (column: number) => table.head[column]?.trim() || `Column ${column + 1}`;
  switch (plan.kind) {
    case "bars":
      return (
        <>
          {plan.panels.map((panel, p) => (
            <Bars
              key={p}
              labels={labels}
              unit={panel.unit}
              series={panel.series.map((s) => ({ name: name(s), values: read(s) }))}
              offset={plan.panels.slice(0, p).reduce((n, q) => n + q.series.length, 0)}
              width={width}
              titled={plan.panels.length > 1 || panel.series.length === 1}
            />
          ))}
        </>
      );
    case "change":
      return (
        <Change
          labels={labels}
          before={read(plan.before)}
          after={read(plan.after)}
          beforeText={table.rows.map((r) => (r[plan.before] ?? "").trim())}
          afterText={table.rows.map((r) => (r[plan.after] ?? "").trim())}
          names={[name(plan.before), name(plan.after)]}
          width={width}
        />
      );
    case "line":
      return (
        <Line labels={labels} series={plan.series.map((s) => ({ name: name(s), values: read(s) }))} width={width} />
      );
    case "share":
      return <Share labels={labels} values={read(plan.series)} title={name(plan.series)} width={width} />;
    case "progress":
      return <Progress labels={labels} values={read(plan.series)} title={name(plan.series)} width={width} />;
    case "diverging":
      return <Diverging labels={labels} values={read(plan.series)} title={name(plan.series)} width={width} />;
  }
}

/** A bar with a 4px rounded data-end and a square base. */
function barPath(x: number, y: number, w: number, h: number, toLeft = false): string {
  const r = Math.max(0, Math.min(4, h / 2, w));
  if (toLeft) {
    return `M${x + w},${y}h${-(w - r)}a${r},${r} 0 0 0 ${-r},${r}v${h - 2 * r}a${r},${r} 0 0 0 ${r},${r}h${w - r}z`;
  }
  return `M${x},${y}h${w - r}a${r},${r} 0 0 1 ${r},${r}v${h - 2 * r}a${r},${r} 0 0 1 ${-r},${r}h${-(w - r)}z`;
}

function labelWidth(labels: string[], width: number): number {
  const longest = Math.max(...labels.map((l) => l.length), 4);
  return Math.round(Math.min(Math.max(longest * CHAR + 10, 64), width * 0.38));
}

function fit(label: string, room: number): string {
  const chars = Math.floor(room / CHAR);
  return label.length <= chars ? label : `${label.slice(0, Math.max(1, chars - 1))}…`;
}

function Legend({ names, offset = 0 }: { names: string[]; offset?: number }) {
  return (
    <ul className="tc-legend">
      {names.map((n, i) => (
        <li key={n + i}>
          <span className={`tc-swatch c${((offset + i) % 8) + 1}`} aria-hidden="true" />
          {n}
        </li>
      ))}
    </ul>
  );
}

function Svg({ height, width, label, children }: { height: number; width: number; label: string; children: ReactNode }) {
  return (
    <svg role="img" aria-label={label} width={width} height={height} viewBox={`0 0 ${width} ${height}`}>
      {children}
    </svg>
  );
}

function Bars({
  labels,
  unit,
  series,
  offset,
  width,
  titled,
}: {
  labels: string[];
  unit: Unit;
  series: { name: string; values: (Num | null)[] }[];
  offset: number;
  width: number;
  titled: boolean;
}) {
  const left = labelWidth(labels, width);
  const plot = Math.max(40, width - left - VALUE);
  const max = Math.max(...series.flatMap((s) => s.values.map((v) => Math.max(0, v?.n ?? 0))), 0) || 1;
  const bar = series.length === 1 ? 12 : 8;
  const row = series.length === 1 ? ROW : 8 + series.length * (bar + 2);
  const height = labels.length * row + 4;
  return (
    <div className="tc-panel">
      {titled && series.length === 1 && <p className="tc-title">{series[0].name}</p>}
      {series.length > 1 && <Legend names={series.map((s) => s.name)} offset={offset} />}
      <Svg height={height} width={width} label={`Bar chart of ${series.map((s) => s.name).join(", ")} by row`}>
        <line className="tc-base" x1={left} x2={left} y1={0} y2={height} />
        {labels.map((label, i) => {
          const top = i * row + (row - series.length * (bar + 2) + 2) / 2;
          return (
            <g key={i}>
              <text className="tc-label" x={left - 8} y={i * row + row / 2} textAnchor="end" dominantBaseline="central">
                {fit(label, left - 12)}
              </text>
              {series.map((s, k) => {
                const v = s.values[i];
                if (!v) return null;
                const w = Math.max(2, (Math.max(0, v.n) / max) * plot);
                const y = top + k * (bar + 2);
                return (
                  <g key={k}>
                    <path className={`c${((offset + k) % 8) + 1}`} d={barPath(left, y, w, bar)}>
                      <title>{`${label} · ${s.name}: ${formatValue(v.n, unit)}`}</title>
                    </path>
                    <text className="tc-value" x={left + w + 6} y={y + bar / 2} dominantBaseline="central">
                      {formatValue(v.n, unit)}
                    </text>
                  </g>
                );
              })}
            </g>
          );
        })}
      </Svg>
    </div>
  );
}

/** Rows are metrics: how each changed from one column to the other, as a
 * factor on a log scale around 1× (your second screenshot). */
function Change({
  labels,
  before,
  after,
  beforeText,
  afterText,
  names,
  width,
}: {
  labels: string[];
  before: (Num | null)[];
  after: (Num | null)[];
  beforeText: string[];
  afterText: string[];
  names: [string, string];
  width: number;
}) {
  const logs = labels.map((_, i) => Math.log10((after[i]?.n ?? 1) / (before[i]?.n ?? 1)));
  // A side of the axis is drawn only for a change past about ±12%: "+2%"
  // shows as a sliver at 1×, as in the screenshot, not as an empty ×10.
  const small = Math.log10(1.12);
  let lo = Math.min(...logs) < -small ? Math.floor(Math.min(...logs)) : 0;
  let hi = Math.max(...logs) > small ? Math.ceil(Math.max(...logs)) : 0;
  if (lo === 0 && hi === 0) [lo, hi] = [-1, 1];
  const left = labelWidth(labels, width);
  const fromTo = width >= 560 ? 160 : 0;
  const pct = 70;
  const plot = Math.max(60, width - left - pct - fromTo - 12);
  const x = (l: number) => left + ((l - lo) / (hi - lo)) * plot;
  const height = labels.length * ROW + 22;
  const tickLabel = (k: number) => (k === 0 ? "1×" : k < 0 ? `÷${10 ** -k}` : `×${10 ** k}`);
  return (
    <div className="tc-panel">
      <p className="tc-title">
        {names[0]} → {names[1]}
      </p>
      <Svg height={height} width={width} label={`Change from ${names[0]} to ${names[1]}, by row, on a log scale`}>
        {Array.from({ length: hi - lo + 1 }, (_, j) => lo + j).map((k) => (
          <g key={k}>
            <line className={k === 0 ? "tc-base" : "tc-grid"} x1={x(k)} x2={x(k)} y1={0} y2={labels.length * ROW} />
            <text className="tc-tick" x={x(k)} y={labels.length * ROW + 14} textAnchor="middle">
              {tickLabel(k)}
            </text>
          </g>
        ))}
        {labels.map((label, i) => {
          const b = before[i];
          const a = after[i];
          if (!a || !b) return null;
          const x0 = x(0);
          const x1 = x(logs[i]);
          const w = Math.max(2, Math.abs(x1 - x0));
          const y = i * ROW + (ROW - 12) / 2;
          const text = changeLabel(b.n, a.n);
          return (
            <g key={i}>
              <text className="tc-label" x={left - 8} y={i * ROW + ROW / 2} textAnchor="end" dominantBaseline="central">
                {fit(label, left - 12)}
              </text>
              <path className="c1" d={barPath(Math.min(x0, x1), y, w, 12, x1 < x0)}>
                <title>{`${label}: ${beforeText[i]} → ${afterText[i]} (${text})`}</title>
              </path>
              <text className="tc-value strong" x={left + plot + 12} y={i * ROW + ROW / 2} dominantBaseline="central">
                {text}
              </text>
              {fromTo > 0 && (
                <text className="tc-value" x={left + plot + 12 + pct} y={i * ROW + ROW / 2} dominantBaseline="central">
                  {fit(`${beforeText[i]} → ${afterText[i]}`, fromTo)}
                </text>
              )}
            </g>
          );
        })}
      </Svg>
    </div>
  );
}

function Line({ labels, series, width }: { labels: string[]; series: { name: string; values: (Num | null)[] }[]; width: number }) {
  const unit = series[0].values.find((v) => v)?.unit ?? "count";
  const all = series.flatMap((s) => s.values.filter((v): v is Num => v !== null).map((v) => v.n));
  const t = ticks(Math.min(...all), Math.max(...all));
  const lo = t[0];
  const hi = t[t.length - 1];
  const left = Math.max(...t.map((v) => formatValue(v, unit).length)) * CHAR + 10;
  const right = 16;
  const top = 10;
  const plotH = 170;
  const height = top + plotH + 26;
  const plotW = Math.max(60, width - left - right);
  const x = (i: number) => left + (labels.length === 1 ? plotW / 2 : (i / (labels.length - 1)) * plotW);
  const y = (v: number) => top + plotH * (1 - (v - lo) / (hi - lo || 1));
  const every = Math.max(1, Math.ceil(labels.length / Math.max(1, Math.floor(plotW / 72))));
  return (
    <div className="tc-panel">
      {series.length > 1 ? <Legend names={series.map((s) => s.name)} /> : <p className="tc-title">{series[0].name}</p>}
      <Svg height={height} width={width} label={`Line chart of ${series.map((s) => s.name).join(", ")} over ${labels.length} rows`}>
        {t.map((v) => (
          <g key={v}>
            <line className={v === lo ? "tc-base" : "tc-grid"} x1={left} x2={left + plotW} y1={y(v)} y2={y(v)} />
            <text className="tc-tick" x={left - 8} y={y(v)} textAnchor="end" dominantBaseline="central">
              {formatValue(v, unit)}
            </text>
          </g>
        ))}
        {labels.map((label, i) =>
          i % every === 0 || i === labels.length - 1 ? (
            <text key={i} className="tc-tick" x={x(i)} y={top + plotH + 16} textAnchor="middle">
              {fit(label, 72)}
            </text>
          ) : null,
        )}
        {series.map((s, k) => {
          const points = s.values.map((v, i) => (v ? `${x(i)},${y(v.n)}` : null)).filter(Boolean);
          return (
            <g key={k}>
              <polyline className={`line l${k + 1}`} points={points.join(" ")} />
              {s.values.map((v, i) =>
                v ? (
                  <circle key={i} className={`dot c${k + 1}`} cx={x(i)} cy={y(v.n)} r={4}>
                    <title>{`${labels[i]} · ${s.name}: ${formatValue(v.n, unit)}`}</title>
                  </circle>
                ) : null,
              )}
            </g>
          );
        })}
      </Svg>
    </div>
  );
}

function Share({ labels, values, title, width }: { labels: string[]; values: (Num | null)[]; title: string; width: number }) {
  const total = values.reduce((s, v) => s + (v?.n ?? 0), 0) || 1;
  // Eight colours at most; the rest fold into "Other".
  const parts = labels.map((label, i) => ({ label, n: values[i]?.n ?? 0 }));
  const shown = parts.length > 8 ? [...parts.slice(0, 7), { label: "Other", n: parts.slice(7).reduce((s, p) => s + p.n, 0) }] : parts;
  let at = 0;
  return (
    <div className="tc-panel">
      <p className="tc-title">{title}</p>
      <Svg height={20} width={width} label={`${title}: share of each row`}>
        {shown.map((p, i) => {
          const w = (p.n / total) * width;
          const x = at;
          at += w;
          return (
            <rect key={i} className={p.label === "Other" && i === 7 ? "tc-other" : `c${i + 1}`} x={x + (i > 0 ? 1 : 0)} y={0} width={Math.max(0, w - (i > 0 ? 2 : 0))} height={20} rx={i === 0 || i === shown.length - 1 ? 4 : 0}>
              <title>{`${p.label}: ${formatValue(p.n, "percent")}`}</title>
            </rect>
          );
        })}
      </Svg>
      <ul className="tc-legend">
        {shown.map((p, i) => (
          <li key={i}>
            <span className={`tc-swatch ${p.label === "Other" && i === 7 ? "tc-other" : `c${i + 1}`}`} aria-hidden="true" />
            {p.label} <span className="tc-num">{formatValue(p.n, "percent")}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

function Progress({ labels, values, title, width }: { labels: string[]; values: (Num | null)[]; title: string; width: number }) {
  const left = labelWidth(labels, width);
  const plot = Math.max(40, width - left - VALUE);
  const height = labels.length * ROW;
  return (
    <div className="tc-panel">
      <p className="tc-title">{title}</p>
      <Svg height={height} width={width} label={`${title}: progress of each row`}>
        {labels.map((label, i) => {
          const v = values[i];
          if (!v) return null;
          const share = v.total ? Math.min(1, Math.max(0, v.n / v.total)) : 0;
          const y = i * ROW + (ROW - 8) / 2;
          return (
            <g key={i}>
              <text className="tc-label" x={left - 8} y={i * ROW + ROW / 2} textAnchor="end" dominantBaseline="central">
                {fit(label, left - 12)}
              </text>
              <rect className="tc-track" x={left} y={y} width={plot} height={8} rx={4} />
              {share > 0 && (
                <path className="c1" d={barPath(left, y, Math.max(2, share * plot), 8)}>
                  <title>{`${label}: ${v.n}/${v.total}`}</title>
                </path>
              )}
              <text className="tc-value" x={left + plot + 8} y={i * ROW + ROW / 2} dominantBaseline="central">
                {`${v.n}/${v.total}`}
              </text>
            </g>
          );
        })}
      </Svg>
    </div>
  );
}

/** Signed values around zero: two poles that read as opposite. */
function Diverging({ labels, values, title, width }: { labels: string[]; values: (Num | null)[]; title: string; width: number }) {
  const unit = values.find((v) => v)?.unit ?? "count";
  const ns = values.map((v) => v?.n ?? 0);
  const left = labelWidth(labels, width);
  const plot = Math.max(60, width - left - VALUE * 2);
  const lo = Math.min(0, ...ns);
  const hi = Math.max(0, ...ns);
  const x = (v: number) => left + VALUE + ((v - lo) / (hi - lo || 1)) * plot;
  const height = labels.length * ROW;
  return (
    <div className="tc-panel">
      <p className="tc-title">{title}</p>
      <Svg height={height} width={width} label={`${title}: above and below zero, by row`}>
        <line className="tc-base" x1={x(0)} x2={x(0)} y1={0} y2={height} />
        {labels.map((label, i) => {
          const v = values[i];
          if (!v) return null;
          const x0 = x(0);
          const x1 = x(v.n);
          const w = Math.max(2, Math.abs(x1 - x0));
          const y = i * ROW + (ROW - 12) / 2;
          const negative = v.n < 0;
          return (
            <g key={i}>
              <text className="tc-label" x={left - 8} y={i * ROW + ROW / 2} textAnchor="end" dominantBaseline="central">
                {fit(label, left - 12)}
              </text>
              <path className={negative ? "c8" : "c1"} d={barPath(Math.min(x0, x1), y, w, 12, negative)}>
                <title>{`${label}: ${formatValue(v.n, unit)}`}</title>
              </path>
              <text
                className="tc-value"
                x={negative ? Math.min(x0, x1) - 6 : x0 + w + 6}
                y={i * ROW + ROW / 2}
                textAnchor={negative ? "end" : "start"}
                dominantBaseline="central"
              >
                {formatValue(v.n, unit)}
              </text>
            </g>
          );
        })}
      </Svg>
    </div>
  );
}

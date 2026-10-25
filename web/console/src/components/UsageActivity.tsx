import { Activity, ArrowUpRight } from "lucide-react";
import { Link } from "react-router";
import type { UsageGroup } from "../telemetry";

/** Plot only recorded ledger days. No synthetic history or cost estimate. */
export function UsageActivity({ groups }: { groups: UsageGroup[] }) {
  const days = new Map<string, number>();
  for (const group of groups) days.set(group.day, (days.get(group.day) ?? 0) + group.requests);
  const daily = [...days].sort(([a], [b]) => a.localeCompare(b));
  const total = daily.reduce((sum, [, count]) => sum + count, 0);
  if (!total) return <div className="console-empty usage-empty">
    <span className="console-empty-symbol" aria-hidden="true"><Activity size={26} strokeWidth={1.25} /></span>
    <h3>No activity in this period</h3><p>Agent calls will appear here as you work. Choose another period or start a conversation.</p>
    <Link className="console-text-link" to="/">Open workspace<ArrowUpRight size={14} aria-hidden="true" /></Link>
  </div>;
  const buckets = new Map<string, number>();
  for (const [day, count] of daily) {
    const key = daily.length > 60 ? day.slice(0, 7) : day;
    buckets.set(key, (buckets.get(key) ?? 0) + count);
  }
  const points = [...buckets];
  const max = Math.max(...points.map(([, count]) => count), 1);
  const width = 720, height = 128, step = width / points.length;
  const barWidth = Math.min(step * .72, 34);
  const date = (day: string) => new Date(`${day.length === 7 ? `${day}-01` : day}T00:00:00Z`).toLocaleDateString(undefined, { month: "short", ...(day.length === 10 ? { day: "numeric" } : {}), timeZone: "UTC" });
  return <div className="usage-plot">
    <div className="usage-plot-caption"><span><i aria-hidden="true" />Requests</span><span>{daily.length > 60 ? "Monthly totals" : "Recorded days"} · UTC</span></div>
    <svg viewBox={`0 0 ${width} ${height}`} preserveAspectRatio="none" role="img" aria-label={`Recorded requests: ${total.toLocaleString()} across ${daily.length} ${daily.length === 1 ? "day" : "days"}, UTC`}>
      {[0, 0.5, 1].map(tick => <line key={tick} className="usage-gridline" x1="0" y1={8 + tick * 118} x2={width} y2={8 + tick * 118} />)}
      {points.map(([day, count], index) => <rect key={day} className="usage-bar" x={index * step + (step - barWidth) / 2} y={height - count / max * 112} width={barWidth} height={count / max * 112} rx={Math.min(3, step * .1)}><title>{date(day)}: {count.toLocaleString()} requests</title></rect>)}
    </svg>
    <div className="usage-plot-axis"><span>{date(points[0][0])}</span><span>{date(points[points.length - 1][0])}</span></div>
  </div>;
}

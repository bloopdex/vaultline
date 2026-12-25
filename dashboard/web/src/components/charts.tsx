import { useMemo } from "react";
import {
  Bar,
  BarChart,
  CartesianGrid,
  Line,
  LineChart,
  ResponsiveContainer,
  Scatter,
  ScatterChart,
  Tooltip as RTooltip,
  XAxis,
  YAxis,
} from "recharts";
import { backupBuckets, opTime, type AppOp } from "../lib/domain";
import { dayLabel, duration } from "../lib/format";
import { useTheme } from "../lib/theme";
import type { HistoryOp } from "../lib/types";
import { EmptyState } from "./ui/feedback";
import { BarChart3 } from "lucide-react";

/** Token colors resolved for the current theme (SVG attributes cannot rely on CSS variables everywhere). */
function useColors() {
  const { resolved } = useTheme();
  return useMemo(() => {
    const css = getComputedStyle(document.documentElement);
    const get = (name: string, fallback: string) => css.getPropertyValue(name).trim() || fallback;
    return {
      ok: get("--ok", "#15803d"),
      fail: get("--fail", "#b91c1c"),
      warn: get("--warn", "#b45309"),
      primary: get("--chart-1", "#4f46e5"),
      grid: get("--border", "#e4e4e7"),
      text: get("--fg-muted", "#52525b"),
      bg: get("--bg", "#ffffff"),
    };
    // resolved: recompute when the theme changes
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [resolved]);
}

const axis = (color: string) => ({ stroke: color, fontSize: 11, tickLine: false, axisLine: false });

function tooltipStyle(c: ReturnType<typeof useColors>) {
  return {
    contentStyle: { background: c.bg, border: `1px solid ${c.grid}`, borderRadius: 8, fontSize: 12 },
    labelStyle: { color: c.text },
  };
}

export function BackupOutcomesChart({ ops, days = 30 }: { ops: HistoryOp[]; days?: number }) {
  const c = useColors();
  const data = useMemo(() => backupBuckets(ops, days).map((b) => ({ ...b, label: dayLabel(b.date) })), [ops, days]);
  const total = data.reduce(
    (a, b) => ({ s: a.s + b.success, f: a.f + b.failed, o: a.o + b.other }),
    { s: 0, f: 0, o: 0 },
  );
  if (total.s + total.f + total.o === 0) {
    return <EmptyState icon={BarChart3} title="No backups in the last 30 days" className="h-48" />;
  }
  const summary = `Backups over the last ${days} days: ${total.s} succeeded, ${total.f} failed, ${total.o} partial or interrupted.`;
  return (
    <div role="img" aria-label={summary} className="h-48 w-full">
      <ResponsiveContainer width="100%" height="100%">
        <BarChart data={data} margin={{ top: 4, right: 4, bottom: 0, left: -24 }}>
          <CartesianGrid vertical={false} stroke={c.grid} />
          <XAxis dataKey="label" {...axis(c.text)} interval="preserveStartEnd" minTickGap={24} />
          <YAxis allowDecimals={false} {...axis(c.text)} />
          <RTooltip cursor={{ fill: c.grid, opacity: 0.4 }} {...tooltipStyle(c)} />
          <Bar dataKey="success" name="Succeeded" stackId="a" fill={c.ok} radius={[0, 0, 0, 0]} />
          <Bar dataKey="other" name="Partial / interrupted" stackId="a" fill={c.warn} />
          <Bar dataKey="failed" name="Failed" stackId="a" fill={c.fail} radius={[3, 3, 0, 0]} />
        </BarChart>
      </ResponsiveContainer>
      <figcaption className="sr-only">{summary}</figcaption>
    </div>
  );
}

export function DurationChart({ ops, kind = "backup" }: { ops: HistoryOp[]; kind?: string }) {
  const c = useColors();
  const data = useMemo(
    () =>
      ops
        .filter((o) => o.kind === kind && o.duration_ms != null && opTime(o))
        .sort((a, b) => (opTime(a) ?? "").localeCompare(opTime(b) ?? ""))
        .slice(-60)
        .map((o) => ({ t: dayLabel(new Date(opTime(o)!)), seconds: Math.round((o.duration_ms ?? 0) / 100) / 10, status: o.status })),
    [ops, kind],
  );
  if (data.length < 2) {
    return <EmptyState icon={BarChart3} title="Not enough runs to show a trend" className="h-48" />;
  }
  const max = Math.max(...data.map((d) => d.seconds));
  const summary = `Duration of the last ${data.length} ${kind} runs; the longest took ${duration(max * 1000)}.`;
  return (
    <div role="img" aria-label={summary} className="h-48 w-full">
      <ResponsiveContainer width="100%" height="100%">
        <LineChart data={data} margin={{ top: 4, right: 8, bottom: 0, left: -16 }}>
          <CartesianGrid vertical={false} stroke={c.grid} />
          <XAxis dataKey="t" {...axis(c.text)} interval="preserveStartEnd" minTickGap={24} />
          <YAxis unit=" s" {...axis(c.text)} />
          <RTooltip {...tooltipStyle(c)} formatter={(v) => [duration(Number(v) * 1000), "Duration"]} />
          <Line type="monotone" dataKey="seconds" stroke={c.primary} strokeWidth={2} dot={false} />
        </LineChart>
      </ResponsiveContainer>
      <figcaption className="sr-only">{summary}</figcaption>
    </div>
  );
}

/** The verification level each backup or verification reached, over time. */
export function LevelTimeline({ ops }: { ops: Array<HistoryOp | AppOp> }) {
  const c = useColors();
  const data = useMemo(
    () =>
      ops
        .filter((o) => (o.kind === "backup" || o.kind === "verify") && opTime(o))
        .map((o) => ({
          x: new Date(opTime(o)!).getTime(),
          level: o.status === "success" ? (o.level_reached ?? 1) : 0,
          kind: o.kind,
        })),
    [ops],
  );
  if (data.length === 0) return <EmptyState icon={BarChart3} title="No backups or verifications recorded" className="h-48" />;
  const failed = data.filter((d) => d.level === 0).length;
  const summary = `${data.length} backups and verifications; ${failed} failed (shown at level 0).`;
  return (
    <div role="img" aria-label={summary} className="h-48 w-full">
      <ResponsiveContainer width="100%" height="100%">
        <ScatterChart margin={{ top: 4, right: 8, bottom: 0, left: -24 }}>
          <CartesianGrid vertical={false} stroke={c.grid} />
          <XAxis
            dataKey="x"
            type="number"
            domain={["dataMin", "dataMax"]}
            tickFormatter={(v: number) => dayLabel(new Date(v))}
            {...axis(c.text)}
          />
          <YAxis dataKey="level" domain={[0, 6]} ticks={[0, 1, 2, 3, 4, 5, 6]} tickFormatter={(v: number) => (v ? `L${v}` : "fail")} {...axis(c.text)} />
          <RTooltip {...tooltipStyle(c)} labelFormatter={() => ""} formatter={(v, name) => (name === "x" ? [new Date(Number(v)).toLocaleString(), "Time"] : [v ? `L${v}` : "failed", "Level"])} />
          <Scatter data={data.filter((d) => d.kind === "backup")} name="Backup" fill={c.primary} />
          <Scatter data={data.filter((d) => d.kind === "verify")} name="Verification" fill={c.ok} shape="diamond" />
        </ScatterChart>
      </ResponsiveContainer>
      <figcaption className="sr-only">{summary}</figcaption>
    </div>
  );
}

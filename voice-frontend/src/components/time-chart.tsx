"use client";

import { Area, AreaChart, CartesianGrid, Line, LineChart, XAxis, YAxis } from "recharts";

import { ChartContainer, ChartLegend, ChartLegendContent, ChartTooltip, ChartTooltipContent, type ChartConfig } from "@/components/ui/chart";

export interface Series {
  key: string;
  label: string;
  /** A chart token, e.g. "var(--chart-1)". */
  color: string;
}

function hms(t: number): string {
  return new Date(t).toLocaleTimeString("en-IN", { hour: "numeric", minute: "2-digit", second: "2-digit" });
}

/**
 * A live time series (one y-axis). Lines by default; `stacked` draws
 * stacked areas for parts of a whole. A legend appears for 2+ series;
 * hover shows a crosshair with every value at that moment.
 */
export function TimeChart({
  data,
  series,
  stacked,
  format = (v) => String(v),
  yMax,
  integer,
  className = "h-48",
}: {
  data: ({ t: number } & Record<string, number>)[];
  series: Series[];
  stacked?: boolean;
  format?: (v: number) => string;
  /** Fixed top of the axis (e.g. the CPU limit), so the line shows headroom. */
  yMax?: number;
  integer?: boolean;
  className?: string;
}) {
  const config = Object.fromEntries(series.map((s) => [s.key, { label: s.label, color: s.color }])) satisfies ChartConfig;
  const common = {
    data,
    margin: { left: 4, right: 8, top: 8, bottom: 0 },
  };
  const axes = (
    <>
      <CartesianGrid vertical={false} strokeWidth={1} />
      <XAxis dataKey="t" type="number" scale="time" domain={["dataMin", "dataMax"]} tickLine={false} axisLine={false} tickMargin={8} minTickGap={48} tickFormatter={hms} />
      <YAxis
        tickLine={false}
        axisLine={false}
        width={52}
        allowDecimals={!integer}
        domain={[0, yMax ?? "auto"]}
        tickFormatter={(v: number) => format(v)}
      />
      <ChartTooltip
        cursor={{ strokeWidth: 1 }}
        content={
          <ChartTooltipContent
            labelFormatter={(_, p) => hms(Number(p?.[0]?.payload?.t ?? 0))}
            formatter={(value, name) => (
              <div className="flex w-full items-center justify-between gap-4">
                <span className="flex items-center gap-1.5 text-muted-foreground">
                  <span className="size-2.5 rounded-[2px]" style={{ background: `var(--color-${String(name)})` }} />
                  {config[String(name)]?.label}
                </span>
                <span className="font-mono font-medium tabular-nums">{format(Number(value))}</span>
              </div>
            )}
          />
        }
      />
      {series.length > 1 && <ChartLegend content={<ChartLegendContent />} />}
    </>
  );
  return (
    <ChartContainer config={config} className={`aspect-auto w-full ${className}`}>
      {stacked ? (
        <AreaChart {...common}>
          {axes}
          {series.map((s) => (
            <Area
              key={s.key}
              dataKey={s.key}
              type="linear"
              stackId="a"
              stroke={`var(--color-${s.key})`}
              strokeWidth={2}
              fill={`var(--color-${s.key})`}
              fillOpacity={0.35}
              isAnimationActive={false}
              dot={false}
            />
          ))}
        </AreaChart>
      ) : (
        <LineChart {...common}>
          {axes}
          {series.map((s) => (
            <Line key={s.key} dataKey={s.key} type="linear" stroke={`var(--color-${s.key})`} strokeWidth={2} dot={false} isAnimationActive={false} />
          ))}
        </LineChart>
      )}
    </ChartContainer>
  );
}

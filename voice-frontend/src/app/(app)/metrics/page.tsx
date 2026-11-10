"use client";

import { useEffect, useMemo, useRef, useState } from "react";

import { ErrorAlert, LoadingBlock, PageHeader, StatTile } from "@/components/common";
import { TimeChart, type Series } from "@/components/time-chart";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from "@/components/ui/table";
import { Tabs, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { apiGet } from "@/lib/api";
import { bytes, inr } from "@/lib/format";
import type { MetricsResponse, OrgMetricSample, ServerMetricSample } from "@/lib/types";

/** Samples kept in the page: 30 minutes at one per 2 s. */
const KEEP = 900;

/** Call stages grouped into five parts of a whole (one chart colour each). */
const GROUPS: { key: string; label: string; stages: string[]; color: string }[] = [
  { key: "ai", label: "With AI", stages: ["ai"], color: "var(--chart-1)" },
  { key: "staff", label: "With staff", stages: ["talking"], color: "var(--chart-3)" },
  { key: "waiting", label: "Waiting for staff", stages: ["queue", "offered", "ringing_staff"], color: "var(--chart-4)" },
  { key: "menu", label: "In a menu", stages: ["menu", "message", "voicemail"], color: "var(--chart-5)" },
  { key: "connecting", label: "Connecting", stages: ["starting", "dialing", "ringing"], color: "var(--chart-2)" },
];
const STAGE_SERIES: Series[] = GROUPS.map(({ key, label, color }) => ({ key, label, color }));

function grouped(s: OrgMetricSample) {
  const row: { t: number } & Record<string, number> = { t: s.t };
  for (const g of GROUPS) row[g.key] = g.stages.reduce((n, st) => n + (s.stages[st] ?? 0), 0);
  return row;
}

function uptime(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  return d > 0 ? `${d}d ${h}h` : h > 0 ? `${h}h ${m}m` : `${m}m`;
}

function append<T extends { t: number }>(old: T[], add: T[]): T[] {
  const next = old.concat(add);
  return next.length > KEEP ? next.slice(next.length - KEEP) : next;
}

/** Polls GET /v1/metrics, asking only for samples newer than the last one. */
function useMetrics() {
  const [data, setData] = useState<MetricsResponse | null>(null);
  const [error, setError] = useState<unknown>(null);
  const last = useRef(0);

  useEffect(() => {
    let stop = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    async function poll() {
      try {
        const r = await apiGet<MetricsResponse>(`metrics?since=${last.current}`);
        if (stop) return;
        const lastT = r.server?.samples.at(-1)?.t ?? r.org.samples.at(-1)?.t;
        if (lastT) last.current = lastT;
        setError(null);
        setData((old) =>
          !old
            ? r
            : {
                ...r,
                org: { ...r.org, samples: append(old.org.samples, r.org.samples) },
                server: r.server && { ...r.server, samples: append(old.server?.samples ?? [], r.server.samples) },
              },
        );
      } catch (e) {
        if (!stop) setError(e);
      }
      if (!stop) timer = setTimeout(poll, 2000);
    }
    void poll();
    return () => {
      stop = true;
      clearTimeout(timer);
    };
  }, []);
  return { data, error };
}

export default function MetricsPage() {
  const { data, error } = useMetrics();
  const [minutes, setMinutes] = useState("5");

  const since = useMemo(() => {
    const newest = data?.org.samples.at(-1)?.t ?? 0;
    return newest - Number(minutes) * 60_000;
  }, [data, minutes]);

  if (!data) {
    return (
      <>
        <PageHeader title="Metrics" description="Live figures, updated every 2 seconds." />
        {error ? <ErrorAlert error={error} title="Could not load metrics" /> : <LoadingBlock rows={4} />}
      </>
    );
  }

  const org = data.org.samples.filter((s) => s.t > since);
  const now = data.org.samples.at(-1);
  const server = data.server;
  const srv = server?.samples.filter((s) => s.t > since) ?? [];
  const sNow = server?.samples.at(-1);

  return (
    <>
      <PageHeader
        title="Metrics"
        description="Live figures, updated every 2 seconds. The server keeps the last 30 minutes."
        actions={
          <Tabs value={minutes} onValueChange={setMinutes}>
            <TabsList>
              <TabsTrigger value="5">5 min</TabsTrigger>
              <TabsTrigger value="15">15 min</TabsTrigger>
              <TabsTrigger value="30">30 min</TabsTrigger>
            </TabsList>
          </Tabs>
        }
      />
      {error ? <ErrorAlert error={error} title="Updates paused: the server did not answer" /> : null}

      <section className="grid gap-4">
        <h2 className="text-lg font-semibold">{server ? "This organisation" : "Your organisation"}</h2>
        <div className="grid grid-cols-2 gap-4 lg:grid-cols-4">
          <StatTile label="Live calls" value={now?.calls ?? 0} />
          <StatTile label="Staff online" value={now?.staff_online ?? 0} sub={`${now?.staff_busy ?? 0} busy with a call`} />
          <StatTile label="Staff connected" value={now?.staff_connected ?? 0} sub="web or app open" />
          <StatTile label="Money set aside" value={inr(now?.held_rupees ?? 0)} sub="for calls in progress" />
        </div>
        <div className="grid gap-4 lg:grid-cols-2">
          <Card>
            <CardHeader>
              <CardTitle>Live calls by stage</CardTitle>
              <CardDescription>Where each call in progress is right now.</CardDescription>
            </CardHeader>
            <CardContent>
              <TimeChart data={org.map(grouped)} series={STAGE_SERIES} stacked integer />
            </CardContent>
          </Card>
          <Card>
            <CardHeader>
              <CardTitle>Staff</CardTitle>
              <CardDescription>Online for calls, and busy with one.</CardDescription>
            </CardHeader>
            <CardContent>
              <TimeChart
                data={org.map((s) => ({ t: s.t, online: s.staff_online, busy: s.staff_busy }))}
                series={[
                  { key: "online", label: "Online", color: "var(--chart-1)" },
                  { key: "busy", label: "Busy", color: "var(--chart-2)" },
                ]}
                integer
              />
            </CardContent>
          </Card>
        </div>
      </section>

      {server && sNow && <ServerSection server={server} samples={srv} now={sNow} />}
    </>
  );
}

function ServerSection({
  server,
  samples,
  now,
}: {
  server: NonNullable<MetricsResponse["server"]>;
  samples: ServerMetricSample[];
  now: ServerMetricSample;
}) {
  const { limits } = server;
  const memPct = limits.memory_bytes ? Math.round((now.memory_bytes / limits.memory_bytes) * 100) : null;
  return (
    <section className="mt-8 grid gap-4">
      <div>
        <h2 className="text-lg font-semibold">Server</h2>
        <p className="text-sm text-muted-foreground">
          Every organisation together. Version {limits.version}, up {uptime(limits.uptime_secs)}. Only you see this part.
        </p>
      </div>
      <div className="grid grid-cols-2 gap-4 lg:grid-cols-5">
        <StatTile label="CPU" value={`${now.cpu_cores.toFixed(2)} cores`} sub={`of ${limits.cpu_cores} available`} />
        <StatTile label="Memory" value={bytes(now.memory_bytes)} sub={memPct !== null ? `${memPct}% of ${bytes(limits.memory_bytes)}` : undefined} />
        <StatTile label="Live calls" value={now.calls} sub={`${now.staff_legs} staff mobiles connected`} />
        <StatTile label="Requests" value={`${now.http_rps.toFixed(1)}/s`} sub={`${now.http_avg_ms.toFixed(0)} ms average`} />
        <StatTile label="Database" value={`${now.db_in_use} in use`} sub={`${now.db_idle} idle · ${limits.db_max} max`} />
      </div>
      <div className="grid gap-4 lg:grid-cols-2">
        <Card>
          <CardHeader>
            <CardTitle>CPU</CardTitle>
            <CardDescription>Cores in use; the top of the chart is everything this server has.</CardDescription>
          </CardHeader>
          <CardContent>
            <TimeChart
              data={samples.map((s) => ({ t: s.t, cpu: s.cpu_cores }))}
              series={[{ key: "cpu", label: "Cores in use", color: "var(--chart-1)" }]}
              yMax={limits.cpu_cores}
              format={(v) => v.toFixed(v < 1 ? 2 : 1)}
            />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Memory</CardTitle>
            <CardDescription>Memory the server process is using.</CardDescription>
          </CardHeader>
          <CardContent>
            <TimeChart
              data={samples.map((s) => ({ t: s.t, mem: s.memory_bytes }))}
              series={[{ key: "mem", label: "Memory", color: "var(--chart-1)" }]}
              format={(v) => bytes(v)}
            />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Live calls, all organisations</CardTitle>
            <CardDescription>Simulated and load-test calls count too.</CardDescription>
          </CardHeader>
          <CardContent>
            <TimeChart data={samples.map(grouped)} series={STAGE_SERIES} stacked integer />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Requests per second</CardTitle>
            <CardDescription>
              API, dashboard and webhooks. Server errors now: {now.http_5xx_per_min.toFixed(0)} a minute.
            </CardDescription>
          </CardHeader>
          <CardContent>
            <TimeChart
              data={samples.map((s) => ({ t: s.t, rps: s.http_rps }))}
              series={[{ key: "rps", label: "Requests/s", color: "var(--chart-1)" }]}
              format={(v) => v.toFixed(1)}
            />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Average response time</CardTitle>
            <CardDescription>Across all requests in each 2-second window.</CardDescription>
          </CardHeader>
          <CardContent>
            <TimeChart
              data={samples.map((s) => ({ t: s.t, ms: s.http_avg_ms }))}
              series={[{ key: "ms", label: "Average", color: "var(--chart-1)" }]}
              format={(v) => `${v.toFixed(0)} ms`}
            />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Database connections</CardTitle>
            <CardDescription>In use out of {server.limits.db_max} allowed.</CardDescription>
          </CardHeader>
          <CardContent>
            <TimeChart
              data={samples.map((s) => ({ t: s.t, db: s.db_in_use }))}
              series={[{ key: "db", label: "In use", color: "var(--chart-1)" }]}
              integer
            />
          </CardContent>
        </Card>
      </div>

      <Card>
        <CardHeader>
          <CardTitle>Organisations right now</CardTitle>
          <CardDescription>Organisations with a call in progress, staff connected or money set aside.</CardDescription>
        </CardHeader>
        <CardContent>
          {server.orgs.length === 0 ? (
            <p className="text-sm text-muted-foreground">Nothing live at the moment.</p>
          ) : (
            <Table>
              <TableHeader>
                <TableRow>
                  <TableHead>Organisation</TableHead>
                  <TableHead className="text-right">Live calls</TableHead>
                  <TableHead className="text-right">Staff online</TableHead>
                  <TableHead className="text-right">Busy</TableHead>
                  <TableHead className="text-right">Set aside</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {server.orgs.map((o) => (
                  <TableRow key={o.id}>
                    <TableCell>{o.name ?? o.id}</TableCell>
                    <TableCell className="text-right tabular-nums">{o.calls}</TableCell>
                    <TableCell className="text-right tabular-nums">{o.staff_online}</TableCell>
                    <TableCell className="text-right tabular-nums">{o.staff_busy}</TableCell>
                    <TableCell className="text-right tabular-nums">{inr(o.held_rupees)}</TableCell>
                  </TableRow>
                ))}
              </TableBody>
            </Table>
          )}
        </CardContent>
      </Card>
    </section>
  );
}

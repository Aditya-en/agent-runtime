"use client";

import {
  Area,
  AreaChart,
  CartesianGrid,
  Line,
  LineChart,
  ResponsiveContainer,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import type { HistoryPoint } from "@/lib/types";

function fmtTime(t: number): string {
  const d = new Date(t);
  return d.toLocaleTimeString([], {
    hour12: false,
    minute: "2-digit",
    second: "2-digit",
  });
}

export function ActivityChart({ points }: { points: HistoryPoint[] }) {
  return (
    <div className="grid gap-4 lg:grid-cols-3">
      <div className="rounded-lg border border-slate-200 bg-white p-4 shadow-sm lg:col-span-2">
        <h3 className="mb-3 text-sm font-semibold text-slate-800">
          Agent States Over Time
        </h3>
        <div className="h-60 w-full">
          <ResponsiveContainer width="100%" height="100%">
            <AreaChart data={points}>
              <CartesianGrid strokeDasharray="3 3" stroke="#e2e8f0" />
              <XAxis
                dataKey="t"
                tickFormatter={fmtTime}
                tick={{ fontSize: 11 }}
              />
              <YAxis tick={{ fontSize: 11 }} />
              <Tooltip labelFormatter={(v) => fmtTime(Number(v))} />
              <Area
                type="monotone"
                dataKey="waiting"
                stackId="1"
                stroke="#7c3aed"
                fill="#ddd6fe"
                isAnimationActive={false}
              />
              <Area
                type="monotone"
                dataKey="ready"
                stackId="1"
                stroke="#d97706"
                fill="#fde68a"
                isAnimationActive={false}
              />
              <Area
                type="monotone"
                dataKey="thinking"
                stackId="1"
                stroke="#2563eb"
                fill="#bfdbfe"
                isAnimationActive={false}
              />
            </AreaChart>
          </ResponsiveContainer>
        </div>
      </div>

      <div className="rounded-lg border border-slate-200 bg-white p-4 shadow-sm">
        <h3 className="mb-3 text-sm font-semibold text-slate-800">
          LLM Throughput
        </h3>
        <div className="h-60 w-full">
          <ResponsiveContainer width="100%" height="100%">
            <LineChart data={points}>
              <CartesianGrid strokeDasharray="3 3" stroke="#e2e8f0" />
              <XAxis
                dataKey="t"
                tickFormatter={fmtTime}
                tick={{ fontSize: 11 }}
              />
              <YAxis yAxisId="left" tick={{ fontSize: 11 }} />
              <YAxis
                yAxisId="right"
                orientation="right"
                tick={{ fontSize: 11 }}
              />
              <Tooltip labelFormatter={(v) => fmtTime(Number(v))} />
              <Line
                yAxisId="left"
                type="monotone"
                dataKey="llm_calls_per_sec"
                name="calls/s"
                stroke="#2563eb"
                dot={false}
                isAnimationActive={false}
              />
              <Line
                yAxisId="right"
                type="monotone"
                dataKey="tokens_per_sec"
                name="tokens/s"
                stroke="#16a34a"
                dot={false}
                isAnimationActive={false}
              />
            </LineChart>
          </ResponsiveContainer>
        </div>
      </div>
    </div>
  );
}

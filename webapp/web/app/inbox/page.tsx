"use client";

import Link from "next/link";
import { useState } from "react";
import { ApiError, completeToolCall, useInbox } from "@/lib/api";

function age(ms: number): string {
  const s = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  return `${Math.floor(m / 60)}h`;
}

export default function InboxPage() {
  const { data, error, isLoading, mutate } = useInbox();
  const [answers, setAnswers] = useState<Record<number, string>>({});
  const [itemErrors, setItemErrors] = useState<Record<number, string>>({});
  const [busyId, setBusyId] = useState<number | null>(null);

  const items = data?.items ?? [];

  async function handleSend(id: number) {
    const text = (answers[id] ?? "").trim();
    if (!text) return;
    setBusyId(id);
    setItemErrors((prev) => {
      const next = { ...prev };
      delete next[id];
      return next;
    });
    try {
      await completeToolCall(id, text);
      await mutate();
    } catch (err) {
      const msg =
        err instanceof ApiError && err.status === 409
          ? "already answered"
          : err instanceof Error
            ? err.message
            : "failed";
      setItemErrors((prev) => ({ ...prev, [id]: msg }));
    } finally {
      setBusyId(null);
    }
  }

  return (
    <div className="space-y-4">
      <h1 className="text-xl font-bold text-slate-900">Human Inbox</h1>

      {error && (
        <div className="rounded-md border border-red-200 bg-red-50 px-4 py-2 text-sm text-red-700">
          API unreachable: {error.message}
        </div>
      )}

      {isLoading && !data ? (
        <div className="h-40 animate-pulse rounded-lg bg-slate-200" />
      ) : items.length === 0 ? (
        <div className="rounded-lg border border-slate-200 bg-white p-8 text-center text-sm text-slate-500">
          No pending questions.
        </div>
      ) : (
        <div className="space-y-3">
          {items.map((item) => (
            <div
              key={item.tool_call_id}
              className="rounded-lg border border-slate-200 bg-white p-4 shadow-sm"
            >
              <div className="flex items-center justify-between text-xs text-slate-500">
                <Link
                  href={`/agent?id=${item.agent_id}`}
                  className="font-mono text-blue-600 hover:underline"
                >
                  Agent #{item.agent_id}
                </Link>
                <span>age: {age(item.created_at)}</span>
              </div>
              <p className="mt-2 text-sm font-medium text-slate-900">
                {item.question}
              </p>
              <div className="mt-3 flex flex-col gap-2 sm:flex-row sm:items-start">
                <textarea
                  rows={2}
                  value={answers[item.tool_call_id] ?? ""}
                  onChange={(e) =>
                    setAnswers((prev) => ({
                      ...prev,
                      [item.tool_call_id]: e.target.value,
                    }))
                  }
                  placeholder="Type your answer..."
                  className="w-full rounded-md border border-slate-300 px-3 py-1.5 text-sm"
                />
                <button
                  type="button"
                  disabled={busyId === item.tool_call_id}
                  onClick={() => handleSend(item.tool_call_id)}
                  className="shrink-0 rounded-md bg-slate-900 px-4 py-2 text-sm font-medium text-white hover:bg-slate-800 disabled:opacity-50"
                >
                  {busyId === item.tool_call_id ? "Sending..." : "Send answer"}
                </button>
              </div>
              {itemErrors[item.tool_call_id] && (
                <p className="mt-1.5 text-xs text-red-600">
                  {itemErrors[item.tool_call_id]}
                </p>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

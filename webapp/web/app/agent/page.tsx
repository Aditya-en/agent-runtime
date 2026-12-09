"use client";

import Link from "next/link";
import { useSearchParams } from "next/navigation";
import { Suspense } from "react";
import { MessageTimeline } from "@/components/MessageTimeline";
import { StatusBadge } from "@/components/StatusBadge";
import { useAgent } from "@/lib/api";

function AgentDetailContent() {
  const searchParams = useSearchParams();
  const id = searchParams.get("id") ?? undefined;
  const { data, error, isLoading } = useAgent(id);

  if (!id) {
    return (
      <div className="rounded-md border border-slate-200 bg-white px-4 py-3 text-sm text-slate-600">
        Missing agent id.{" "}
        <Link href="/agents" className="text-blue-600 hover:underline">
          Back to Agents
        </Link>
      </div>
    );
  }

  if (isLoading && !data) {
    return <div className="h-64 animate-pulse rounded-lg bg-slate-200" />;
  }

  if (error && !data) {
    return (
      <div className="rounded-md border border-red-200 bg-red-50 px-4 py-3 text-sm text-red-700">
        {error.message}
      </div>
    );
  }

  if (!data) return null;

  const { agent, messages, tool_calls } = data;

  return (
    <div className="space-y-6">
      {error && (
        <div className="rounded-md border border-red-200 bg-red-50 px-4 py-2 text-sm text-red-700">
          API unreachable: {error.message}
        </div>
      )}

      <div className="rounded-lg border border-slate-200 bg-white p-4 shadow-sm">
        <div className="flex flex-wrap items-center gap-3">
          <Link
            href="/agents"
            className="text-sm text-slate-500 hover:underline"
          >
            &larr; Agents
          </Link>
          <h1 className="font-mono text-xl font-bold text-slate-900">
            Agent #{agent.id}
          </h1>
          <StatusBadge status={agent.status} />
          <span className="text-sm text-slate-600">
            tenant:{" "}
            <strong className="text-slate-900">{agent.tenant_id}</strong>
          </span>
          <span className="text-sm text-slate-600">
            turns: <strong>{agent.turns}</strong>
          </span>
          <span className="text-sm text-slate-600">
            retries: <strong>{agent.retry_count}</strong>
          </span>
        </div>
        {agent.error && (
          <div className="mt-3 rounded bg-red-50 px-3 py-2 text-sm text-red-700">
            Error: {agent.error}
          </div>
        )}
      </div>

      <MessageTimeline messages={messages} toolCalls={tool_calls} />
    </div>
  );
}

export default function AgentDetailPage() {
  return (
    <Suspense
      fallback={<div className="h-64 animate-pulse rounded-lg bg-slate-200" />}
    >
      <AgentDetailContent />
    </Suspense>
  );
}

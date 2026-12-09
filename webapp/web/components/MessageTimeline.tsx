"use client";

import { useState } from "react";
import type { Message, ToolCallInfo } from "@/lib/types";

export function MessageTimeline({
  messages,
  toolCalls,
}: {
  messages: Message[];
  toolCalls: ToolCallInfo[];
}) {
  const [showSystem, setShowSystem] = useState(false);

  const tcById = new Map<number, ToolCallInfo>();
  for (const tc of toolCalls) {
    tcById.set(tc.id, tc);
  }

  const toolMsgByCallId = new Map<number, Message>();
  for (const m of messages) {
    if (m.role === "tool" && m.tool_call_id !== undefined) {
      toolMsgByCallId.set(m.tool_call_id, m);
    }
  }

  return (
    <div className="space-y-3">
      {messages.map((m, i) => {
        if (m.role === "tool") {
          return null;
        }
        if (m.role === "system") {
          return (
            <div
              key={i}
              className="rounded-lg border border-slate-200 bg-slate-50 p-3 text-sm"
            >
              <button
                type="button"
                onClick={() => setShowSystem((s) => !s)}
                className="flex w-full items-center justify-between text-xs font-semibold uppercase tracking-wide text-slate-500"
              >
                <span>System</span>
                <span>{showSystem ? "Hide" : "Show"}</span>
              </button>
              {showSystem && (
                <pre className="mt-2 whitespace-pre-wrap font-sans text-slate-700">
                  {m.content}
                </pre>
              )}
            </div>
          );
        }

        return (
          <div
            key={i}
            className={`rounded-lg border p-4 text-sm ${
              m.role === "user"
                ? "border-blue-200 bg-blue-50/50"
                : "border-slate-200 bg-white"
            }`}
          >
            <div className="mb-1 text-xs font-semibold uppercase tracking-wide text-slate-500">
              {m.role}
            </div>
            {m.content && (
              <pre className="whitespace-pre-wrap font-sans text-slate-900">
                {m.content}
              </pre>
            )}
            {m.tool_calls && m.tool_calls.length > 0 && (
              <div className="mt-3 space-y-2">
                {m.tool_calls.map((tc) => {
                  const info = tcById.get(tc.id);
                  const toolMsg = toolMsgByCallId.get(tc.id);
                  const status = info?.status ?? "pending";
                  return (
                    <div
                      key={tc.id}
                      className="rounded-md border border-slate-200 bg-slate-50 p-2.5 text-xs"
                    >
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="rounded bg-slate-800 px-2 py-0.5 font-mono font-medium text-white">
                          {tc.name}
                        </span>
                        <code className="text-slate-600">
                          {JSON.stringify(tc.args)}
                        </code>
                        <span className="ml-auto flex items-center gap-1.5">
                          {status === "pending" && (
                            <span className="inline-block h-3 w-3 animate-spin rounded-full border-2 border-violet-600 border-t-transparent" />
                          )}
                          <span
                            className={`font-medium ${
                              status === "completed"
                                ? "text-green-700"
                                : status === "failed"
                                  ? "text-red-700"
                                  : "text-violet-700"
                            }`}
                          >
                            {status === "pending" ? "waiting" : status}
                          </span>
                        </span>
                      </div>
                      {(toolMsg?.content ?? info?.result) && (
                        <pre className="mt-2 max-h-40 overflow-y-auto whitespace-pre-wrap rounded border border-slate-200 bg-white p-2 font-mono text-xs text-slate-800">
                          {toolMsg?.content ?? info?.result}
                        </pre>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        );
      })}
    </div>
  );
}

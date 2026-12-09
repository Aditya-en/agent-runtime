"use client";

import type { Status } from "@/lib/types";

const STYLES: Record<Status, string> = {
  ready: "bg-amber-100 text-amber-800 border-amber-300",
  thinking: "bg-blue-100 text-blue-800 border-blue-300",
  waiting: "bg-violet-100 text-violet-800 border-violet-300",
  done: "bg-green-100 text-green-800 border-green-300",
  failed: "bg-red-100 text-red-800 border-red-300",
};

export function StatusBadge({ status }: { status: Status }) {
  return (
    <span
      className={`inline-block rounded-full border px-2.5 py-0.5 text-xs font-medium capitalize ${STYLES[status]}`}
    >
      {status}
    </span>
  );
}

"use client";

export function StatCard({
  label,
  value,
  accent,
}: {
  label: string;
  value: number | string;
  accent?: "amber" | "blue" | "violet" | "green" | "red" | "slate";
}) {
  const border =
    accent === "amber"
      ? "border-amber-300"
      : accent === "blue"
        ? "border-blue-300"
        : accent === "violet"
          ? "border-violet-300"
          : accent === "green"
            ? "border-green-300"
            : accent === "red"
              ? "border-red-300"
              : "border-slate-200";

  return (
    <div className={`rounded-lg border ${border} bg-white p-4 shadow-sm`}>
      <div className="text-xs font-medium uppercase tracking-wide text-slate-500">
        {label}
      </div>
      <div className="mt-1 text-2xl font-semibold tabular-nums text-slate-900">
        {value}
      </div>
    </div>
  );
}

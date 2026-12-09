"use client";

import Link from "next/link";
import { usePathname } from "next/navigation";
import { useInbox } from "@/lib/api";

export function Nav() {
  const pathname = usePathname();
  const { data: inbox } = useInbox();
  const pending = inbox?.items.length ?? 0;

  const linkCls = (href: string) =>
    `rounded-md px-3 py-1.5 text-sm font-medium transition ${
      pathname === href
        ? "bg-slate-900 text-white"
        : "text-slate-600 hover:bg-slate-100 hover:text-slate-900"
    }`;

  return (
    <header className="border-b border-slate-200 bg-white">
      <div className="mx-auto flex max-w-6xl items-center justify-between px-4 py-3">
        <Link href="/" className="text-base font-bold text-slate-900">
          Agent Runtime
        </Link>
        <nav className="flex items-center gap-1">
          <Link href="/" className={linkCls("/")}>
            Dashboard
          </Link>
          <Link href="/agents" className={linkCls("/agents")}>
            Agents
          </Link>
          <Link href="/inbox" className={linkCls("/inbox")}>
            Inbox
            {pending > 0 && (
              <span className="ml-1.5 rounded-full bg-violet-600 px-1.5 py-0.5 text-xs text-white">
                {pending}
              </span>
            )}
          </Link>
          <Link href="/new" className={linkCls("/new")}>
            New agent
          </Link>
          <Link href="/about" className={linkCls("/about")}>
            About
          </Link>
        </nav>
      </div>
    </header>
  );
}

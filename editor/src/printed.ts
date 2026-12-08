// A canvas written as text, as the bridge answers it (holon-wasm's print_holon), read in one
// place for every caller: the worker (compileWorker.ts), the page's own writing where there is
// no worker (holonText.ts), and the tests' stand-in workers. Imports only the bridge's type, so
// the worker can take it.

import type { Evaluator } from "../wasm/holon_wasm.js";

/** The printer's own refusal of a canvas: the same every time this build is given it, so the
 *  page may keep it under the canvas's key (compiler.ts keeps only these). */
export type Verdict = Error & { verdict: true };

type Said = { ok: true; text: string; lines?: Record<string, number> } | { ok: false; refused: string };

/** The canvas `doc` written: its text, with each top-level node's line when `lines`. The
 *  printer's refusal is thrown as a {@link Verdict}; what the bridge could not read throws as
 *  the bridge threw it, which is no verdict. */
export function printed(ev: Evaluator, name: string | null | undefined, doc: unknown, names: Record<string, string>, bindings: Record<string, string> | null | undefined, lines: true): { text: string; lines: Record<string, number> };
export function printed(ev: Evaluator, name: string | null | undefined, doc: unknown, names: Record<string, string>, bindings: Record<string, string> | null | undefined, lines: false): string;
export function printed(ev: Evaluator, name: string | null | undefined, doc: unknown, names: Record<string, string>, bindings: Record<string, string> | null | undefined, lines: boolean): string | { text: string; lines: Record<string, number> } {
  const said = ev.print_holon(name ?? undefined, doc, names, bindings ?? undefined, lines) as Said;
  if (!said.ok) throw Object.assign(new Error(said.refused), { verdict: true as const });
  return lines ? { text: said.text, lines: said.lines ?? {} } : said.text;
}

/** Whether `e` is the printer's refusal ({@link printed}). */
export const isVerdict = (e: unknown): e is Verdict => e instanceof Error && (e as { verdict?: unknown }).verdict === true;

// What the editor shows while a compile runs off the page's thread (compiler.ts): what is being
// compiled, and how far along it is expected to be. The compiler says nothing until it answers,
// so the bar is time gone by against a prediction (compileTimes.ts): it never fills before the
// answer, never goes back, and says it is an estimate.
//
// The look is the owner's choice (2026-12-04): a small panel in the corner, with the time left.

import { useEffect, useState, useSyncExternalStore } from "react";
import { compilerState, onCompilerState, type Running } from "./compiler";
import { about, progressOf } from "./compileTimes";
import { KINDS, WORDS } from "./compilingWords";

/** A compile shorter than this is over before it could be read: nothing is shown for it. */
const SHOW_AFTER_MS = 400;
/** How often the bar moves on. Not more often: on a canvas of twenty thousand nodes each redraw of
 *  the page, however small the part, took about half a second (measured). */
const TICK_MS = 1000;

/** "Compiling payments", "Reading the statements of payments": what is done, and the flow it is
 *  done for (where the request named none, what is done alone). */
function titleOf(r: Running): string {
  const does = KINDS[r.op] ?? WORDS.compiling;
  return r.flow ? `${does} ${r.flow}` : does.replace(/ of$/, "");
}

export function Compiling() {
  const state = useSyncExternalStore(onCompilerState, compilerState, compilerState);
  const [now, setNow] = useState(() => performance.now());
  const running = state.running[0];
  useEffect(() => {
    if (!running) return;
    setNow(performance.now());
    const t = setInterval(() => setNow(performance.now()), TICK_MS);
    return () => clearInterval(t);
  }, [running?.id]);
  if (!running) return null;
  const elapsed = Math.max(0, now - running.startedAt);
  if (elapsed < SHOW_AFTER_MS && (running.predictedMs === null || running.predictedMs < 2 * SHOW_AFTER_MS)) return null;
  const { fraction, leftMs, over } = progressOf(elapsed, running.predictedMs);
  // Nothing seen says how long this takes (compileTimes.ts): the bar moves without filling, and
  // no time left is said, nor that it is taking longer than usual.
  const unknown = fraction === null;
  const left = unknown ? "" : over || leftMs === null ? WORDS.over : WORDS.left(about(leftMs));
  const more = state.waiting > 0 ? WORDS.waiting(state.waiting) : "";
  const bar = (
    <div className="hl-compiling__track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={unknown ? undefined : Math.round(fraction * 100)} aria-label={titleOf(running)} title={unknown ? undefined : WORDS.estimate}>
      <div className={over || unknown ? "hl-compiling__fill hl-compiling__fill--over" : "hl-compiling__fill"} style={{ transform: `scaleX(${(fraction ?? 1).toFixed(3)})` }} />
    </div>
  );
  return (
    <div className="hl-compiling hl-compiling--panel" role="status">
      <div className="hl-compiling__head">
        <span className="hl-compiling__title">{titleOf(running)}…</span>
      </div>
      {bar}
      {(left || more) && (
        <div className="hl-compiling__left">
          {left}
          {more && <span className="hl-compiling__more">{left ? " · " : ""}{more}</span>}
        </div>
      )}
    </div>
  );
}

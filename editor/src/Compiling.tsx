// What the editor shows while a compile runs off the page's thread (compiler.ts): what is being
// compiled, and how far along it is expected to be. The compiler says nothing until it answers,
// so the bar is time gone by against a prediction (compileTimes.ts): it never fills before the
// answer, never goes back, and says it is an estimate.
//
// A trial: three looks, for the owner to choose from (`holon.compilingLook` in this browser, or
// the small button on the indicator): a thin bar under the top edge; a small panel with the
// time left; the requests as steps, done and to do, with the time gone by.

import { useEffect, useState, useSyncExternalStore } from "react";
import { compilerState, onCompilerState, type Running } from "./compiler";
import { about, progressOf } from "./compileTimes";
import { KINDS, WORDS } from "./compilingWords";

export const LOOKS = ["panel", "bar", "steps"] as const;
export type Look = (typeof LOOKS)[number];
const LOOK_KEY = "holon.compilingLook";
/** A compile shorter than this is over before it could be read: nothing is shown for it. */
const SHOW_AFTER_MS = 400;
/** How often the bar moves on. Not more often: on a canvas of twenty thousand nodes each redraw of
 *  the page, however small the part, took about half a second (measured in the trial). */
const TICK_MS = 1000;

function lookKept(): Look {
  try {
    const l = localStorage.getItem(LOOK_KEY);
    return LOOKS.includes(l as Look) ? (l as Look) : "panel";
  } catch {
    return "panel";
  }
}

const clock = (ms: number) => {
  const s = Math.floor(ms / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
};

/** "Compiling payments", "Writing the text of payments". */
function titleOf(r: Running): string {
  const what = r.label.replace(/^(compile|write|format)\s*/, "").replace(/\s+as text$/, "");
  return `${KINDS[r.op] ?? WORDS.compiling}${what && what !== r.op ? ` ${what}` : ""}`;
}

export function Compiling() {
  const state = useSyncExternalStore(onCompilerState, compilerState, compilerState);
  const [look, setLook] = useState<Look>(lookKept);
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
  if (elapsed < SHOW_AFTER_MS && running.predictedMs < 2 * SHOW_AFTER_MS) return null;
  const { fraction, leftMs, over } = progressOf(elapsed, running.predictedMs);
  const left = over || leftMs === null ? WORDS.over : WORDS.left(about(leftMs));
  const more = state.waiting > 0 ? WORDS.waiting(state.waiting) : "";
  const next = () => {
    const l = LOOKS[(LOOKS.indexOf(look) + 1) % LOOKS.length];
    setLook(l);
    try {
      localStorage.setItem(LOOK_KEY, l);
    } catch {
      // Not kept, then.
    }
  };
  const pick = (
    <button className="hl-compiling__look" onClick={next} title={`trial: another look (now: ${look})`} aria-label="another look for this indicator">
      ◐
    </button>
  );
  const bar = (
    <div className="hl-compiling__track" role="progressbar" aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(fraction * 100)} aria-label={titleOf(running)} title={WORDS.estimate}>
      <div className={over ? "hl-compiling__fill hl-compiling__fill--over" : "hl-compiling__fill"} style={{ transform: `scaleX(${fraction.toFixed(3)})` }} />
    </div>
  );
  if (look === "bar") {
    return (
      <div className="hl-compiling hl-compiling--bar" role="status" data-look="bar">
        {bar}
        <div className="hl-compiling__line">
          <span className="hl-compiling__title">{titleOf(running)}…</span> <span className="hl-compiling__left">{left}</span>
          {more && <span className="hl-compiling__more"> · {more}</span>}
          {pick}
        </div>
      </div>
    );
  }
  if (look === "steps") {
    const of = state.done + 1 + state.waiting;
    return (
      <div className="hl-compiling hl-compiling--panel" role="status" data-look="steps">
        <div className="hl-compiling__head">
          <span className="hl-compiling__title">{titleOf(running)}</span>
          {pick}
        </div>
        <ol className="hl-compiling__steps" aria-label="what the compiler was asked">
          {Array.from({ length: of }, (_, i) => (
            <li key={i} className={i < state.done ? "hl-compiling__step hl-compiling__step--done" : i === state.done ? "hl-compiling__step hl-compiling__step--now" : "hl-compiling__step"} />
          ))}
        </ol>
        <div className="hl-compiling__left">
          {WORDS.step(state.done + 1, of)} · {clock(elapsed)} so far
        </div>
      </div>
    );
  }
  return (
    <div className="hl-compiling hl-compiling--panel" role="status" data-look="panel">
      <div className="hl-compiling__head">
        <span className="hl-compiling__title">{titleOf(running)}…</span>
        {pick}
      </div>
      {bar}
      <div className="hl-compiling__left">
        {left}
        {more && <span className="hl-compiling__more"> · {more}</span>}
      </div>
    </div>
  );
}

// The editor's bottom pane in Edit (BottomPane.tsx): the tab it shows, remembered in this browser;
// the text's mistakes, worked out as it is typed (once typing pauses, as the text's own lint
// does); and Check, which says how many there are now and shows them.

import { useCallback, useEffect, useRef, useState } from "react";
import { EDIT_TABS, problemsFrom, type EditTab, type Problem } from "./BottomPane";
import { checkedNow, requestChecked, stoppedSaid, when, type Compiled, type Handle } from "./compiler";
import { WORDS } from "./compilingWords";

const TAB_KEY = "holon.bottomTab";
/** How long typing pauses before the mistakes are worked out again, as the lint waits. */
const PAUSE_MS = 250;

/** A pane's tab, remembered in this browser under `key`: one of `tabs`, else `fallback`. The
 *  bottom pane's in Edit is one, and in View runs another (ViewPanes.tsx's, Runs or Run). */
export function useRememberedTab<T extends string>(key: string, tabs: readonly T[], fallback: T): [T, (t: T) => void] {
  const [tab, setTabState] = useState<T>(() => {
    try {
      const t = localStorage.getItem(key);
      return tabs.includes(t as T) ? (t as T) : fallback;
    } catch {
      return fallback;
    }
  });
  const setTab = useCallback(
    (t: T) => {
      setTabState(t);
      try {
        localStorage.setItem(key, t);
      } catch {
        // Not remembered, then.
      }
    },
    [key],
  );
  return [tab, setTab];
}

const EDIT_TAB_NAMES = EDIT_TABS.map(([k]) => k);

/** The text's mistakes if its compile is had already (without workers: compiled now). */
function problemsNow(text: string | null): Problem[] | null {
  if (!text) return [];
  const c = checkedNow(text);
  return c ? problemsFrom(text, c.mistakes) : null;
}

export function useBottomPane({ text, shown, onShown }: {
  /** The flow's text as the pane holds it (null before it is first written). */
  text: string | null;
  /** Whether the bottom pane is shown, and showing it. */
  shown: boolean;
  onShown: (shown: boolean) => void;
}) {
  const [tab, setTab] = useRememberedTab<EditTab>(TAB_KEY, EDIT_TAB_NAMES, "try");
  // The mistakes are the text's one compile's (compiler.ts), which the canvas and the text's own
  // marks share: worked out off the page's thread, and once.
  const [problems, setProblems] = useState<Problem[]>(() => problemsNow(text) ?? []);
  // Whether this text's mistakes are still being worked out (its compile, then its check): until
  // they are, Problems says so, and never that there are none.
  const [pending, setPending] = useState(() => Boolean(text) && problemsNow(text) === null);
  // What the last Check said, until the text changes.
  const [checked, setChecked] = useState("");
  // Why the mistakes could not be worked out (the compiler itself failed), until the text changes:
  // said in their place, never "none".
  const [failed, setFailed] = useState("");
  // What Check asked and still waits for: let go when the text changes, so an answer for an
  // earlier text says nothing of this one.
  const checking = useRef<Handle<Compiled> | null>(null);
  useEffect(() => () => checking.current?.release(), []);
  useEffect(() => {
    setChecked("");
    setFailed("");
    checking.current?.release();
    checking.current = null;
    if (!text) {
      setProblems([]);
      setPending(false);
      return;
    }
    const had = problemsNow(text);
    setPending(had === null);
    if (had) setProblems(had);
    let h: Handle<Compiled> | null = null;
    const wait = setTimeout(() => {
      // Its steps apart from its check, as the text pane's marks ask (TextPane.tsx).
      h = requestChecked(text, undefined, { apart: true });
      const said = (found: Problem[]) => {
        setProblems(found);
        setPending(false);
      };
      when(h, (c) => said(problemsFrom(text, c.mistakes)), (e) => {
        said([]);
        setFailed(WORDS.failedProblems(stoppedSaid(e)));
      });
    }, PAUSE_MS);
    return () => {
      clearTimeout(wait);
      h?.release();
    };
  }, [text]);

  /** Show tab `t`, the pane shown with it. */
  const open = useCallback(
    (t: EditTab) => {
      setTab(t);
      if (!shown) onShown(true);
    },
    [setTab, shown, onShown],
  );

  /** The text's mistakes now, without waiting for typing to pause: Problems shown, saying how
   *  many; the first, if any. */
  const check = useCallback((): Problem | null => {
    open("problems");
    const said = (found: Problem[]) => {
      setProblems(found);
      setPending(false);
      setChecked(found.length === 0 ? "Checked: no mistakes." : `Checked: ${found.length} mistake${found.length === 1 ? "" : "s"}.`);
    };
    const now = problemsNow(text);
    if (now) {
      said(now);
      return now[0] ?? null;
    }
    // Still compiling: said when it answers (the first mistake is then a click away in Problems).
    setChecked("Checking…");
    if (text) {
      checking.current?.release();
      const h = requestChecked(text);
      checking.current = h;
      // Only while it is still what Check waits for (the text has not changed since).
      const mine = () => checking.current === h;
      when(
        h,
        (c) => mine() && said(problemsFrom(text, c.mistakes)),
        (e) => {
          if (!mine()) return;
          setChecked("");
          setFailed(WORDS.failedProblems(stoppedSaid(e)));
        },
      );
    }
    return null;
  }, [text, open]);

  return { tab, setTab, open, problems, pending, checked, failed, check };
}

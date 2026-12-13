// What a large canvas declares (its server, what it would ask for, where its secrets go): worked
// out off the page's thread (compiler.ts `requestFacts`), since it takes seconds. App.tsx asks
// through this hook and shows the last facts meanwhile, without a unit and saying why, so nothing
// deploys or compares against a canvas that is behind.
//
// When they get no answer within the limit, what is said there offers "Try again" (compilingWords
// `failedGraph`), and something there does it: a button where the sentence is shown (`again`),
// and a save or a deploy pressed again (`settled`), each asking again by the same request path,
// given twice as long as the last time (compiler.ts `gaveUp`). A failure that says otherwise (a
// compiler that stopped, did not load, is of another version) offers no button: asking again
// would end the same, and its sentence says what does work.

import { useCallback, useEffect, useRef, useState } from "react";
import { nextTask, stoppedSaid, Superseded, type Handle } from "./compiler";
import { WORDS } from "./compilingWords";

/** Whether the facts failed in the way whose sentence offers Try again: no answer in time. */
export const factsAskedAgain = (e: unknown): boolean => stoppedSaid(e) === WORDS.tookTooLong;

export type FactsAsked<F> = {
  /** The facts of `of` as last asked, or null while they are worked out. */
  now: F | null;
  /** The last facts had, of any canvas: what is shown while new ones are worked out. */
  last: F | null;
  /** Asks the same facts again; null unless they failed in the way that offers it. */
  again: (() => void) | null;
  /** Once they are worked out (`wait`: waited for if they still are), and asked again first if
   *  they failed in the way that offers it: why they failed, or undefined. */
  settled: (opts: { wait: boolean }) => Promise<unknown>;
};

/** `of`: a new object exactly when the canvas or what its facts are read with changes. `ask`,
 *  `took` and `failedAs` are read as of the last render. */
export function useCanvasFacts<F extends { failed?: unknown }>(
  big: boolean,
  of: object,
  ask: () => Handle<F>,
  took: (facts: F) => void,
  failedAs: (e: unknown) => F,
): FactsAsked<F> {
  // How many times these facts were asked again: a request of its own each time.
  const [tries, setTries] = useState(0);
  const [later, setLater] = useState<{ of: object; tries: number; facts: F } | null>(null);
  const asks = useRef({ ask, took, failedAs });
  asks.current = { ask, took, failedAs };
  useEffect(() => {
    if (!big) return;
    let on = true;
    let h: Handle<F> | null = null;
    // Asked in a task of its own (the canvas is written out to be sent), after this drawing.
    const off = nextTask(() => {
      h = asks.current.ask();
      h.promise.then(
        (facts) => {
          if (!on) return;
          asks.current.took(facts);
          setLater({ of, tries, facts });
        },
        // Not left at "still loading" for ever: what failed is said where the canvas's errors are.
        (e) => on && !(e instanceof Superseded) && setLater({ of, tries, facts: asks.current.failedAs(e) }),
      );
    });
    // A canvas or a tab left, or asked again: an answer to this request is not taken.
    return () => {
      on = false;
      off();
      h?.release();
    };
  }, [big, of, tries]);
  const now = big && later !== null && later.of === of && later.tries === tries ? later.facts : null;

  // Whoever waits for them (a save) is let go once they are worked out.
  const state = useRef<{ loading: boolean; failed: unknown }>({ loading: false, failed: undefined });
  state.current = { loading: big && now === null, failed: big ? now?.failed : undefined };
  const waiters = useRef<(() => void)[]>([]);
  useEffect(() => {
    if (state.current.loading) return;
    for (const go of waiters.current.splice(0)) go();
  });
  const settled = useCallback(async ({ wait }: { wait: boolean }) => {
    const done = () => (state.current.loading ? new Promise<void>((r) => waiters.current.push(r)) : Promise.resolve());
    if (wait) await done();
    if (state.current.failed !== undefined && factsAskedAgain(state.current.failed)) {
      setTries((t) => t + 1);
      // Loading from now: no waiter is let go before the request asked again is answered.
      state.current = { loading: true, failed: undefined };
      await done();
    }
    return state.current.failed;
  }, []);
  const again = now?.failed !== undefined && factsAskedAgain(now.failed) ? () => setTries((t) => t + 1) : null;
  return { now, last: later?.facts ?? null, again, settled };
}

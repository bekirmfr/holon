// The words the editor says while a compile runs off the page's thread: all of them are here, so
// one file changes them. The owner's, in plain words; here the text is "code" and the canvas
// "graph" (these messages only, for now: the rest of the editor says text and canvas).

export const WORDS = {
  /** The indicator's verb, before what it compiles ("Working on payments"). */
  compiling: "Working on",
  writing: "Updating the code…",
  /** In the text pane, while what was typed compiles. */
  behind: "Working on your code. The graph still shows the last working version.",
  /** On the canvas, while it shows an earlier text. */
  catchingUp: "Updating the graph…",
  left: (about: string) => `${about} left`,
  over: "This is taking longer than usual",
  estimate: "Estimated from recent runs",
  waiting: (n: number) => (n === 1 ? "1 more waiting" : `${n} more waiting`),
  /** In the text pane, while what was typed is checked: its steps are drawn on the canvas, which
   *  takes them (and can be edited again) when the text is taken. */
  checking: "Checking your code. The graph already shows it. You can edit the graph again in a moment.",
  /** On the canvas, while the steps of the text typed are drawn and its check runs. */
  locked: "Checking your code. You can edit the graph again in a moment.",
  /** In Problems, while the text's mistakes are not known yet: never "no problems" before. */
  checkingProblems: "Checking your code…",
  /** After the compiler's own message, when what was typed is not taken. */
  refused: "The graph still shows the last working version.",
  /** Why a large canvas has no unit yet: what it declares is still being worked out. */
  readingCanvas: "Still loading the graph…",
  // The ones below: the owner's (approved 2026-12-06; "the editor", never "the compiler"). The
  // first five are whole sentences on their own: they are what a failed compiler's error says
  // wherever it surfaces (a save, a deploy, a flow opened), and the ones after them put one in
  // its place.
  /** The compiler threw `why` (not about the code: a text refused is an answer). */
  stopped: (why: string) => `The editor stopped while working on your code: ${why}.`,
  /** It gave no answer in time. */
  tookTooLong: "The editor took too long to work on your code. Try again, or reload the page.",
  /** Its worker failed while it worked. */
  workerFailed: (why: string) => `The editor stopped while working on your code (${why}). Reload the page if it happens again.`,
  /** It could not be started. */
  notLoaded: (why: string) => `The editor could not start working on your code (${why}). Reload the page.`,
  /** The wasm it loaded is of another version than the page (the server was upgraded under it). */
  otherVersion: "This page is out of date. Reload the page.",
  // The owner's (approved 2026-12-13), by one rule: a sentence says "Try again" only where a
  // button or an action beside it does that; elsewhere it says what does work there. And "the
  // graph still shows the last working version" only where the graph is the older side.
  /** In the text pane, when a change on the graph could not be written as code because the
   *  editor failed: the graph is the newer side, the code shown is the older one and takes no
   *  edit until it is written (a button beside it asks again). */
  staleCode: (stopped: string) => `${stopped} Your change on the graph is kept. The code shown is from before that change, and is locked until it has been updated.`,
  /** In the text pane, when an edit (typed, pasted, cut, dropped, undone, formatted) was not taken
   *  because the code was being updated from the graph and took none meanwhile; kept a few
   *  seconds after it takes edits again (useTextPane.ts). */
  editDropped: "Updating the code. Your edit was not taken. You can edit the code again in a moment.",
  /** A deploy, a replay or a request tried asked for a version of the flow the graph has moved
   *  on from since (its pieces are no longer kept): pressing it again takes the graph as it is. */
  unitGone: "The graph changed while this was being prepared. Try again.",
  /** A unit a deploy, a replay or a request tried needs is
   *  not there, and not because the graph changed. Trying again would end the same; a page
   *  loaded anew works the flow out again. In place of the core's own error. */
  unitMissing: "The editor could not prepare this flow. Reload the page.",
  /** In the text pane, in place of a refusal: `stopped` is one of the five above. */
  failed: (stopped: string) => `${stopped} This is not a mistake in your code. The graph still shows the last working version.`,
  /** The same, where the text's mistakes would be listed. */
  failedProblems: (stopped: string) => `Your code could not be checked. ${stopped} This is not a mistake in your code.`,
  /** The same, where what the graph declares would be read (it can't be deployed meanwhile).
   *  Where it says Try again (no answer in time), a button beside it, and a deploy pressed again,
   *  ask again (canvasFacts.ts). */
  failedGraph: (stopped: string): string => `The graph could not be loaded. ${stopped}`,
  /** A save refused because what the graph declares could not be read (shown as a notice). A
   *  save pressed again asks again where it says Try again (canvasFacts.ts). */
  notSavedGraph: (stopped: string): string => `Not saved: the graph could not be loaded. ${stopped}`,
  /** The typed code could not be laid over the graph (an error of the editor's own). */
  // The owner's (approved 2026-12-06, "Keep it locked"): why the graph takes no edit once the
  // work on typed code ended without the code taken. Said on the graph, and after the pane's own
  // line.
  /** The code has a mistake. */
  heldMistake: "The graph is locked until the mistake in your code is fixed.",
  /** The compiler failed on it: not the code's fault. Beside it, a button (`again`) asks again. */
  heldFailed: "The graph is locked until your code has been checked.",
  again: "Try again",
  /** Beside both: what was typed and not taken is let go, the code is the one taken last. */
  back: "Back to the working code",
  notDrawn: (why: string) => `Your code could not be shown on the graph: ${why}. The graph still shows the last working version.`,
};

/** What each kind of request is called beside its flow's name. */
export const KINDS: Record<string, string> = {
  compile: "Working on",
  check: "Checking",
  whole: "Working on",
  print: "Updating the code of",
  facts: "Loading the graph of",
  keep: "Comparing the code and graph of",
  tidy: "Arranging",
  format: "Tidying",
  graph: "Loading the steps of",
};

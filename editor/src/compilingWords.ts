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

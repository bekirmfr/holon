// The words the editor says while a compile runs off the page's thread. Not decided yet (the
// owner's to choose): all of them are here, so one file changes them.

export const WORDS = {
  /** The indicator's verb, before what it compiles ("Compiling payments"). */
  compiling: "Compiling",
  writing: "Writing the text from the canvas…",
  /** In the text pane, while what was typed compiles. */
  behind: "Compiling what you typed… the canvas shows the last version that compiled.",
  /** On the canvas, while it shows an earlier text. */
  catchingUp: "catching up with the text",
  left: (about: string) => `${about} left`,
  over: "taking longer than usual",
  estimate: "an estimate, from the last compiles",
  waiting: (n: number) => (n === 1 ? "1 more waiting" : `${n} more waiting`),
  /** In the text pane, while what was typed is checked: its steps are drawn on the canvas, which
   *  takes them (and can be edited again) when the text is taken. */
  checking: "Checking what you typed… the canvas shows it, and can be edited again when it is checked.",
  /** On the canvas, while the steps of the text typed are drawn and its check runs. */
  locked: "checking the text: the canvas can be edited again when it is checked",
  /** In Problems, while the text's mistakes are not known yet: never "no problems" before. */
  checkingProblems: "Checking the text…",
  /** Why a large canvas has no unit yet: what it declares is still being worked out. */
  readingCanvas: "still reading the canvas",
};

/** What each kind of request is called beside its flow's name. */
export const KINDS: Record<string, string> = {
  compile: "Compiling",
  check: "Checking",
  whole: "Compiling",
  print: "Writing the text of",
  facts: "Reading the canvas of",
  keep: "Checking the text against the canvas of",
  tidy: "Laying out",
  format: "Formatting",
  graph: "Reading the statements of",
};

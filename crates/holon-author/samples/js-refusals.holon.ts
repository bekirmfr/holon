// JS refusals: a js() body that throws fails on its line, as a JavaScript function's throw does.
//
// grade() is JavaScript, run in the engine: it grades a score from 0 to 100, and throws a
// RangeError for any other. /grade calls it in a try: its catch (e) answers 422 with what the
// body said, e.message. /strict calls it with no try: the failure nothing catches ends the route,
// which answers 500 with the message. A body that runs past its fuel fails the same way: /spin's
// loop never ends, and it answers 500, "the js call failed (fuel)".
//
// Try it: deploy it, then
//   curl -X POST -d 87 http://127.0.0.1:8206/grade      {"grade":"B"}
//   curl -X POST -d 140 http://127.0.0.1:8206/grade
//      422 {"error":"the js call failed (threw): RangeError: a score is from 0 to 100, not 140 ..."}
//   curl -X POST -d 140 http://127.0.0.1:8206/strict     500, the same message
//   curl http://127.0.0.1:8206/spin
//      500 {"error":"the js call failed (fuel): out of fuel (1000000 instructions)"}
import { flow, js, route, status } from "holon"

flow("js-refusals", { deployment: { port: 8206 } })

// A letter for a score from 0 to 100; a RangeError for any other.
const grade = js(function letter(score) {
  const n = Number(score)
  if (!Number.isFinite(n) || n < 0 || n > 100) {
    throw new RangeError("a score is from 0 to 100, not " + score)
  }
  return n >= 90 ? "A" : n >= 80 ? "B" : n >= 70 ? "C" : n >= 60 ? "D" : "F"
})

// A loop that never ends, under a small budget.
const loop = js(
  function spin(n) {
    while (true) {
      n = n + 1
    }
  },
  { fuel: 1000000 },
)

// The grade, or what the body said, read with catch (e).
route.post("/grade", (req) => {
  try {
    return { grade: grade(req.body) }
  } catch (e) {
    return status(422, { error: e.message })
  }
})

// The same with no try: the failure ends the route, which answers 500.
route.post("/strict", (req) => {
  return { grade: grade(req.body) }
})

// A body past its fuel fails as a throw does.
route.get("/spin", () => {
  return { n: loop(0) }
})

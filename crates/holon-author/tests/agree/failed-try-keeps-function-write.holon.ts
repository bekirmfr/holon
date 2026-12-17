// A function writes inside a try that then fails.
//
// Send:        curl -X POST -H "Content-Type: application/json" -d '{"a":"x","text":"{bad"}' http://127.0.0.1:9642/go
// JavaScript:  bump writes n = 1, then JSON.parse throws and the catch answers "bad"; a try keeps what it did
//              above the line that failed, so n is 1, in JavaScript and in Holon alike.
// Then look:   curl http://127.0.0.1:9642/count
import { flow, route } from "holon"
import state from "state"

flow("case-02-failed-try-keeps-function-write", { deployment: { port: 9642 } })

function bump(x) {
  ++state.n
  return x + "!"
}

route.post("/go", (req) => {
  try {
    const n = bump(req.json.a)
    const parsed = JSON.parse(req.json.text)
  } catch {
    return "bad"
  }
  return "end"
})

route.get("/count", () => ({ n: state.n ?? 0 }))

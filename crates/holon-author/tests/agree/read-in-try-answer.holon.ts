// A read in the answer of a return inside a try, under an if and not.
//
// Send:        curl -X POST -H "Content-Type: application/json" -d '{"k":"a","c":true,"n":"big.txt"}' http://127.0.0.1:9651/go
// JavaScript:  a read that can't be done throws, so the catch answers its message; one that finds
//              nothing gives undefined, which the return answers (no catch).
import { flow, route } from "holon"
import inbox from "folder:inbox"
import notes from "collection:notes"
import marks from "collection:marks"

flow("case-read-in-try-answer", { deployment: { port: 9651 } })

route.post("/go", (req) => {
  try {
    marks[req.json.k] = "before"
    if (req.json.c) {
      return inbox[req.json.n]
    }
    return { got: notes[req.json.k] ?? "none" }
  } catch (e) {
    return { caught: e.message }
  }
})

// Calculator: a switch.
//
// Answers a + b, a - b, a * b or a / b by the op it is sent, or -a for neg, which needs no b. A
// switch picks one case, and the others don't run. A calculation that can't be made fails, so the
// route checks what it is sent first: an a, or a b the op needs, that isn't a number answers 400,
// and so does a division by zero (a flow has no Infinity). An op with no case answers 400 too.
//
// Try it: deploy it, then
//   curl -d '{"op":"add","a":1,"b":0}' http://127.0.0.1:8116/calc    1
//   curl -d '{"op":"neg","a":5}' http://127.0.0.1:8116/calc          -5
//   curl -d '{"op":"div","a":1,"b":0}' http://127.0.0.1:8116/calc    400
import { flow, route, status } from "holon"

flow("calc", { deployment: { port: 8116 } })

// Answers the value of the op's case, or 400 when it can't be worked out.
route.post("/calc", (req) => {
  const a = req.json?.a
  const b = req.json?.b
  if (
    typeof a !== "number" ||
    (req.json.op !== "neg" && typeof b !== "number") ||
    (req.json.op === "div" && b === 0)
  )
    return status(400)
  switch (req.json.op) {
    case "add":
      return a + b
    case "sub":
      return a - b
    case "mul":
      return a * b
    case "div":
      return a / b
    case "neg":
      return -a
  }
  return status(400)
})

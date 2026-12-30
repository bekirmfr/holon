// Missing values: a plain read fails, ?. gives nothing, === undefined asks, a catch answers.
//
// A body names a customer and an age. As in JavaScript, reading a field of nothing fails:
// /name reads req.json.customer.name, and with no customer, or a null one, that read fails and
// nothing catches it, so the route answers 500 with what failed. /greeting reads the same name
// with ?.: no customer, or a null one, gives nothing there, and ?? answers in its place. /adult
// asks whether an age is there with === undefined before it reads it, then compares it with 18
// in a try: an age written as a text can't be compared with a number, which fails as a
// TypeError, and the catch answers what failed.
//
// Try it: deploy it, then
//   curl -X POST -d '{"customer":{"name":"Ada"}}' http://127.0.0.1:8211/name
//                                                  {"name":"Ada"}
//   curl -X POST -d '{}' http://127.0.0.1:8211/name
//                                                  500 {"error":"cannot read \"name\" of nothing"}
//   curl -X POST -d '{"customer":null}' http://127.0.0.1:8211/greeting
//                                                  {"greeting":"Hello, guest"}
//   curl -X POST -d '{}' http://127.0.0.1:8211/adult
//                                                  400 {"error":"an age is needed"}
//   curl -X POST -d '{"age":"21"}' http://127.0.0.1:8211/adult
//                                                  422 {"error":"TypeError: cannot compare a text with a number"}
import { flow, route, status } from "holon"

flow("missing-values", { deployment: { port: 8211 } })

// A plain read: a field of nothing fails, and the route answers 500.
route.post("/name", (req) => ({ name: req.json.customer.name }))

// The same read with ?.: nothing where there is no customer, and ?? answers in its place.
route.post("/greeting", (req) => ({ greeting: `Hello, ${req.json.customer?.name ?? "guest"}` }))

// An age asked for with === undefined, then compared in a try: the catch answers what failed.
route.post("/adult", (req) => {
  if (req.json.age === undefined) return status(400, { error: "an age is needed" })
  try {
    return { adult: req.json.age >= 18 }
  } catch (e) {
    return status(422, { error: e.name + ": " + e.message })
  }
})

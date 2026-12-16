// Error reasons: catch (e), throw, and a failure nothing catches.
//
// An order is a JSON body with an item and a quantity from 1 to 100. quantity() throws
// new Error(…) for any other. /order reads the body in a try, and its catch (e) answers what
// failed, its name and message: the parse's own words for a body that isn't JSON, the throw's for
// a quantity out of range. Where nothing failed and a value only never arrived (an order with no
// quantity), e is nothing, and the catch says so in its own words. /strict reads it the same way
// with no try: a failure nothing catches ends the route, as an uncaught throw does in JavaScript,
// and it answers 500 with the message.
//
// Try it: deploy it, then
//   curl -X POST -d '{"item":"tea","quantity":2}' http://127.0.0.1:8205/order
//                                                  {"item":"tea","quantity":2}
//   curl -X POST -d 'not json' http://127.0.0.1:8205/order
//                                                  400 {"error":"SyntaxError: JSON.parse: the text is not valid JSON"}
//   curl -X POST -d '{"item":"tea","quantity":500}' http://127.0.0.1:8205/order
//                                                  400 {"error":"Error: a quantity is from 1 to 100"}
//   curl -X POST -d '{"item":"tea"}' http://127.0.0.1:8205/order
//                                                  400 {"error":"an order has an item and a quantity"}
//   curl -X POST -d '{"item":"tea","quantity":500}' http://127.0.0.1:8205/strict
//                                                  500 {"error":"a quantity is from 1 to 100"}
import { flow, route, status } from "holon"

flow("error-reasons", { deployment: { port: 8205 } })

// A quantity from 1 to 100, or a throw saying what is wrong with it.
function quantity(n) {
  if (n < 1 || n > 100) throw new Error("a quantity is from 1 to 100")
  return n + 0
}

// An order read in a try: what failed is answered, read from catch (e).
route.post("/order", (req) => {
  try {
    const order = JSON.parse(req.body)
    return { item: order.item, quantity: quantity(order.quantity) }
  } catch (e) {
    return status(400, {
      error: e ? e.name + ": " + e.message : "an order has an item and a quantity",
    })
  }
})

// The same with no try: a failure nothing catches ends the route, which answers 500.
route.post("/strict", (req) => {
  const order = JSON.parse(req.body)
  return { item: order.item, quantity: quantity(order.quantity) }
})

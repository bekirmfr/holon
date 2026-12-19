// Refund once: two requests, one payment.
//
// Refunds an order through a payment API (httpbin.org stands in) and records it, in the database
// orders-api writes. Two refunds of one order at the same moment call the payment API once: the
// first to call out holds the order's row until it commits; the second waits, finds the order
// refunded, and answers 409 having sent nothing. The hold covers every deployment bound to the
// database, so orders-api's own refund waits too.
//
// Before it works, bind the database shop as the orders-api sample says (its schema makes both
// tables), and deploy orders-api beside this one.
//
// Try it: place an order, then refund it twice at once:
//   curl -X POST -d '{"customer":"ada","total":5}' http://127.0.0.1:8150/orders
//   curl -X POST http://127.0.0.1:8151/refund/1 & curl -X POST http://127.0.0.1:8151/refund/1
// One answers 200 and the other 409, and curl http://127.0.0.1:8151/refunds/1 lists one refund.
import { flow, route, status } from "holon"
import shop from "database:shop"
import httpbin from "host:httpbin.org"

flow("refund-once", { deployment: { port: 8151 } })

// Reads the unrefunded order, pays the refund, then marks it refunded and records the payment.
// An order that is missing or already refunded answers 409.
route.post("/refund/:id", async (req) => {
  const order = shop.one(
    "select id, total from orders where id = $1 and refunded = 0",
    req.params.id,
  )
  let refund
  if (order !== undefined) {
    const paid = await httpbin.post("/anything/refunds", {
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ order: order.id, amount: order.total }),
    })
    shop.exec("update orders set refunded = 1 where id = $1 and refunded = 0", order.id, {
      expect: 1,
    })
    shop.exec(
      "insert into refunds (order_id, amount, status) values ($1, $2, $3)",
      order.id,
      order.total,
      paid.status,
    )
    refund = { refunded: order.total, payment: paid.status }
  }
  return refund ?? status(409)
})

// The refunds recorded for one order, with the payment API's status for each.
route.get("/refunds/:id", (req) =>
  shop.query("select amount, status from refunds where order_id = $1", req.params.id),
)

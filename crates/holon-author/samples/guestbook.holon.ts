// Guestbook: a page from a flow.
//
// A web page served by the flow itself. A js node renders the guestbook as HTML from the entries
// in a collection, with the clock passed in to say how long ago each was signed; another parses
// the posted form. The flow stores a signature and redirects back to the page. Each answer is an
// envelope: a status, headers (the HTML content type, or where to redirect) and a body.
//
// Try it: deploy it, then open http://127.0.0.1:8122/ in a browser and sign it. Or with curl:
//   curl -s -d 'name=Ada&note=Hello' -o /dev/null -w '%{http_code}' http://127.0.0.1:8122/sign
// answers 303, and curl http://127.0.0.1:8122/ shows the page with Ada's entry. A form with no
// note, -d 'name=Ada', answers 400 {"error":"the js call failed (threw): Error: a signature
// needs a name and a note"}, and stores nothing.
import { as_text, flow, js, respond, route, sha256, slice, status } from "holon"
import entries from "collection:entries"
import { now } from "holon:clock"
import { random } from "holon:random"

flow("guestbook", { deployment: { port: 8122 } })

// Renders the page: the form to sign, then each entry with how long ago it was signed.
const page = js(function html(book, clock) {
  const esc = (s) =>
    String(s).replace(
      /[&<>"']/g,
      (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c],
    )
  const ago = (t) => {
    const s = clock - t
    return s < 60
      ? "just now"
      : s < 3600
        ? `${Math.floor(s / 60)} min ago`
        : s < 86400
          ? `${Math.floor(s / 3600)} h ago`
          : `${Math.floor(s / 86400)} days ago`
  }
  const items = Object.values(book).map(
    (e) => `<li><b>${esc(e.name)}</b> ${esc(e.note)} <small>${ago(e.at)}</small></li>`,
  )
  return `<!doctype html>
<meta charset="utf-8">
<title>Guestbook</title>
<style>body{font:16px/1.5 system-ui;max-width:40em;margin:3em auto;padding:0 1em}input,textarea{width:100%;box-sizing:border-box}small{color:#777}</style>
<h1>Guestbook</h1>
<form method="post" action="/sign">
  <p><input name="name" placeholder="Your name" required maxlength="40"></p>
  <p><textarea name="note" rows="3" placeholder="Leave a note" required maxlength="280"></textarea></p>
  <p><button>Sign</button></p>
</form>
<ul>${items.length ? items.join("\n") : "<li><i>Nobody has signed yet.</i></li>"}</ul>`
})

// Parses a posted form into its fields, and fails when the name or the note is empty.
const form = js(function fields(body) {
  const decode = (s) => decodeURIComponent(s.replace(/\+/g, " "))
  const fields: Record<string, string> = {}
  for (const part of body.split("&")) {
    if (part === "") continue
    const i = part.indexOf("=")
    fields[decode(i < 0 ? part : part.slice(0, i))] = i < 0 ? "" : decode(part.slice(i + 1))
  }
  if (!fields.name || !fields.note) throw new Error("a signature needs a name and a note")
  return fields
})

// The guestbook page, as HTML.
route.get("/", () =>
  respond(page(entries.list(), now), { headers: { "content-type": "text/html; charset=utf-8" } }),
)

// Stores a signature and redirects back to the page. A form without a name or a note fails in
// form(), as a throw does: the catch answers 400 with why, and nothing is stored, since the
// signature below is made of the fields form() never gave.
route.post("/sign", (req) => {
  try {
    const signed = form(req.body)
    // The key is the time plus a random suffix, so two signatures in the same second both stay.
    entries[`${now}-${slice(sha256(as_text(random)), 0, 6)}`] = {
      name: signed.name,
      note: signed.note,
      at: now,
    }
    return respond("", { headers: { location: "/" }, status: 303 })
  } catch (e) {
    return status(400, { error: e ? e.message : "a signature needs a name and a note" })
  }
})

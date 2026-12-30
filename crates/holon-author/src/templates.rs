//! Node templates: `request`, `respond`, `stripe_verify`, `every`, `on_file`, `on_mail`, `on_feed`, `on_queue` and `action`. They are not new
//! primitives.
//! Each is a small composite of genesis leaves (field, json_parse, record, with_field, const,
//! default, …), rebuilt from the node's params whenever it is hashed, the same way a primitive
//! node is rebuilt from its catalog entry.
//!
//! - `request` (params: method, path, resume) takes the endpoint's request record on one input,
//!   hidden on the canvas: it is fed by the endpoint the route derives into (routes.rs), never by
//!   a wire. Its outputs are the request's parts: the whole record, path params, query, headers,
//!   the raw body text, and the body parsed as JSON.
//! - `respond` (params: status, missing, headers) builds the `{status, body}` envelope the data
//!   plane sends. It also takes the request (from the request node), which it doesn't read: that
//!   wire is what makes a route one connected group even when the handler never looks at the
//!   request, e.g. a listing. Status 204 has no body input. With `headers: true` it has a third
//!   input, a record of response headers (`content-type` for a page, `location` for a redirect),
//!   put in the envelope as `headers`; without it, the data plane's content type stands. With
//!   `status_input: true` its last input is the status, in place of the `status` param (a
//!   streamed reply's, its call's status). When
//!   the body input is absent (a lookup that found nothing), it answers its `missing` status
//!   instead (404 by default) with `{"error": …}`. A respond node without `missing` (placed before
//!   it existed) answers nothing, sent as a 500.
//! - `stripe_verify` (param: tolerance, seconds) checks a Stripe webhook's signature, as Stripe's
//!   own libraries do: the `stripe-signature` header (`t=<unix time>,v1=<hex HMAC>,…`) taken apart
//!   into a record (split on "," then each piece on "=", folded into a record), the HMAC-SHA256
//!   of `<t>.<raw body>` under the endpoint's signing secret compared with `v1` in constant time,
//!   and `t` no older than `tolerance` (300 s, Stripe's default) as of `now`. Inputs: the request,
//!   the secret (a `secret` node), and `now` (a `clock` node: the template stays pure, so a replay
//!   checks against the time the run saw). Outputs: `event`, the body parsed as JSON, only when
//!   verified (absent otherwise, so a `respond` with `missing` 400 refuses it); and `verified`
//!   (absent when the header is missing or malformed). With several `v1` (Stripe signs with both
//!   while a secret is being rolled), any one matching passes: each piece is compared with
//!   `v1=<expected>` in constant time, folded into whether any matched.
//!
//! - `every` (param: seconds) is a clock handler's trigger (docs/L4s/triggers-L4.md §2): a run
//!   every `seconds`, the group wired to it its unit. No inputs; one output, `now`, the time of the
//!   tick (a `clock` leaf), which its sinks are tied to.
//! - `on_file` (params: folder, on, matching) is a file handler's trigger (§2): a run for each file
//!   that settles in `folder` (or, `on: deleted`, leaves it), its name matching the glob `matching`
//!   if set. No inputs; one output, `file`, the file's handle (a `file_arrival` leaf, sourced as
//!   it is in a flow of one `on file` line), which its sinks are tied to.
//! - `on_mail` (param: mail) is a mail handler's trigger (host-capabilities L4 §5.2.4): a run for
//!   each message that comes to the mailbox an admin bound to `mail`. No inputs; one output,
//!   `message`, the message read (a `mail_arrival` leaf, sourced), which its sinks are tied to.
//! - `on_feed` (param: feed) is a feed handler's trigger (host-capabilities L4 §5.9.2): a run for
//!   each event the feed an admin bound to `feed` sends. No inputs; one output, `event`, the event
//!   (a `feed_event` leaf, sourced), which its sinks are tied to.
//! - `on_queue` (param: queue) is a queue handler's trigger (host-capabilities L4 §5.9.9): a run
//!   for each message that comes to the queue an admin bound to `queue`. No inputs; one output,
//!   `message`, the message (a `queue_message` leaf, sourced), which its sinks are tied to.
//! - `action` (param: name) is an action's trigger (§2): a run by hand, by its name. One input,
//!   hidden as a request node's is: what was sent, fed by the action handler it derives into; one
//!   output, `input`, the same value, which its sinks are tied to and a `respond` answers.
//!
//! A template's units are part of every flow's identity that uses it: a change here changes the
//! hash of each such flow.

use holon_core::{interface_of, Edge, Hash, MapResolver, Param, Port, Resolver, Type, Unit, UnitBody, BOUNDARY};
use serde::Serialize;

use crate::wire::{frozen_value, WParam, WPort, WType};

/// The templates, in palette order.
pub const TEMPLATES: &[&str] = &["request", "respond", "websocket", "stripe_verify", "every", "on_file", "on_mail", "on_feed", "on_queue", "action", "uncaught"];

/// The output an `uncaught` node gives a handler's uncaught failure on, and the name the handler's
/// unit keeps it under: the host reads a run's failure off the output so named (S2, 2f). A route
/// answers its own, 500 through its respond's `failed`.
pub const UNCAUGHT: &str = "uncaught";

/// The templates a handler's run starts at: each says how its runs are recorded (`log`).
pub const HANDLERS: &[&str] = &["request", "websocket", "every", "on_file", "on_mail", "on_feed", "on_queue", "action"];

/// A clock handler's period, read from its `seconds`: whole seconds, 1 up to core's `MAX_PERIOD`.
pub fn period(seconds: &str) -> Result<u64, String> {
    match seconds.trim().parse::<u64>() {
        Ok(s) if (1..=holon_core::MAX_PERIOD).contains(&s) => Ok(s),
        _ => Err(format!("every \"{seconds}\": a clock runs every whole number of seconds, from 1s to 366d")),
    }
}

/// A file handler's trigger, read from its params: a folder's name, `on` new or deleted, and
/// `matching` empty or a glob.
pub fn file_trigger(params: &[WParam]) -> Result<holon_core::FileTrigger, String> {
    let folder = frozen_value(params, "folder").unwrap_or("");
    if folder.is_empty() || folder.len() > 64 || !folder.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(format!("on file \"{folder}\": a folder is a name (letters, digits, - and _)"));
    }
    let deleted = match frozen_value(params, "on").unwrap_or("") {
        "" | "new" => false,
        "deleted" => true,
        on => return Err(format!("on file {folder}: \"{on}\" is neither new nor deleted")),
    };
    let matching = frozen_value(params, "matching").unwrap_or("").to_string();
    if !matching.is_empty() && !holon_core::is_glob(&matching) {
        return Err(format!("{matching:?} isn't a pattern of names: `*` and `?` within a folder, `**/` for any folders, `/` between them"));
    }
    Ok(holon_core::FileTrigger { folder: folder.to_string(), deleted, matching })
}

/// A mail handler's mail, read from its `mail`: letters, digits and `_`, as a flow imports it.
pub fn mail_name(params: &[WParam]) -> Result<String, String> {
    let mail = frozen_value(params, "mail").unwrap_or("");
    if mail.is_empty() || mail.len() > 64 || !mail.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(format!("on mail \"{mail}\": a mail is a name (letters, digits and _)"));
    }
    Ok(mail.to_string())
}

/// A feed handler's feed, read from its `feed`: letters, digits and `_`, as a flow imports it.
pub fn feed_name(params: &[WParam]) -> Result<String, String> {
    let feed = frozen_value(params, "feed").unwrap_or("");
    if feed.is_empty() || feed.len() > 64 || !feed.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(format!("on feed \"{feed}\": a feed is a name (letters, digits and _)"));
    }
    Ok(feed.to_string())
}

/// A queue handler's queue, read from its `queue`: letters, digits and `_`, as a flow imports it.
pub fn queue_name(params: &[WParam]) -> Result<String, String> {
    let queue = frozen_value(params, "queue").unwrap_or("");
    if queue.is_empty() || queue.len() > 64 || !queue.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(format!("on queue \"{queue}\": a queue is a name (letters, digits and _)"));
    }
    Ok(queue.to_string())
}

/// A websocket block's path and what it runs on, read from its `path` and `on`: a route's path,
/// and `open`, `message` or `close`, as core reads them back.
pub fn socket_block(params: &[WParam]) -> Result<(String, &'static str), String> {
    let path = frozen_value(params, "path").unwrap_or("");
    if holon_core::parse_path(path).is_none() {
        return Err(format!("\"{path}\" is not a route path (use /chat, /room/:name or /files/*path)"));
    }
    let on = frozen_value(params, "on").unwrap_or("");
    let Some(on) = holon_core::SOCKET_BLOCKS.iter().find(|b| **b == on) else {
        return Err(format!("websocket {path}: \"{on}\" is none of open, message and close"));
    };
    Ok((path.to_string(), on))
}

/// An action's name, read from its `name`: letters, digits, `-` and `_`, as core reads it back.
pub fn action_name(params: &[WParam]) -> Result<String, String> {
    let name = frozen_value(params, "name").unwrap_or("");
    if name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Err(format!("action \"{name}\": an action's name is letters, digits, - and _"));
    }
    Ok(name.to_string())
}

pub fn is_template(name: &str) -> bool {
    TEMPLATES.contains(&name)
}

/// The template the composite `unit` (whose hash is `hash`) was built from, with its params, when
/// it is one. A function keeps a template's unit, not its node, so the function opened (its
/// canvas, its text) finds the template again by hash. Each param is tried at its default, then
/// at each number among the composite's leaves, as a stripe_verify's own tolerance is one.
pub fn instance_of(hash: &Hash, unit: &Unit, store: &MapResolver) -> Option<(&'static str, Vec<WParam>)> {
    let UnitBody::Composite { children, .. } = &unit.body else { return None };
    let numbers: Vec<&str> = children
        .iter()
        .filter_map(|c| store.resolve(c))
        .filter(|u| matches!(&u.body, UnitBody::Primitive { name } if name == "const") && u.params.iter().any(|p| p.name() == "type" && p.value() == Some("Number")))
        .filter_map(|u| u.params.iter().find(|p| p.name() == "value").and_then(|p| p.value()))
        .collect();
    let names = |ports: &[Port]| ports.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
    let wnames = |ports: &[WPort]| ports.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
    TEMPLATES.iter().find_map(|&name| {
        let defaults = defaults(name)?;
        let iface = interface(name, &defaults)?;
        if wnames(&iface.inputs) != names(&unit.inputs) || wnames(&iface.outputs) != names(&unit.outputs) {
            return None;
        }
        let mut tries = vec![defaults.clone()];
        for (i, p) in defaults.iter().enumerate() {
            tries.extend(numbers.iter().map(|n| {
                let mut params = defaults.clone();
                params[i] = WParam::frozen(p.name(), n);
                params
            }));
        }
        tries
            .into_iter()
            .find(|params| {
                let mut scratch = MapResolver::new();
                build(name, params, &mut scratch).ok().and_then(|u| scratch.insert(u).ok()).as_ref() == Some(hash)
            })
            .map(|params| (name, params))
    })
}

/// What each template does, for the person placing it (core describes the primitives).
pub fn describe(name: &str) -> Option<&'static str> {
    Some(match name {
        "request" => {
            "A route: answers requests with the method and path set on the node (path params like :id). Gives the whole request, and its params, query, headers, raw body, and body parsed as JSON (parsed only when something reads it, so a body that isn't JSON is a failed parse only in a route that reads it). With a respond it wires to, one route of the flow's server."
        }
        "respond" => {
            "Answers the route's request: body as the response, with the status set on the node (a record or list is sent as JSON). When body didn't arrive, it answers the missing status instead (404 unless set) with an error."
        }
        "websocket" => {
            "A websocket's block: a run when a browser opens a WebSocket on the path set on the node (on: open), for each text message it sends (on: message), or when the connection ends (on: close). Gives its record (open: the opening request, with conn, the connection's id; message: {conn, params, query, text}; close: {conn, params, query, code, reason}), its params and query, and a message's text parsed as JSON (only when something reads it). Open answers as a route does: a subscription accepts and subscribes, a status of 300 or more refuses. A message's respond goes back on its connection. Everything wired to it is that run."
        }
        "every" => {
            "A clock: a run every seconds set on the node, with now, the time of the tick. Everything wired to it is that run: its writes and calls out are tied to it. Beside a flow's routes, it shares their state."
        }
        "on_file" => {
            "A file handler: a run for each file that settles in the folder set on the node (or, on: deleted, is removed from it), its name matching the glob matching if set, with file, its handle {folder, name, size, hash, modified, event}. Everything wired to it is that run: its writes and calls out are tied to it. Beside a flow's routes, it shares their state."
        }
        "on_mail" => {
            "A mail handler: a run for each message that comes to the mailbox an admin bound to the mail set on the node, with message, the message read {from, name, to, cc, subject, date, message_id, text, html, attachments, authenticated, verdict}. authenticated is the mailbox's own server's word that the domain in From sent it; From alone proves nothing. The message is moved to the binding's done folder once the run is over. Everything wired to it is that run: its writes and calls out are tied to it. Beside a flow's routes, it shares their state."
        }
        "on_feed" => {
            "A feed handler: a run for each event the feed an admin bound to the name set on the node sends, with event {data, id, event}: data a value when the event's data is JSON, else its text. One at a time, in the order they came; the host keeps where the feed is, so a reconnect resumes after the last event run on, and none runs twice. Everything wired to it is that run: its writes and calls out are tied to it. Beside a flow's routes, it shares their state."
        }
        "on_queue" => {
            "A queue handler: a run for each message that comes to the queue an admin bound to the name set on the node, with message {data, id, attributes, sent, count, group}: data its body, a value when it is JSON, else its text. One at a time, in the order they came; the host deletes each once its run is over, and none runs twice. Everything wired to it is that run: its writes and calls out are tied to it. Beside a flow's routes, it shares their state."
        }
        "action" => {
            "An action: a run by hand, by the name set on the node, with input, what was sent (a JSON value; {} when nothing). A respond it wires to gives the answer. Everything wired to it is that run: its writes and calls out are tied to it. Beside a flow's routes, it shares their state."
        }
        "uncaught" => {
            "A handler's uncaught failure, for a handler that answers no request (a clock, a file, a mail, a feed, a queue, a websocket's block, an action): the first failure no try caught, {name, message}. Where it arrives the run is a failed run, with its name and message as why; an action answers 500 with the message, and a flow that awaited it gets a failure. Placed by the text, for the handler's lines that can fail outside a try."
        }
        "stripe_verify" => {
            "Checks a Stripe webhook's signature as Stripe's own libraries do: the HMAC-SHA256 of the timestamp and raw body under the endpoint's secret, compared in constant time with each v1 signature (any one matching passes, as while a secret is rolled), the timestamp within tolerance seconds of now. Gives the event (the body parsed) only when it verifies; otherwise nothing, so a respond refuses it."
        }
        _ => return None,
    })
}

/// A template node's interface for a given set of params (a respond node's inputs depend on its
/// status). `hidden_inputs`: the inputs that are fed by the endpoint, not drawn as handles.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Interface {
    pub inputs: Vec<WPort>,
    pub outputs: Vec<WPort>,
    #[serde(rename = "hiddenInputs")]
    pub hidden_inputs: bool,
}

/// Whether output `port` of step `step` (`body` its kind) is always there where it is read: the
/// request a route or a websocket is given and its params, query and headers (the host gives each
/// as a record, empty or not), a route's raw body (a text, empty or not: holon's data.rs
/// `request_record`; `req.body.toUpperCase()` never throws), the file, mail, feed or queue message a handler is given, a
/// record or a list the text builds (`{ id: req.json.id }`, `{ ...order, paid: true }`, `[a, b]`),
/// or a text it builds (`String(x)`, `` `${a}-${b}` ``, `s.concat(t)`), which JavaScript always
/// makes, whatever is missing in it (a missing value in it is stage 5's: `String(x)` of a missing
/// `x` is nothing, where JavaScript writes "undefined"), and a value written in place (`"a,b"`,
/// `5`: a `const`, never null). A read of a part of one
/// can't fail (stage 3 step 4), as in JavaScript, where `req.params.id`, `m.subject` and
/// `asked.id` never throw: it is placed as the read that gives nothing where what it reads from is
/// missing (`missing: nothing`), and the text writes it with a plain `.` all the same (print.rs
/// `dot`); a method called on one needs no `called_on` step (step 8). Placed so, it ties nothing
/// to its failure, so the steps after it aren't held to it. An action's input isn't one: `pay(req.json)` may give it nothing; nor is a value
/// chosen in a branch (`c ? { id } : undefined`), held by its `guard`.
pub fn always_there(body: &crate::canvas::PlacedBody, step: &str, port: &str) -> bool {
    use crate::canvas::PlacedBody;
    match (body, step) {
        (PlacedBody::Template, "request" | "websocket") => matches!(port, "request" | "params" | "query" | "headers" | "body"),
        (PlacedBody::Template, "on_file" | "on_mail" | "on_feed" | "on_queue") => true,
        (PlacedBody::Primitive, "record" | "with_field" | "merge" | "insert" | "list" | "const" | "as_text" | "concat") => true,
        _ => false,
    }
}

pub fn interface(name: &str, params: &[WParam]) -> Option<Interface> {
    use WType::*;
    let request = || WPort::new("request", Record);
    Some(match name {
        "request" => Interface {
            inputs: vec![request()],
            outputs: vec![
                WPort::new("request", Record),
                WPort::new("params", Record),
                WPort::new("query", Record),
                WPort::new("headers", Record),
                WPort::new("body", Text),
                WPort::new("json", Any),
            ],
            hidden_inputs: true,
        },
        "websocket" => Interface {
            inputs: vec![request()],
            outputs: vec![WPort::new("request", Record), WPort::new("params", Record), WPort::new("query", Record), WPort::new("json", Any)],
            hidden_inputs: true,
        },
        "every" => Interface { inputs: vec![], outputs: vec![WPort::new("now", Number)], hidden_inputs: false },
        "on_file" => Interface { inputs: vec![], outputs: vec![WPort::new("file", Record)], hidden_inputs: false },
        "on_mail" => Interface { inputs: vec![], outputs: vec![WPort::new("message", Record)], hidden_inputs: false },
        "on_feed" => Interface { inputs: vec![], outputs: vec![WPort::new("event", Record)], hidden_inputs: false },
        "on_queue" => Interface { inputs: vec![], outputs: vec![WPort::new("message", Record)], hidden_inputs: false },
        "action" => Interface { inputs: vec![WPort::new("input", Any)], outputs: vec![WPort::new("input", Any)], hidden_inputs: true },
        "uncaught" => Interface { inputs: vec![WPort::new("failed", Record)], outputs: vec![WPort::new(UNCAUGHT, Record)], hidden_inputs: false },
        "stripe_verify" => Interface {
            inputs: vec![request(), WPort::new("secret", Text), WPort::new("now", Number)],
            outputs: vec![WPort::new("event", Any), WPort::new("verified", Boolean)],
            hidden_inputs: false,
        },
        "respond" => {
            let no_body = frozen_value(params, "status") == Some("204");
            let mut inputs = if no_body { vec![request()] } else { vec![request(), WPort::new("body", Any)] };
            if frozen_value(params, "headers") == Some("true") {
                inputs.push(WPort::new("headers", Record));
            }
            if frozen_value(params, "status_input") == Some("true") {
                inputs.push(WPort::new("status", Number));
            }
            if frozen_value(params, "failed") == Some("true") {
                inputs.push(WPort::new("failed", Record));
            }
            Interface { inputs, outputs: vec![WPort::new("response", Record)], hidden_inputs: false }
        }
        _ => return None,
    })
}

/// The params a freshly dropped template node starts with.
pub fn defaults(name: &str) -> Option<Vec<WParam>> {
    let f = WParam::frozen;
    Some(match name {
        "request" => vec![f("method", "GET"), f("path", "/"), f("resume", ""), f("log", "")],
        "respond" => vec![f("status", "200"), f("missing", "404"), f("headers", "false"), f("status_input", "false"), f("failed", "false")],
        "websocket" => vec![f("path", "/chat"), f("on", "message"), f("log", "")],
        "stripe_verify" => vec![f("tolerance", "300")],
        "every" => vec![f("seconds", "10"), f("log", "")],
        "on_file" => vec![f("folder", "inbox"), f("on", "new"), f("matching", ""), f("log", "")],
        "on_mail" => vec![f("mail", "ops"), f("log", "")],
        "on_feed" => vec![f("feed", "prices"), f("log", "")],
        "on_queue" => vec![f("queue", "payouts"), f("log", "")],
        "action" => vec![f("name", "run"), f("log", "")],
        "uncaught" => vec![],
        _ => return None,
    })
}

/// `s` is `min..=max` ASCII digits.
fn digits(s: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

fn frozen(name: &str, value: &str) -> Param {
    Param::Frozen { name: name.into(), value: value.into() }
}

fn e(from_child: u32, from_port: u32, to_child: u32, to_port: u32) -> Edge {
    Edge { from_child, from_port, to_child, to_port }
}

fn put(store: &mut MapResolver, u: Unit) -> Result<Hash, String> {
    store.insert(u).map_err(|e| format!("{e}"))
}

/// A genesis leaf as the catalog declares it, with `params` (and, for a variadic one, `inputs`).
/// A `const`'s output takes the type it is frozen with, as one placed from the palette does
/// (builder.rs `Builder::node`).
fn add_leaf(store: &mut MapResolver, prim: &str, params: Vec<Param>, inputs: Option<Vec<Port>>) -> Result<Hash, String> {
    let mut u = interface_of(prim).ok_or_else(|| format!("\"{prim}\" is not in the catalog"))?;
    if prim == "const" {
        let ty = match params.iter().find(|p| p.name() == "type").and_then(Param::value) {
            Some("Text") => Type::Text,
            Some("Boolean") => Type::Boolean,
            _ => Type::Number,
        };
        for p in &mut u.outputs {
            p.ty = ty.clone();
        }
    }
    u.params = params;
    if let Some(inputs) = inputs {
        u.inputs = inputs;
    }
    put(store, u)
}

/// A template's composite of `children` wired by `edges`. A read of a part it places
/// ([`holon_core::PART_READS`], each `missing: nothing`: a template reads what it knows is there)
/// takes its reach where what it reads came, so it is reached exactly where that came; so does an
/// operator, a comparison ([`holon_core::COMPARISONS`]: Stripe's "recent enough") or a calculation
/// ([`holon_core::ARITHMETIC`]), where its first side came, computed only where that came, as it
/// was.
fn composite(store: &MapResolver, children: Vec<Hash>, mut edges: Vec<Edge>, inputs: Vec<Port>, outputs: Vec<Port>) -> Unit {
    for (i, h) in children.iter().enumerate() {
        let Some(u) = store.resolve(h) else { continue };
        let UnitBody::Primitive { name } = &u.body else { continue };
        let (i, trigger) = (i as u32, u.inputs.len().saturating_sub(1) as u32);
        if !(holon_core::is_part_read(name) || holon_core::is_operator(name)) || edges.iter().any(|e| e.to_child == i && e.to_port == trigger) {
            continue;
        }
        if let Some(from) = edges.iter().find(|e| e.to_child == i && e.to_port == 0).map(|e| (e.from_child, e.from_port)) {
            edges.push(Edge { from_child: from.0, from_port: from.1, to_child: i, to_port: trigger });
        }
    }
    Unit { body: UnitBody::Composite { children, edges }, params: vec![], inputs, outputs }
}

/// The composite a template node stands for, its children stored in `store`. Each leaf is the
/// genesis catalog's interface with the given params, so it hashes exactly like the same leaf
/// dropped from the palette. An error message for params the template can't build from.
pub fn build(name: &str, params: &[WParam], store: &mut MapResolver) -> Result<Unit, String> {
    build_reading(name, params, true, store)
}

/// The templates that parse what arrives as JSON for the flow (a route's body, a websocket's
/// message): each gives it on its `json` output.
pub const PARSE_JSON: &[&str] = &["request", "websocket"];

/// Whether the flow reads the parsed form of what a [`PARSE_JSON`] node `id` gives: a wire leaves
/// its `json` output.
pub fn reads_json(id: &str, wires: &[crate::canvas::Wire]) -> bool {
    wires.iter().any(|w| w.source == id && w.source_handle.as_deref() == Some("json"))
}

/// [`build`], where a [`PARSE_JSON`] template parses what arrives only when `reads_json`: as
/// JavaScript's `await req.json()` throws where it is called and nowhere else, a body that isn't
/// JSON is a failed parse only in a flow that reads it. One that never reads it has no parse, its
/// `json` given nothing, so its runs record no parse of the body at all (a parse reached on every
/// request left the same fixed failure words in every run's record, where a secret's own parse
/// could give them too: S2, the record-collision reading's option C).
pub fn build_reading(name: &str, params: &[WParam], reads_json: bool, store: &mut MapResolver) -> Result<Unit, String> {
    let iface = interface(name, params).ok_or_else(|| format!("\"{name}\" is not a template"))?;
    let ports = |ps: Vec<WPort>| ps.into_iter().map(WPort::into_core).collect::<Result<Vec<_>, _>>();
    let (inputs, outputs) = (ports(iface.inputs)?, ports(iface.outputs)?);
    const B: u32 = BOUNDARY;

    match name {
        "request" => {
            let mut leaf = |prim: &str, p: Vec<Param>| add_leaf(store, prim, p, None);
            let mut children = vec![
                leaf("field", vec![frozen("name", "params"), frozen("missing", "nothing")])?,
                leaf("field", vec![frozen("name", "query"), frozen("missing", "nothing")])?,
                leaf("field", vec![frozen("name", "headers"), frozen("missing", "nothing")])?,
                leaf("field", vec![frozen("name", "body"), frozen("missing", "nothing")])?,
            ];
            let mut edges = vec![
                e(B, 0, 0, 0),
                e(B, 0, 1, 0),
                e(B, 0, 2, 0),
                e(B, 0, 3, 0),
                e(B, 0, B, 0), // request: the record itself
                e(0, 0, B, 1),
                e(1, 0, B, 2),
                e(2, 0, B, 3),
                e(3, 0, B, 4),
            ];
            // The body parsed, where the flow reads it: reached where the request is.
            if reads_json {
                children.push(leaf("json_parse", vec![])?);
                edges.extend([e(3, 0, 4, 0), e(B, 0, 4, 1), e(4, 0, B, 5)]);
            }
            Ok(composite(store, children, edges, inputs, outputs))
        }

        // The record, its params and query, and a message's text parsed where the block reads it:
        // the block's unit feeds it.
        "websocket" => {
            socket_block(params)?;
            let mut leaf = |prim: &str, p: Vec<Param>| add_leaf(store, prim, p, None);
            let mut children = vec![leaf("field", vec![frozen("name", "params"), frozen("missing", "nothing")])?, leaf("field", vec![frozen("name", "query"), frozen("missing", "nothing")])?];
            let mut edges = vec![e(B, 0, 0, 0), e(B, 0, 1, 0), e(B, 0, B, 0), e(0, 0, B, 1), e(1, 0, B, 2)];
            if reads_json {
                children.push(leaf("field", vec![frozen("name", "text"), frozen("missing", "nothing")])?);
                children.push(leaf("json_parse", vec![])?);
                edges.extend([e(B, 0, 2, 0), e(2, 0, 3, 0), e(B, 0, 3, 1), e(3, 0, B, 3)]);
            }
            Ok(composite(store, children, edges, inputs, outputs))
        }

        "stripe_verify" => {
            let tolerance = frozen_value(params, "tolerance").unwrap_or("");
            if !digits(tolerance, 1, 6) || tolerance.parse::<u32>().unwrap_or(0) < 1 {
                return Err(format!("tolerance \"{tolerance}\" is not a number of seconds (1–999999)"));
            }
            let mut leaf = |prim: &str, p: Vec<Param>, ins: Option<Vec<Port>>| add_leaf(store, prim, p, ins);
            let text = |v: &str| vec![frozen("value", v), frozen("type", "Text")];
            let number = |v: &str| vec![frozen("value", v), frozen("type", "Number")];
            let acc_item = || vec![Port { name: "acc".into(), ty: Type::Record }, Port { name: "item".into(), ty: Type::Text }];
            let acc = || vec![Port { name: "acc".into(), ty: Type::Record }];
            // (record, "k=v") → record with k set to v: what the header's pieces fold into.
            let pair_children = vec![
                leaf("split", vec![], None)?,
                leaf("const", text("="), None)?,
                leaf("get", vec![frozen("missing", "nothing")], None)?,
                leaf("get", vec![frozen("missing", "nothing")], None)?,
                leaf("const", number("0"), None)?,
                leaf("const", number("1"), None)?,
                leaf("insert", vec![], None)?,
            ];
            let pair = composite(store, 
                pair_children,
                vec![
                    e(B, 1, 0, 0),
                    e(1, 0, 0, 1),
                    e(0, 0, 2, 0),
                    e(4, 0, 2, 1),
                    e(0, 0, 3, 0),
                    e(5, 0, 3, 1),
                    e(B, 0, 6, 0),
                    e(2, 0, 6, 1),
                    e(3, 0, 6, 2),
                    e(6, 0, B, 0),
                ],
                acc_item(),
                acc(),
            );
            // ({want, ok}, piece) → ok once any piece equals want (`v1=<expected>`), each compared
            // in constant time: what the header's pieces fold into for the signature check. `ok`
            // is read as a true or false (`is_truthy`, which it is): read off the record that
            // holds `want`, it would be taken for the signature itself where `||` passes it on as
            // JavaScript's does (stage 3), and a true or false of it ends what is made of it.
            let mut leaf = |prim: &str, p: Vec<Param>, ins: Option<Vec<Port>>| add_leaf(store, prim, p, ins);
            let any_children = vec![
                leaf("field", vec![frozen("name", "want"), frozen("missing", "nothing")], None)?, // 0
                leaf("secure_equals", vec![], None)?,               // 1
                leaf("field", vec![frozen("name", "ok"), frozen("missing", "nothing")], None)?,   // 2
                leaf("or", vec![], None)?,                          // 3
                leaf("with_field", vec![frozen("name", "ok")], None)?, // 4
                leaf("is_truthy", vec![], None)?,                   // 5: ok, a true or false
            ];
            let any_match = composite(store, 
                any_children,
                vec![
                    e(B, 0, 0, 0),
                    e(B, 1, 1, 0),
                    e(0, 0, 1, 1),
                    e(B, 0, 2, 0),
                    e(2, 0, 5, 0),
                    e(5, 0, 3, 0),
                    e(1, 0, 3, 1),
                    e(B, 0, 4, 0),
                    e(3, 0, 4, 1),
                    e(4, 0, B, 0),
                ],
                acc_item(),
                acc(),
            );
            let pair = put(store, pair)?;
            let any_match = put(store, any_match)?;
            let fn_of = |h: &Hash| frozen("fn", &crate::to_hex(h));
            let three = vec![
                Port { name: "a".into(), ty: Type::Text },
                Port { name: "b".into(), ty: Type::Text },
                Port { name: "c".into(), ty: Type::Text },
            ];
            let mut leaf = |prim: &str, p: Vec<Param>, ins: Option<Vec<Port>>| add_leaf(store, prim, p, ins);
            let children = vec![
                leaf("field", vec![frozen("name", "headers"), frozen("missing", "nothing")], None)?, // 0
                leaf("field", vec![frozen("name", "stripe-signature"), frozen("missing", "nothing")], None)?, // 1
                leaf("const", text(","), None)?,                       // 2
                leaf("split", vec![], None)?,                          // 3: the header's pieces
                leaf("record", vec![], None)?,                         // 4
                leaf("fold", vec![fn_of(&pair)], None)?,               // 5: … as a record
                leaf("field", vec![frozen("name", "t"), frozen("missing", "nothing")], None)?,       // 6
                leaf("const", text("v1="), None)?,                     // 7
                leaf("field", vec![frozen("name", "body"), frozen("missing", "nothing")], None)?,    // 8: the raw body, exactly as sent
                leaf("const", text("."), None)?,                       // 9
                leaf("concat", vec![], Some(three))?,                  // 10: t.body, what Stripe signed
                leaf("hmac_sha256", vec![frozen("encoding", "hex")], None)?, // 11
                leaf("field", vec![frozen("name", "ok"), frozen("missing", "nothing")], None)?,      // 12: a v1 signature matches
                leaf("json_parse", vec![], None)?,                     // 13: t as a number
                leaf("subtract", vec![], None)?,                       // 14: its age
                leaf("const", number(tolerance), None)?,               // 15
                leaf("compare", vec![frozen("op", "<=")], None)?,      // 16: recent enough
                leaf("and", vec![], None)?,                            // 17: verified
                leaf("json_parse", vec![], None)?,                     // 18: the event
                leaf("guard", vec![], None)?,                          // 19: … only when verified
                leaf("concat", vec![], None)?,                         // 20: v1=<expected>
                leaf("record", vec![], None)?,                         // 21
                leaf("with_field", vec![frozen("name", "want")], None)?, // 22
                leaf("const", vec![frozen("value", "false"), frozen("type", "Boolean")], None)?, // 23
                leaf("with_field", vec![frozen("name", "ok")], None)?, // 24: {want, ok: false}
                leaf("fold", vec![fn_of(&any_match)], None)?,          // 25: … over every piece of the header
                leaf("is_truthy", vec![], None)?,                      // 26: a v1 signature matches, a true or false
            ];
            let edges = vec![
                e(B, 0, 0, 0),
                e(0, 0, 1, 0),
                e(1, 0, 3, 0),
                e(2, 0, 3, 1),
                e(4, 0, 5, 0),
                e(3, 0, 5, 1),
                e(5, 0, 6, 0),
                e(B, 0, 8, 0),
                e(6, 0, 10, 0),
                e(9, 0, 10, 1),
                e(8, 0, 10, 2),
                e(B, 1, 11, 0),
                e(10, 0, 11, 1),
                e(7, 0, 20, 0),
                e(11, 0, 20, 1),
                e(21, 0, 22, 0),
                e(20, 0, 22, 1),
                e(22, 0, 24, 0),
                e(23, 0, 24, 1),
                e(24, 0, 25, 0),
                e(3, 0, 25, 1),
                e(25, 0, 12, 0),
                e(6, 0, 13, 0),
                e(B, 0, 13, 1),
                e(B, 2, 14, 0),
                e(13, 0, 14, 1),
                e(14, 0, 16, 0),
                e(15, 0, 16, 1),
                e(12, 0, 26, 0),
                e(26, 0, 17, 0),
                e(16, 0, 17, 1),
                e(8, 0, 18, 0),
                e(B, 0, 18, 1),
                e(17, 0, 19, 0),
                e(18, 0, 19, 1),
                e(19, 0, B, 0),
                e(17, 0, B, 1),
            ];
            Ok(composite(store, children, edges, inputs, outputs))
        }

        "every" => {
            period(frozen_value(params, "seconds").unwrap_or(""))?;
            let clock = add_leaf(store, "clock", vec![], None)?;
            Ok(composite(store, vec![clock], vec![e(0, 0, B, 0)], inputs, outputs))
        }

        "on_file" => {
            let t = file_trigger(params)?;
            let mut p = vec![frozen("folder", &t.folder)];
            if t.deleted {
                p.push(frozen("on", "deleted"));
            }
            if !t.matching.is_empty() {
                p.push(frozen("matching", &t.matching));
            }
            let arrival = add_leaf(store, "file_arrival", p, None)?;
            Ok(composite(store, vec![arrival], vec![e(0, 0, B, 0)], inputs, outputs))
        }

        "on_mail" => {
            let mail = mail_name(params)?;
            let arrival = add_leaf(store, "mail_arrival", vec![frozen("mail", &mail)], None)?;
            Ok(composite(store, vec![arrival], vec![e(0, 0, B, 0)], inputs, outputs))
        }

        "on_feed" => {
            let feed = feed_name(params)?;
            let event = add_leaf(store, "feed_event", vec![frozen("feed", &feed)], None)?;
            Ok(composite(store, vec![event], vec![e(0, 0, B, 0)], inputs, outputs))
        }

        "on_queue" => {
            let queue = queue_name(params)?;
            let message = add_leaf(store, "queue_message", vec![frozen("queue", &queue)], None)?;
            Ok(composite(store, vec![message], vec![e(0, 0, B, 0)], inputs, outputs))
        }

        // What was sent, passed through: the action handler feeds it, the block reads it.
        "action" => {
            action_name(params)?;
            Ok(composite(store, vec![], vec![e(B, 0, B, 0)], inputs, outputs))
        }

        // The handler's uncaught failure, passed through to the handler's outputs, where the host
        // reads it by its name ([`UNCAUGHT`]).
        "uncaught" => Ok(composite(store, vec![], vec![e(B, 0, B, 0)], inputs, outputs)),

        // respond
        _ => {
            let status = frozen_value(params, "status").unwrap_or("");
            let n: u32 = status.parse().unwrap_or(0);
            if !digits(status, 3, 3) || !(200..=599).contains(&n) {
                return Err(format!("status \"{status}\" is not an HTTP status a reply can have (200–599)"));
            }
            let missing = frozen_value(params, "missing").unwrap_or("");
            let m: u32 = missing.parse().unwrap_or(0);
            if !missing.is_empty() && (!digits(missing, 3, 3) || !(400..=599).contains(&m)) {
                return Err(format!("missing \"{missing}\" is not an error status (400–599)"));
            }
            let with_headers = frozen_value(params, "headers") == Some("true");
            let has_body = inputs.iter().any(|p| p.name == "body");
            let mut leaf = |prim: &str, p: Vec<Param>| add_leaf(store, prim, p, None);
            // The status: the param's, or (`status_input: true`) the last input's, so a streamed
            // reply answers with its call's status.
            let wired = inputs.iter().position(|p| p.name == "status").map(|i| i as u32);
            let mut children = vec![leaf("record", vec![])?];
            let mut edges = Vec::new();
            match wired {
                Some(port) => {
                    children.push(leaf("with_field", vec![frozen("name", "status")])?);
                    edges.extend([e(0, 0, 1, 0), e(B, port, 1, 1)]);
                }
                None => {
                    children.push(leaf("const", vec![frozen("value", status), frozen("type", "Number")])?);
                    children.push(leaf("with_field", vec![frozen("name", "status")])?);
                    edges.extend([e(0, 0, 2, 0), e(1, 0, 2, 1)]);
                }
            }
            // Input 0, the request, is deliberately left unread (see the module doc). The envelope
            // grows field by field: status, the body when there is one, the headers when asked.
            let mut last = children.len() as u32 - 1;
            if has_body {
                children.push(leaf("with_field", vec![frozen("name", "body")])?);
                let k = children.len() as u32 - 1;
                edges.extend([e(last, 0, k, 0), e(B, 1, k, 1)]);
                last = k;
            }
            if with_headers {
                children.push(leaf("with_field", vec![frozen("name", "headers")])?);
                let k = children.len() as u32 - 1;
                let port = if has_body { 2 } else { 1 };
                edges.extend([e(last, 0, k, 0), e(B, port, k, 1)]);
                last = k;
            }
            if has_body && !missing.is_empty() {
                // No body, no envelope: `default` stands in the error envelope (it fires on an
                // absent input).
                let error = if m == 404 { "not found" } else { "no value to answer with" };
                let fallback = format!(r#"{{"status":{m},"body":{{"error":"{error}"}}}}"#);
                children.push(leaf("default", vec![frozen("value", &fallback), frozen("type", "Json")])?);
                let k = children.len() as u32 - 1;
                edges.extend([e(last, 0, k, 0)]);
                last = k;
            }
            // `failed: true`: the handler's uncaught failure (S2), its last input. Where it arrived
            // the answer is 500 with its message, `{"error": message}` as the server's own errors
            // are; the lines below the failure didn't run, so nothing else is answered.
            if let Some(port) = inputs.iter().position(|p| p.name == "failed").map(|i| i as u32) {
                let first = children.len() as u32;
                for (prim, p) in [
                    ("field", vec![frozen("name", "message"), frozen("missing", "nothing")]),
                    ("record", vec![]),
                    ("with_field", vec![frozen("name", "error")]),
                    ("record", vec![]),
                    ("const", vec![frozen("value", "500"), frozen("type", "Number")]),
                    ("with_field", vec![frozen("name", "status")]),
                    ("with_field", vec![frozen("name", "body")]),
                    ("coalesce", vec![]),
                ] {
                    children.push(leaf(prim, p)?);
                }
                let [message, rec, error, env, code, status, body, either]: [u32; 8] = std::array::from_fn(|i| first + i as u32);
                edges.extend([
                    e(B, port, message, 0),
                    e(rec, 0, error, 0),
                    e(message, 0, error, 1),
                    e(env, 0, status, 0),
                    e(code, 0, status, 1),
                    e(status, 0, body, 0),
                    e(error, 0, body, 1),
                    e(body, 0, either, 0),
                    e(last, 0, either, 1),
                ]);
                last = either;
            }
            edges.push(e(last, 0, B, 0));
            Ok(composite(store, children, edges, inputs, outputs))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holon_core::Resolver;

    fn names(ps: &[Port]) -> Vec<&str> {
        ps.iter().map(|p| p.name.as_str()).collect()
    }
    fn parts(u: &Unit) -> (&[Hash], &[Edge]) {
        match &u.body {
            UnitBody::Composite { children, edges } => (children, edges),
            UnitBody::Primitive { .. } | UnitBody::Module { .. } => (&[], &[]),
        }
    }
    fn prim_name(store: &MapResolver, h: &Hash) -> String {
        match &store.resolve(h).unwrap().body {
            UnitBody::Primitive { name } => name.clone(),
            UnitBody::Composite { .. } | UnitBody::Module { .. } => String::new(),
        }
    }

    #[test]
    fn request_splits_the_record_and_passes_it_through() {
        let mut store = MapResolver::new();
        let u = build("request", &defaults("request").unwrap(), &mut store).unwrap();
        assert_eq!(names(&u.outputs), ["request", "params", "query", "headers", "body", "json"]);
        assert!(parts(&u).1.contains(&e(BOUNDARY, 0, BOUNDARY, 0)));
        assert!(u.params.is_empty(), "the route lives on the endpoint, not in the handler's identity");
    }

    #[test]
    fn respond_with_and_without_a_body_and_not_a_bad_status() {
        let mut store = MapResolver::new();
        let f = WParam::frozen;
        assert_eq!(names(&build("respond", &[f("status", "201")], &mut store).unwrap().inputs), ["request", "body"]);
        assert_eq!(names(&build("respond", &[f("status", "204")], &mut store).unwrap().inputs), ["request"]);
        // `headers: true` adds a third input (a second, for a 204), and nothing else changes: the
        // respond without it is the unit it always was.
        assert_eq!(names(&build("respond", &[f("status", "200"), f("missing", "404"), f("headers", "true")], &mut store).unwrap().inputs), ["request", "body", "headers"]);
        assert_eq!(names(&build("respond", &[f("status", "204"), f("headers", "true")], &mut store).unwrap().inputs), ["request", "headers"]);
        let plain = build("respond", &[f("status", "200"), f("missing", "404")], &mut store).unwrap();
        let no_flag = build("respond", &[f("status", "200"), f("missing", "404"), f("headers", "false")], &mut store).unwrap();
        assert_eq!(plain, no_flag);
        // `status_input: true` adds the status as the last input, in place of the param's const;
        // without it (or false), the unit it always was.
        let wired = build("respond", &[f("status", "200"), f("missing", "404"), f("headers", "true"), f("status_input", "true")], &mut store).unwrap();
        assert_eq!(names(&wired.inputs), ["request", "body", "headers", "status"]);
        let (children, edges) = parts(&wired);
        assert!(children.iter().all(|c| prim_name(&store, c) != "const"), "the status is the input's, not a const");
        assert!(edges.contains(&e(BOUNDARY, 3, 1, 1)), "the status input feeds the first with_field");
        let unflagged = build("respond", &[f("status", "200"), f("missing", "404"), f("headers", "false"), f("status_input", "false")], &mut store).unwrap();
        assert_eq!(plain, unflagged);
        let with = build("respond", &[f("status", "303"), f("missing", "400"), f("headers", "true")], &mut store).unwrap();
        let (children, _) = parts(&with);
        assert_eq!(children.len(), 6, "record, status, with_field status, with_field body, with_field headers, the fallback");
        for bad in ["99", "2xx", "600", "2000"] {
            assert!(build("respond", &[f("status", bad)], &mut store).unwrap_err().contains("not an HTTP status"), "{bad}");
        }
        let err = build("respond", &[f("status", "200"), f("missing", "200")], &mut store).unwrap_err();
        assert!(err.contains("not an error status"));
    }

    #[test]
    fn respond_ends_in_a_default_answering_the_missing_status() {
        let mut store = MapResolver::new();
        let f = WParam::frozen;
        let u = build("respond", &[f("status", "200"), f("missing", "404")], &mut store).unwrap();
        let (children, edges) = parts(&u);
        assert_eq!(prim_name(&store, &children[4]), "default");
        assert_eq!(
            store.resolve(&children[4]).unwrap().params,
            [frozen("value", r#"{"status":404,"body":{"error":"not found"}}"#), frozen("type", "Json")]
        );
        assert!(edges.contains(&e(3, 0, 4, 0)));
        let out: Vec<_> = edges.iter().filter(|x| x.to_child == BOUNDARY).cloned().collect();
        assert_eq!(out, [e(4, 0, BOUNDARY, 0)]);
        // Without the param (an older node), or for a 204 (no body to miss), no fallback.
        for params in [vec![f("status", "200")], vec![f("status", "204"), f("missing", "404")]] {
            let u = build("respond", &params, &mut store).unwrap();
            assert!(parts(&u).0.iter().all(|c| prim_name(&store, c) != "default"));
        }
        assert_eq!(defaults("respond").unwrap(), [f("status", "200"), f("missing", "404"), f("headers", "false"), f("status_input", "false"), f("failed", "false")]);
    }

    #[test]
    fn stripe_verify_refuses_a_tolerance_that_isnt_seconds() {
        let mut store = MapResolver::new();
        for bad in ["0", "", "1234567", "5s"] {
            assert!(build("stripe_verify", &[WParam::frozen("tolerance", bad)], &mut store).is_err(), "{bad}");
        }
        assert!(build("stripe_verify", &defaults("stripe_verify").unwrap(), &mut store).is_ok());
    }

    /// A stripe_verify a function placed is found again by its unit's hash, at its own tolerance
    /// as at the default; a composite that isn't a template is nothing.
    #[test]
    fn a_templates_unit_is_found_again() {
        for tolerance in ["300", "60"] {
            let mut store = MapResolver::new();
            let params = vec![WParam::frozen("tolerance", tolerance)];
            let unit = build("stripe_verify", &params, &mut store).unwrap();
            let hash = store.insert(unit.clone()).unwrap();
            assert_eq!(instance_of(&hash, &unit, &store), Some(("stripe_verify", params)), "{tolerance}");
        }
        let mut store = MapResolver::new();
        let unit = build("stripe_verify", &defaults("stripe_verify").unwrap(), &mut store).unwrap();
        let UnitBody::Composite { children, edges } = &unit.body else { panic!("a composite") };
        let other = Unit { body: UnitBody::Composite { children: children[1..].to_vec(), edges: edges.clone() }, ..unit.clone() };
        let hash = store.insert(other.clone()).unwrap();
        assert_eq!(instance_of(&hash, &other, &store), None);
    }

    #[test]
    fn every_template_has_an_interface_defaults_and_words() {
        for t in TEMPLATES {
            let params = defaults(t).unwrap();
            assert!(interface(t, &params).is_some() && describe(t).is_some(), "{t}");
        }
        assert!(interface("add", &[]).is_none() && !is_template("add"));
    }

    /// `action` passes what was sent through, its name checked.
    #[test]
    fn action_passes_what_was_sent_through() {
        let mut store = MapResolver::new();
        let unit = build("action", &[WParam::frozen("name", "reset")], &mut store).unwrap();
        assert_eq!((names(&unit.inputs), names(&unit.outputs)), (vec!["input"], vec!["input"]));
        assert!(matches!(&unit.body, UnitBody::Composite { children, edges } if children.is_empty() && edges == &[e(BOUNDARY, 0, BOUNDARY, 0)]));
        for bad in ["", "a b", "../x"] {
            assert!(build("action", &[WParam::frozen("name", bad)], &mut store).is_err(), "{bad:?}");
        }
    }

    /// `on_file` is a `file_arrival` leaf with the node's line: its handle is the file's, sourced
    /// as the old form's is, so core reads its trigger and its capability alike.
    #[test]
    fn on_file_is_a_file_arrival_with_its_line() {
        let mut store = MapResolver::new();
        let p = |on: &str, matching: &str| vec![WParam::frozen("folder", "drop"), WParam::frozen("on", on), WParam::frozen("matching", matching)];
        let unit = build("on_file", &p("deleted", "*.csv"), &mut store).unwrap();
        let caps = holon_core::capabilities(&unit, &store);
        assert!(caps.contains(holon_core::Capability::FileArrival("drop".into())));
        let t = holon_core::file_triggers(&unit, &store);
        assert_eq!(t, [holon_core::FileTrigger { folder: "drop".into(), deleted: true, matching: "*.csv".into() }]);
        assert!(build("on_file", &p("new", ""), &mut store).is_ok());
        for bad in [p("moved", ""), p("new", "a**"), vec![WParam::frozen("folder", "../up")]] {
            assert!(build("on_file", &bad, &mut store).is_err(), "{bad:?}");
        }
    }

    /// `on_mail` is a `mail_arrival` leaf naming its mail: the message is sourced, and core reads
    /// its capability from it.
    #[test]
    fn on_mail_is_a_mail_arrival_naming_its_mail() {
        let mut store = MapResolver::new();
        let unit = build("on_mail", &[WParam::frozen("mail", "remit")], &mut store).unwrap();
        assert!(holon_core::capabilities(&unit, &store).contains(holon_core::Capability::MailArrival("remit".into())));
        for bad in ["", "re-mit", "../up"] {
            assert!(build("on_mail", &[WParam::frozen("mail", bad)], &mut store).is_err(), "{bad:?}");
        }
    }

    /// `on_feed` is a `feed_event` leaf naming its feed: the event is sourced, and core reads its
    /// capability from it.
    #[test]
    fn on_feed_is_a_feed_event_naming_its_feed() {
        let mut store = MapResolver::new();
        let unit = build("on_feed", &[WParam::frozen("feed", "prices")], &mut store).unwrap();
        assert!(holon_core::capabilities(&unit, &store).contains(holon_core::Capability::FeedEvent("prices".into())));
        for bad in ["", "pri-ces", "../up"] {
            assert!(build("on_feed", &[WParam::frozen("feed", bad)], &mut store).is_err(), "{bad:?}");
        }
    }

    /// `on_queue` is a `queue_message` leaf naming its queue: the message is sourced, and core
    /// reads its capability from it.
    #[test]
    fn on_queue_is_a_queue_message_naming_its_queue() {
        let mut store = MapResolver::new();
        let unit = build("on_queue", &[WParam::frozen("queue", "payouts")], &mut store).unwrap();
        assert!(holon_core::capabilities(&unit, &store).contains(holon_core::Capability::QueueMessage("payouts".into())));
        for bad in ["", "pay-outs", "../up"] {
            assert!(build("on_queue", &[WParam::frozen("queue", bad)], &mut store).is_err(), "{bad:?}");
        }
    }
}

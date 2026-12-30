//! The authoritative interface of every genesis primitive.
//!
//! Core already maps a primitive *name* to two properties, each in one place: its **behaviour**
//! ([`crate::primitives::compute`]) and its **capability** ([`crate::capabilities_of`]). This is the
//! third axis — a name → its typed **interface** (named input ports, output type, default params) —
//! so the genesis set is defined *by code*, not re-asserted by hand in every test and (next) the
//! editor's palette. Same fail-closed contract: an unknown name yields `None`.
//!
//! The 42 leaves and their grouping are §13a of the design doc (37 original + `to_text`/`is_truthy`/`guard`/`default`/`equals`). The *types* are read off `compute`'s
//! arity/coercions and `eval`'s higher-order handling: variadic leaves (`add`, `and`, `concat`,
//! `list`, …) get their canonical arity 2 (true variadic editing is a later editor concern);
//! polymorphic leaves use [`Type::Any`] (the wiring check already treats `Any` as compatible);
//! `map`/`fold` carry their function as an **open** `fn` param (the editor binds it), matching the
//! evaluator. `interface_of` returns a *default-configured* unit (`const` at `Number 0`, `compare` at
//! `op="="`) so the palette drops a usable, valid node. See primitive-catalog-L4.

use crate::{Param, Port, Type, Unit, UnitBody};

/// Every genesis primitive name (§13a), in manifest order. The enumeration source for the catalog.
pub const GENESIS: &[&str] = &[
    // pure — language core (16)
    "const", "add", "multiply", "subtract", "divide", "compare", "and", "or", "not", "select",
    "cons", "head", "tail", "is_empty", "fold", "map",
    // pure — numbers (12): JavaScript's Math, Number and numeric operators (numbers.rs), a family
    // of functions told apart by a frozen param (`FAMILIES`)
    "math", "max", "min", "aggregate", "atan2", "power", "remainder", "negate", "bitwise", "number_test", "to_number",
    "number_format",
    // pure — text (19): JavaScript's string methods and the URI functions (texts.rs), counting
    // UTF-16 code units; `slice` and `index_of` take a list too, as JavaScript names them on both
    "concat", "uppercase", "lowercase", "text_length", "slice", "index_of", "split",
    "text_at", "code_at", "from_codes", "text_contains", "trim", "pad", "repeat", "replace", "normalize",
    "uri_encode", "uri_decode", "is_well_formed",
    // pure — list convenience, demotion-deferred (7)
    "list", "get", "append", "extend", "length", "sum", "join",
    // pure — lists (22): JavaScript's array methods (lists.rs). The higher-order ones take their
    // function as `map` does; `at`, `includes` and `last_index_of` take a text too
    "at", "indices", "entries", "any", "all", "filter", "find", "find_index", "find_last", "find_last_index", "sort_by",
    "includes", "last_index_of", "reverse", "to_spliced", "with_item", "fill", "copy_within", "sort", "flat", "is_list",
    "unique",
    // pure — counting (1): 0 to n-1, n capped, so a map over it still ends
    "range",
    // pure — product constructor (1)
    "pair",
    // pure — sum constructor (2)
    "some", "none",
    // pure — record kit (8): field names frozen (field, with_field, without_field), or keys that
    // arrive on a wire (lookup, insert, remove), e.g. a route's path param
    "record", "field", "with_field", "without_field", "keys", "lookup", "insert", "remove",
    // pure — records (7): JavaScript's Object functions, `in`, spread, `typeof` and `Object.is`
    // (records.rs); `group_by` takes its function as `map` does
    "values", "from_entries", "merge", "has", "group_by", "same_value", "type_of",
    // pure — JSON (2)
    "json_parse", "json_stringify",
    // pure — dates (5): JavaScript's Date in UTC, a date its time value in milliseconds (dates.rs)
    "date_part", "date_utc", "date_set", "date_text", "date_parse",
    // pure — calendars (4): months and days added at a fixed offset, and business days over closing
    // days given as data (dates.rs, host-capabilities L4 §5.1.3)
    "date_add", "business_day_add", "business_days_between", "is_business_day",
    // pure — signatures and encodings (5): checking a webhook's signature, over a text or bytes
    "sha256", "hmac_sha256", "hex", "base64", "secure_equals",
    // pure — bytes (6): a text's encodings, a length, a join, and the numbers 0 to 255 they are;
    // `slice` takes bytes too (host-capabilities L4 §5.10.1)
    "text_to_bytes", "bytes_to_text", "bytes_length", "bytes_concat", "bytes_to_list", "list_to_bytes",
    // pure — decimals (7): exact, over amounts written as text (decimals.rs, host-capabilities L4
    // §5.1.1)
    "decimal_add", "decimal_sub", "decimal_mul", "decimal_div", "decimal_round", "decimal_sum", "decimal_compare",
    // pure — CSV (2): RFC 4180, both ways (csv.rs)
    "csv_parse", "csv_format",
    // pure — XML (5): an element as JsonML's list, both ways, and read by path (xml.rs)
    "xml_parse", "xml_format", "xml_find", "xml_text", "xml_attribute",
    // pure — compression (4): gzip and zip, both ways, the same bytes everywhere (compress.rs,
    // host-capabilities L4 §5.1.7)
    "gzip", "gunzip", "zip", "unzip",
    // pure — JWT (2): a token verified with the key that decides its algorithm, or read without
    // trusting it (jwt.rs, host-capabilities L4 §5.1.9)
    "jwt_verify", "jwt_decode",
    // pure — OpenPGP (3): a message encrypted to a public key, a detached signature checked with
    // one, and what a key says (pgp.rs, host-capabilities L4 §5.1.11)
    "pgp_encrypt", "pgp_verify", "pgp_key",
    // pure — universal, any-typed (12): as_text is to_text's message form, the identity on text;
    // coalesce is the first input that arrived, `default` with its fallback on a wire; has_value
    // whether its input arrived; drop_null passes its input on unless it is null, so `??` counts a null
    // as missing; called_on is what a method is called on, which fails where that is missing or null
    // (stage 3 step 8); strict_equals is `===`, false where one side is missing; fail is nothing, its
    // message the run log's reason (the language's `throw`)
    "to_text", "as_text", "is_truthy", "guard", "default", "has_value", "drop_null", "called_on", "coalesce", "equals", "strict_equals", "fail",
    // request/response — performed by the host, answered in the next round (2): a request, and
    // one whose body is a file a handle names
    "http_request", "http_upload", "http_stream",
    // and a call to another deployed flow's action, which the host runs in-process, and a start
    // of one, which doesn't wait for it to end (2)
    "flow_call", "flow_start",
    // drivers — sourced, no compute (8): a new file in a folder starts a run, as a request does,
    // and so does a message that comes to a mailbox, an event a feed sends, and a queue's message
    "clock", "random", "random_bytes", "secret", "file_arrival", "mail_arrival", "feed_event", "queue_message",
    // durable runs — answered by the host when an event arrives, or when people decide (3)
    "await", "resume_token", "approval",
    // state cell (2)
    "store_read", "store_write",
    // collections: keyed items, read by key or in order, put and deleted (4)
    "collection_get", "collection_list", "collection_put", "collection_delete",
    // named folders: files read by name or listed, written and deleted (4); a file's handle, its
    // lines and a slice of it, and a copy by handle (4)
    "file_read", "file_list", "file_write", "file_delete",
    "file_handle", "file_lines", "file_slice", "file_copy",
    // and a file read as bytes, any file (1)
    "file_read_bytes",
    // and a write and a copy that never replace a file (2)
    "file_create", "file_create_copy",
    // databases the host binds: rows a statement reads, one row, and a write when the run
    // finishes (3)
    "db_query", "db_one", "db_exec",
    // and a document database's: documents a filter finds, one document, and an insert, an update
    // and a delete when the run finishes (5)
    "db_find", "db_find_one", "db_insert", "db_update", "db_delete",
    // channels: a pack sent when the run is over, and a route's answer that subscribes (2)
    "channel_send", "channel_subscribe",
    // a route's answer that is a file of a folder, sent by the host (1)
    "file_serve",
    // mail: a message sent through a mail resource an admin binds, once the run is over (1)
    "mail_send",
    // a queue: a message sent to a queue an admin binds, once the run is over (1)
    "queue_send",
    // a log line: kept by the host beside the run's record, not in it (1)
    "log",
    // sink — performed (1)
    "egress",
];

/// Genesis leaves whose `compute` genuinely tolerates any input count — `fold_numbers` /
/// `fold_bools` / an unbounded loop over `inputs` in `primitives.rs` — not the fixed-arity
/// `let [a, b] = inputs else { return None }` pattern most leaves use. `add`/`multiply` fold with
/// identity `0`/`1`; `and`/`or` fold with identity `true`/`false`; `concat`/`list` loop with no
/// count check at all. Every one is well-defined at ANY count, including zero (`max`/`min` keep
/// the largest or smallest, and with none give nothing, as JavaScript gives ±Infinity).
///
/// `subtract`/`divide`/`compare` are deliberately excluded even though they are two-input like
/// `add`: subtraction and division aren't associative, so "variadic subtract" has no natural
/// meaning core has chosen to give it — this list names only the leaves where growing arity is
/// unambiguous, not "everything binary-shaped."
///
/// `map`, `fold` and the other higher-order leaves ([`PASSES_EXTRA`]) grow differently: inputs
/// after their list, of any type, are passed to their function after the item (`fn(item,
/// extra…)`, `fn(acc, item, extra…)`), the same on every application. That is how a lambda's
/// captures reach it as inputs (eval's `eval_map`).
///
/// The 4th catalog fact, alongside `compute` / `capabilities_of` / `interface_of`: which leaves
/// may take more inputs than their entry declares. These leaves' `compute` (eval, for `map` and
/// `fold`) handles whatever count of values it's given; `validate` holds every other leaf's inputs
/// to its entry, and these leaves' extras to the names the editor's "+" gives them
/// (`next_port_name`), typed as one of their own inputs (or as `Any`, for [`PASSES_EXTRA`]).
/// The editor derives "which leaves may grow" from here, the same way it derives everything else,
/// instead of hand-listing names in TypeScript that could silently drift from core.
pub const VARIADIC: &[&str] = &[
    "add", "multiply", "max", "min", "and", "or", "concat", "list", "map", "fold", "any", "all", "filter", "find", "find_index", "find_last",
    "find_last_index", "sort_by", "merge", "group_by", "json_parse", "json_stringify", "date_utc", "date_set", "from_codes", "bytes_concat",
    "decimal_add", "decimal_mul",
];

/// The leaves that ask the host (eval.rs's `Request`): an outbound call, a call to another flow, a
/// durable run's waiting point and its token, and every collection, file and database read. Core
/// never answers one; the host does, and a run's log records the answer, so a replay (the editor's
/// View runs, eager evaluation) answers each from the record and never recomputes it. One list,
/// here: eval.rs's `Request::of` is held to it by a test, eager.rs and the editor's replay read it.
pub const ASKS_HOST: &[&str] = &[
    "http_request", "http_upload", "http_stream", "flow_call", "flow_start", "await", "approval", "resume_token", "collection_get",
    "collection_list", "file_read", "file_read_bytes", "file_list", "file_handle", "file_lines", "file_slice", "db_query", "db_one",
    "db_find", "db_find_one",
];

/// The variadic leaves whose extra inputs are any type, passed to their function, rather than
/// more of the same port: the higher-order leaves, whose function rides their `fn` param.
pub const PASSES_EXTRA: &[&str] = &["map", "fold", "any", "all", "filter", "find", "find_index", "find_last", "find_last_index", "sort_by", "group_by", "json_parse", "json_stringify"];

/// How many inputs a higher-order leaf ([`PASSES_EXTRA`]) hands its function before the extras:
/// `fold` the result so far and the item, `sort_by` the two items it compares, `json_parse`'s
/// reviver and `json_stringify`'s replacer the key and the value, the others the item.
pub fn function_takes(name: &str) -> usize {
    match name {
        "fold" | "sort_by" | "json_parse" | "json_stringify" => 2,
        _ => 1,
    }
}

/// The leaves that share one shape, told apart by a frozen parameter: each leaf, its family
/// parameter and the values that parameter may take. The parameter is part of the unit's hash, so
/// `compare {op: "<"}` and `compare {op: ">"}` never collide, and a value added later re-hashes
/// nothing. Any other value is refused when the flow is wired (`validate`), where it would
/// otherwise give nothing each time it runs.
pub const FAMILIES: &[(&str, &str, &[&str])] = &[
    ("compare", "op", &["=", "!=", "<", "<=", ">", ">="]),
    (
        "math",
        "fn",
        &[
            "abs", "sign", "floor", "ceil", "trunc", "round", "sqrt", "cbrt", "exp", "expm1", "log", "log2", "log10", "log1p", "sin", "cos", "tan", "asin", "acos",
            "atan", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh", "fround", "f16round", "clz32",
        ],
    ),
    ("aggregate", "fn", &["max", "min", "hypot", "sum_precise"]),
    ("bitwise", "op", &["and", "or", "xor", "shl", "shr", "ushr", "imul"]),
    ("number_test", "test", &["finite", "integer", "safe_integer", "nan"]),
    ("number_test", "coerce", &["none", "number"]),
    ("to_number", "grammar", &["number", "float", "int"]),
    ("number_format", "style", &["string", "fixed", "precision", "exponential"]),
    ("slice", "mode", &["length", "end", "substring"]),
    ("code_at", "mode", &["unit", "point"]),
    ("from_codes", "mode", &["unit", "point"]),
    ("text_contains", "at", &["start", "end"]),
    ("trim", "side", &["both", "start", "end"]),
    ("pad", "side", &["start", "end"]),
    ("replace", "count", &["first", "all"]),
    ("normalize", "form", &["NFC", "NFD", "NFKC", "NFKD"]),
    ("uri_encode", "set", &["component", "uri"]),
    ("uri_decode", "set", &["component", "uri"]),
    ("date_part", "part", crate::dates::PARTS),
    ("date_set", "part", crate::dates::SET_PARTS),
    ("date_text", "format", crate::dates::FORMATS),
    ("date_add", "unit", crate::dates::UNITS),
    ("business_day_add", "weekend", crate::dates::WEEKENDS),
    ("business_days_between", "weekend", crate::dates::WEEKENDS),
    ("is_business_day", "weekend", crate::dates::WEEKENDS),
    ("text_to_bytes", "encoding", &["utf8", "hex", "base64", "base64url"]),
    ("bytes_to_text", "encoding", &["utf8", "hex", "base64", "base64url"]),
    ("decimal_div", "rounding", crate::decimals::ROUNDINGS),
    ("decimal_round", "rounding", crate::decimals::ROUNDINGS),
    ("jwt_verify", "leeway", crate::jwt::LEEWAYS),
    ("pgp_encrypt", "armor", crate::pgp::ARMORS),
    ("csv_parse", "header", crate::csv::HEADERS),
    ("csv_parse", "separator", crate::csv::SEPARATORS),
    ("csv_format", "header", crate::csv::HEADERS),
    ("csv_format", "separator", crate::csv::SEPARATORS),
    ("xml_format", "declaration", crate::xml::DECLARATIONS),
    ("xml_format", "layout", crate::xml::LAYOUTS),
    ("field", "missing", MISSING),
    ("lookup", "missing", MISSING),
    ("get", "missing", MISSING),
    ("called_on", "missing", MISSING),
];

/// What a read (`field`, `lookup`, `get`, `called_on`) does when what it reads from is missing or
/// null, its `missing` setting: `fail`, as `a.b`, `a[k]` and `a.m()` are written, or `nothing`, as
/// `a?.b`, `a?.[k]` and `a?.m()` are (owner, 2026-12-19, how the canvas shows a `?.` read: "Same
/// step with a setting."; the words: "Keep"). A read whose setting is `fail` fails there
/// ([`Failing::Reads`]).
pub const MISSING: &[&str] = &["fail", "nothing"];

/// The values leaf `name`'s family parameter `param` may take, if it is one.
pub fn family_values(name: &str, param: &str) -> Option<&'static [&'static str]> {
    FAMILIES.iter().find(|(leaf, p, _)| *leaf == name && *p == param).map(|(_, _, values)| *values)
}

/// Leaf `name`'s interface as placed where it can fail: its catalog entry's ([`interface_of`]),
/// and for one reached as placed ([`REACHED_AS_PLACED`], `a === b`) its reach taken last and its
/// failure given after its answer, as the translator places it.
pub fn interface_failing(name: &str) -> Option<Unit> {
    let mut unit = interface_of(name)?;
    if REACHED_AS_PLACED.contains(&name) {
        unit.inputs.push(Port { name: TRIGGER.into(), ty: Type::Any });
        unit.outputs.push(Port { name: FAILED.into(), ty: Type::Record });
    }
    Some(unit)
}

/// The canonical genesis interface for `name`, or `None` if it is not a genesis primitive
/// (fail-closed, mirroring [`crate::capabilities_of`]).
pub fn interface_of(name: &str) -> Option<Unit> {
    use Type::*;
    // A primitive unit whose body name is the one being asked for.
    let prim = |inputs: Vec<Port>, params: Vec<Param>, output: Type| Unit {
        body: UnitBody::Primitive { name: name.to_string() },
        params,
        inputs,
        outputs: vec![Port { name: "out".to_string(), ty: output }],
    };
    let port = |n: &str, ty: Type| Port { name: n.to_string(), ty };

    let mut unit = match name {
        // ── pure — language core ──
        "const" => prim(
            vec![],
            vec![Param::frozen("value", "0"), Param::frozen("type", "Number")],
            Number,
        ),
        // `add` is JavaScript's `+`: numbers add, and a text on either side joins (texts.rs).
        "add" => prim(vec![port("a", Any), port("b", Any)], vec![], Any),
        "multiply" | "subtract" | "divide" => {
            prim(vec![port("a", Number), port("b", Number)], vec![], Number)
        }
        // Two numbers, or two texts in code-unit order.
        "compare" => prim(
            vec![port("a", Any), port("b", Any)],
            vec![Param::frozen("op", "=")],
            Boolean,
        ),
        // JavaScript's `&&` and `||`: any values in, the one that decides out (stage 3).
        "and" | "or" => prim(vec![port("a", Any), port("b", Any)], vec![], Any),
        "not" => prim(vec![port("v", Boolean)], vec![], Boolean),

        // ── pure — numbers ── a family's function is a frozen param, at its first value.
        "math" => prim(vec![port("x", Number)], vec![Param::frozen("fn", "abs")], Number),
        "max" | "min" | "power" | "remainder" => prim(vec![port("a", Number), port("b", Number)], vec![], Number),
        // JavaScript's `-x` (stage 3, the owner 2026-12-22: "Use \"cannot negate\""): its own
        // step, so a failure names what was written, not the `x * -1` it was made as before.
        "negate" => prim(vec![port("x", Number)], vec![], Number),
        "aggregate" => prim(vec![port("xs", Type::List(Box::new(Number)))], vec![Param::frozen("fn", "max")], Number),
        "atan2" => prim(vec![port("y", Number), port("x", Number)], vec![], Number),
        "bitwise" => prim(vec![port("a", Number), port("b", Number)], vec![Param::frozen("op", "and")], Number),
        // Any value: `coerce: "number"` reads it as a number first, `"none"` takes numbers only.
        "number_test" => prim(vec![port("x", Any)], vec![Param::frozen("test", "finite"), Param::frozen("coerce", "none")], Boolean),
        // `radix` and `digits` are optional (core's `has_optional_ports`).
        "to_number" => prim(vec![port("x", Any), port("radix", Number)], vec![Param::frozen("grammar", "number")], Number),
        "number_format" => prim(vec![port("x", Number), port("digits", Number)], vec![Param::frozen("style", "string")], Text),
        "select" => prim(
            vec![port("cond", Boolean), port("if_true", Any), port("if_false", Any)],
            vec![],
            Any,
        ),
        "cons" => prim(vec![port("item", Any), port("list", Type::list_any())], vec![], Type::list_any()),
        "head" => prim(vec![port("list", Type::list_any())], vec![], Any),
        "tail" => prim(vec![port("list", Type::list_any())], vec![], Type::list_any()),
        "is_empty" => prim(vec![port("list", Type::list_any())], vec![], Boolean),
        // higher-order: the function rides an open `fn` param (hex hash once bound), not a port.
        "fold" => prim(
            vec![port("init", Any), port("list", Type::list_any())],
            vec![Param::open("fn", "fn")],
            Any,
        ),
        "map" => prim(vec![port("list", Type::list_any())], vec![Param::open("fn", "fn")], Type::list_any()),

        // ── pure — text ──
        "concat" => prim(vec![port("a", Text), port("b", Text)], vec![], Text),
        "uppercase" | "lowercase" => prim(vec![port("s", Text)], vec![], Text),
        "text_length" => prim(vec![port("s", Text)], vec![], Number),
        // Part of a text or a list. `mode: "length"` reads `end` as a count, `"end"` as a relative
        // position and `"substring"` (a text's) as a position clamped, optional (core's
        // `has_optional_ports`), as are the positions, the limit and the fill below.
        "slice" => prim(
            vec![port("value", Any), port("start", Number), port("end", Number)],
            vec![Param::frozen("mode", "length")],
            Any,
        ),
        "index_of" => prim(vec![port("haystack", Any), port("needle", Any), port("from", Number)], vec![], Number),
        // The pieces of `text` between each `sep`: `join`'s inverse; `limit` keeps that many.
        "split" => prim(vec![port("text", Text), port("sep", Text), port("limit", Number)], vec![], Type::List(Box::new(Text))),
        // `charAt`; a text's `at` is `at`'s. `code_at` is `charCodeAt` (`mode: "unit"`) and
        // `codePointAt` (`"point"`); `from_codes` their inverse, taking more numbers with +.
        "text_at" => prim(vec![port("text", Text), port("index", Number)], vec![], Text),
        "code_at" => prim(vec![port("text", Text), port("index", Number)], vec![Param::frozen("mode", "unit")], Number),
        "from_codes" => prim(vec![port("a", Number)], vec![Param::frozen("mode", "unit")], Text),
        // `startsWith` (`at: "start"`) and `endsWith` (`"end"`); a text's `includes` is
        // `includes`'s.
        "text_contains" => prim(vec![port("text", Text), port("part", Text), port("position", Number)], vec![Param::frozen("at", "start")], Boolean),
        "trim" => prim(vec![port("text", Text)], vec![Param::frozen("side", "both")], Text),
        "pad" => prim(vec![port("text", Text), port("length", Number), port("fill", Text)], vec![Param::frozen("side", "start")], Text),
        "repeat" => prim(vec![port("text", Text), port("count", Number)], vec![], Text),
        "replace" => prim(vec![port("text", Text), port("pattern", Text), port("replacement", Text)], vec![Param::frozen("count", "first")], Text),
        "normalize" => prim(vec![port("text", Text)], vec![Param::frozen("form", "NFC")], Text),
        "uri_encode" | "uri_decode" => prim(vec![port("text", Text)], vec![Param::frozen("set", "component")], Text),
        // `true` for a text, which is always well formed in Holon; nothing for anything else.
        "is_well_formed" => prim(vec![port("value", Any)], vec![], Boolean),

        // ── pure — list convenience ──
        "list" => prim(vec![port("a", Any), port("b", Any)], vec![], Type::list_any()),
        "get" => prim(vec![port("list", Type::list_any()), port("index", Number)], vec![Param::frozen("missing", "fail")], Any),
        "append" => prim(vec![port("list", Type::list_any()), port("item", Any)], vec![], Type::list_any()),
        // `append` adds one item; `extend` adds every item of a second list (`concat` is text's).
        "extend" => prim(vec![port("list", Type::list_any()), port("items", Type::list_any())], vec![], Type::list_any()),
        "length" => prim(vec![port("list", Type::list_any())], vec![], Number),
        "range" => prim(vec![port("n", Number)], vec![], Type::List(Box::new(Number))),
        // sum/join are monomorphic in their element, so they declare it precisely: a typed
        // List<Text> is now refused by sum at wire time (core validate), caught earlier than the
        // old runtime None. A constructed List<Any> still bridges in (the Any wildcard).
        "sum" => prim(vec![port("list", Type::List(Box::new(Number)))], vec![], Number),
        "join" => prim(vec![port("list", Type::List(Box::new(Text))), port("sep", Text)], vec![], Text),

        // ── pure — lists ── the higher-order ones carry their function as `map` does.
        "at" => prim(vec![port("value", Any), port("index", Number)], vec![], Any),
        "indices" => prim(vec![port("list", Type::list_any())], vec![], Type::List(Box::new(Number))),
        // A list's `[index, item]` pairs, or a record's `[key, value]` pairs.
        "entries" => prim(vec![port("value", Any)], vec![], Type::list_any()),
        "any" | "all" => prim(vec![port("list", Type::list_any())], vec![Param::open("fn", "fn")], Boolean),
        "filter" | "sort_by" => prim(vec![port("list", Type::list_any())], vec![Param::open("fn", "fn")], Type::list_any()),
        "find" | "find_last" => prim(vec![port("list", Type::list_any())], vec![Param::open("fn", "fn")], Any),
        "find_index" | "find_last_index" => prim(vec![port("list", Type::list_any())], vec![Param::open("fn", "fn")], Number),
        "includes" => prim(vec![port("haystack", Any), port("needle", Any), port("from", Number)], vec![], Boolean),
        "last_index_of" => prim(vec![port("haystack", Any), port("needle", Any), port("from", Number)], vec![], Number),
        "reverse" | "sort" | "unique" => prim(vec![port("list", Type::list_any())], vec![], Type::list_any()),
        // `count` and `items` are optional, as are `fill`'s and `copy_within`'s `start` and `end`
        // (core's `has_optional_ports`).
        "to_spliced" => prim(
            vec![port("list", Type::list_any()), port("start", Number), port("count", Number), port("items", Type::list_any())],
            vec![],
            Type::list_any(),
        ),
        "with_item" => prim(vec![port("list", Type::list_any()), port("index", Number), port("value", Any)], vec![], Type::list_any()),
        "fill" => prim(
            vec![port("list", Type::list_any()), port("value", Any), port("start", Number), port("end", Number)],
            vec![],
            Type::list_any(),
        ),
        "copy_within" => prim(
            vec![port("list", Type::list_any()), port("target", Number), port("start", Number), port("end", Number)],
            vec![],
            Type::list_any(),
        ),
        // `depth`: a whole number, or `all`.
        "flat" => prim(vec![port("list", Type::list_any())], vec![Param::frozen("depth", "1")], Type::list_any()),
        "is_list" => prim(vec![port("value", Any)], vec![], Boolean),

        // ── pure — product ──
        // pair: the binary Product constructor. Output Product([Any, Any]); the value rides the list
        // value, so its compute is list-of-two — only the declared TYPE differs from `list`, and the
        // recursive checker keeps Product and List apart. Dictionary<K,V> is sugar for List<Pair>.
        // ── pure — record kit ── `name` defaults to "id", so a dropped node is valid at once.
        "record" => prim(vec![], vec![], Type::Record),
        "field" => prim(vec![port("record", Type::Record)], vec![Param::frozen("name", "id"), Param::frozen("missing", "fail")], Any),
        "with_field" => prim(
            vec![port("record", Type::Record), port("value", Any)],
            vec![Param::frozen("name", "id")],
            Type::Record,
        ),
        "without_field" => prim(vec![port("record", Type::Record)], vec![Param::frozen("name", "id")], Type::Record),
        "keys" => prim(vec![port("record", Type::Record)], vec![], Type::List(Box::new(Text))),
        // The same three operations with the key as an input: a record used as a keyed collection.
        "lookup" => prim(vec![port("record", Type::Record), port("key", Text)], vec![Param::frozen("missing", "fail")], Any),
        "insert" => prim(
            vec![port("record", Type::Record), port("key", Text), port("value", Any)],
            vec![],
            Type::Record,
        ),
        "remove" => prim(vec![port("record", Type::Record), port("key", Text)], vec![], Type::Record),

        // ── pure — records ── `merge` takes more records with +; `group_by` its function as
        // `map` does, the key it answers for an item a text.
        "values" => prim(vec![port("record", Type::Record)], vec![], Type::list_any()),
        "from_entries" => prim(vec![port("entries", Type::list_any())], vec![], Type::Record),
        "merge" => prim(vec![port("a", Type::Record), port("b", Type::Record)], vec![], Type::Record),
        "has" => prim(vec![port("record", Type::Record), port("key", Text)], vec![], Boolean),
        "group_by" => prim(vec![port("list", Type::list_any())], vec![Param::open("fn", "fn")], Type::Record),
        "same_value" => prim(vec![port("a", Any), port("b", Any)], vec![], Boolean),
        "type_of" => prim(vec![port("value", Any)], vec![], Text),
        // JSON. `fn`, when set, is a function of the key and the value, as `fold`'s takes two:
        // `json_parse`'s reviver, `json_stringify`'s replacer; unset (`""`), neither is applied.
        // `indent` is the gap itself (the reader writes a number as that many spaces), `keys` a
        // JSON list of the keys to keep, unset `""`; `keys` and `fn` exclusive, as the replacer is
        // one argument in JavaScript.
        "json_parse" => prim(vec![port("text", Text)], vec![Param::frozen("fn", "")], Any),
        "json_stringify" => prim(
            vec![port("value", Any)],
            vec![Param::frozen("indent", ""), Param::frozen("keys", ""), Param::frozen("fn", "")],
            Text,
        ),
        "pair" => prim(vec![port("a", Any), port("b", Any)], vec![], Product(vec![Any, Any])),

        // ── pure — dates ── a date is its time value, milliseconds since 1970 in UTC; a leaf takes
        // a text for it too, as `new Date(t)` does. `date_utc` takes 1 to 7 numbers with + (the
        // year, then month, date, hours, minutes, seconds, milliseconds), `date_set` the date and
        // 1 to 4 numbers, from its `part` on. An `offset` (`"+01:00"`, or minutes east of UTC) is
        // optional (core's `has_optional_ports`): a date's parts read at it.
        "date_part" => prim(vec![port("time", Any), port("offset", Any)], vec![Param::frozen("part", "time")], Number),
        "date_utc" => prim(vec![port("year", Number)], vec![], Number),
        "date_set" => prim(vec![port("time", Any), port("value", Number)], vec![Param::frozen("part", "year")], Number),
        "date_text" => prim(vec![port("time", Any), port("offset", Any)], vec![Param::frozen("format", "iso")], Text),
        "date_parse" => prim(vec![port("text", Text)], vec![], Number),

        // ── pure — calendars (dates.rs, host-capabilities L4 §5.1.3) ── a calendar date is a
        // `YYYY-MM-DD` text or a time value's date in UTC; `holidays`, a list of them, is optional,
        // as `offset` is.
        "date_add" => prim(vec![port("time", Any), port("amount", Number), port("offset", Any)], vec![Param::frozen("unit", "days")], Number),
        "business_day_add" => prim(vec![port("date", Any), port("days", Number), port("holidays", Type::list_any())], vec![Param::frozen("weekend", "sat_sun")], Text),
        "business_days_between" => prim(vec![port("from", Any), port("to", Any), port("holidays", Type::list_any())], vec![Param::frozen("weekend", "sat_sun")], Number),
        "is_business_day" => prim(vec![port("date", Any), port("holidays", Type::list_any())], vec![Param::frozen("weekend", "sat_sun")], Boolean),

        // ── pure — signatures and encodings (crypto.rs) ── digests as lowercase `hex` or `base64`.
        // A text's UTF-8 or bytes, hashed: their ports are `Any` for either.
        "sha256" => prim(vec![port("text", Any)], vec![Param::frozen("encoding", "hex")], Text),
        "hmac_sha256" => prim(vec![port("key", Any), port("message", Any)], vec![Param::frozen("encoding", "hex")], Text),
        "hex" => prim(vec![port("text", Text)], vec![Param::frozen("mode", "encode")], Text),
        // `bytes: "latin1"` is `btoa`/`atob`'s: each character one byte, the standard alphabet.
        "base64" => prim(
            vec![port("text", Text)],
            vec![Param::frozen("mode", "encode"), Param::frozen("alphabet", "standard"), Param::frozen("bytes", "utf8")],
            Text,
        ),
        "secure_equals" => prim(vec![port("a", Any), port("b", Any)], vec![], Boolean),

        // ── pure — bytes (host-capabilities L4 §5.10.1) ──
        "text_to_bytes" => prim(vec![port("text", Text)], vec![Param::frozen("encoding", "utf8")], Bytes),
        "bytes_to_text" => prim(vec![port("bytes", Bytes)], vec![Param::frozen("encoding", "utf8")], Text),
        "bytes_length" => prim(vec![port("bytes", Bytes)], vec![], Number),
        "bytes_concat" => prim(vec![port("a", Bytes), port("b", Bytes)], vec![], Bytes),
        "bytes_to_list" => prim(vec![port("bytes", Bytes)], vec![], Type::List(Box::new(Number))),
        "list_to_bytes" => prim(vec![port("list", Type::list_any())], vec![], Bytes),

        // ── pure — decimals (decimals.rs, host-capabilities L4 §5.1.1) ── a decimal is a text, or
        // a number as its shortest text; every result is a text, a comparison's aside.
        "decimal_add" | "decimal_sub" | "decimal_mul" => prim(vec![port("a", Any), port("b", Any)], vec![], Text),
        "decimal_div" => prim(vec![port("a", Any), port("b", Any), port("scale", Number)], vec![Param::frozen("rounding", "half_even")], Text),
        "decimal_round" => prim(vec![port("a", Any), port("scale", Number)], vec![Param::frozen("rounding", "half_even")], Text),
        "decimal_sum" => prim(vec![port("list", Type::list_any())], vec![], Text),
        "decimal_compare" => prim(vec![port("a", Any), port("b", Any)], vec![], Number),

        // ── pure — CSV (csv.rs) ── records keyed by the first row, or lists; `columns` gives the
        // order records are written in.
        "csv_parse" => prim(vec![port("text", Text)], vec![Param::frozen("header", "first_row"), Param::frozen("separator", ",")], Type::list_any()),
        "csv_format" => prim(
            vec![port("rows", Type::list_any()), port("columns", Type::List(Box::new(Text)))],
            vec![Param::frozen("header", "first_row"), Param::frozen("separator", ",")],
            Text,
        ),

        // ── pure — XML (xml.rs) ── an element is a list: its name, its attributes' record when it
        // has any, its children; read by a path of names.
        "xml_parse" => prim(vec![port("text", Text)], vec![], Type::list_any()),
        "xml_format" => prim(
            vec![port("element", Type::list_any())],
            vec![Param::frozen("declaration", "utf8"), Param::frozen("layout", "compact")],
            Text,
        ),
        "xml_find" => prim(vec![port("element", Type::list_any()), port("path", Text)], vec![], Type::list_any()),
        "xml_text" => prim(vec![port("element", Type::list_any()), port("path", Text)], vec![], Text),
        "xml_attribute" => prim(vec![port("element", Type::list_any()), port("name", Text)], vec![], Text),

        // ── pure — compression (compress.rs) ── a text is gzipped or zipped as its UTF-8; what
        // comes out is bytes, a zip's files a record of them by name.
        "gzip" => prim(vec![port("data", Any)], vec![], Bytes),
        "gunzip" => prim(vec![port("bytes", Bytes)], vec![], Bytes),
        "zip" => prim(vec![port("files", Type::Record)], vec![], Bytes),
        "unzip" => prim(vec![port("bytes", Bytes)], vec![], Type::Record),

        // ── pure — JWT (jwt.rs) ── `now` is an input, as stripe_verify's is: a rerun checks the
        // token at the time the run saw. An issuer or audience left empty isn't checked.
        "jwt_verify" => prim(
            vec![port("token", Text), port("key", Any), port("now", Number)],
            vec![Param::frozen("issuer", ""), Param::frozen("audience", ""), Param::frozen("leeway", "0")],
            Type::Record,
        ),
        "jwt_decode" => prim(vec![port("token", Text)], vec![], Type::Record),

        // ── pure — OpenPGP (pgp.rs) ── A key is armored text or bytes; `keys` one or a list.
        // `random` is the run's random bytes (`random_bytes`), from which every random byte of the
        // message is drawn, so a rerun writes the same message; `now`, as jwt_verify's, decides
        // which keys are valid.
        "pgp_encrypt" => prim(
            vec![port("data", Any), port("keys", Any), port("random", Bytes), port("now", Number)],
            vec![Param::frozen("armor", "binary")],
            Type::Bytes,
        ),
        "pgp_verify" => prim(vec![port("data", Any), port("signature", Any), port("keys", Any), port("now", Number)], vec![], Type::Record),
        "pgp_key" => prim(vec![port("key", Any)], vec![], Type::Record),

        // ── pure — sum (Option) ──
        // Option<T> = Sum([T, Unit]) — arm 0 is "some", arm 1 ("none") is Unit (Product([])),
        // already expressible with no new value kind for THAT half; the new kind is the tag itself
        // ([`crate::Value::Sum`]). some/none are Option-specific, not a generic n-ary injector — the
        // standing example the L4 names; a general inject(tag, value) is deferred until something
        // other than Option asks for it (no constructor needs it yet).
        "some" => prim(vec![port("value", Any)], vec![], Sum(vec![Any, Product(vec![])])),
        "none" => prim(vec![], vec![], Sum(vec![Any, Product(vec![])])),

        // ── pure — universal: accepts every value kind, not a fixed shape ──
        "to_text" | "as_text" => prim(vec![port("value", Any)], vec![], Text),
        "is_truthy" => prim(vec![port("value", Any)], vec![], Boolean),
        "guard" => prim(vec![port("cond", Boolean), port("value", Any)], vec![], Any),
        // `a` when it arrived, else `b`: the fallback on a wire where `default`'s is frozen.
        "coalesce" => prim(vec![port("a", Any), port("b", Any)], vec![], Any),
        // Nothing, ever: what reads it has no value. Its message goes to the run's log.
        "fail" => prim(vec![port("message", Text)], vec![], Any),
        "default" => prim(
            vec![port("value", Any)],
            vec![Param::frozen("value", "0"), Param::frozen("type", "Number")],
            Any,
        ),
        // Whether `value` arrived: true when it did, a NaN or `false` too, false when it didn't.
        // It runs with its input absent, as `default` does.
        "has_value" => prim(vec![port("value", Any)], vec![], Boolean),
        "drop_null" => prim(vec![port("value", Any)], vec![], Any),
        // What a method is called on, `x` in `x.m(…)` (stage 3 step 8; the owner, 2026-12-24, how
        // the canvas shows it: "A step of its own"): JavaScript reads `x.m` first, so it is a read
        // of a part ([`PART_READS`]) named by the method, and gives `x` on.
        "called_on" => prim(vec![port("value", Any)], vec![Param::frozen("name", "method"), Param::frozen("missing", "fail")], Any),
        "equals" => prim(vec![port("a", Any), port("b", Any)], vec![], Boolean),
        "strict_equals" => prim(vec![port("a", Any), port("b", Any)], vec![], Boolean),

        // ── drivers — sourced (no inputs; host-supplied). Concrete where unambiguous, `Any` where
        //    the payload is genuinely polymorphic (the editor may specialize later). ──
        "clock" => prim(vec![], vec![], Number),
        "random" => prim(vec![], vec![], Number),
        "random_bytes" => prim(vec![], vec![], Bytes),
        // The handle of the new file that started the run.
        // `on`: `new` (a file new or changed) or `deleted`; `matching`: a glob on its name, empty
        // for every file. The host reads both from the deployed graph.
        "file_arrival" => prim(
            vec![],
            vec![Param::frozen("folder", "files"), Param::frozen("on", "new"), Param::frozen("matching", "")],
            Type::Record,
        ),
        // The message that came to the mailbox of the mail an admin bound to `mail`, read (mail.rs
        // `received`), which started the run. The host reads the mail from the deployed graph.
        "mail_arrival" => prim(vec![], vec![Param::frozen("mail", "ops")], Type::Record),
        // The event the feed an admin bound to `feed` sent, which started the run (host-capabilities
        // L4 §5.9.2). The host reads the feed from the deployed graph.
        "feed_event" => prim(vec![], vec![Param::frozen("feed", "prices")], Type::Record),
        // The message that came to the queue an admin bound to `queue`, which started the run
        // (host-capabilities L4 §5.9.9). The host reads the queue from the deployed graph.
        "queue_message" => prim(vec![], vec![Param::frozen("queue", "payouts")], Type::Record),
        // A named secret from the deployment's secret store (never in the unit: only its name).
        "secret" => prim(vec![], vec![Param::frozen("name", "api_key")], Text),
        // A durable run's waiting point: its event (the request that resumed the run, or
        // `{expired: true}`), absent until it arrives. `expires` is in seconds (7 days).
        "await" => prim(vec![], vec![Param::frozen("name", "event"), Param::frozen("expires", "604800")], Any),
        // The token that delivers an event to the waiting point named `await` (a callback URL's
        // part, say). The same token for the whole run, however often it is evaluated.
        "resume_token" => prim(vec![], vec![Param::frozen("await", "event")], Text),
        // A waiting point people decide: as its steps say (`person*2`: 2 different people, the
        // canonical text of `approval::Steps`), or one declines. Its value is the decision
        // ({approved, by, …}); it has no token. `shows`, optional, is what those who decide it
        // see of the run (an amount, a payee): the run's input when left unwired.
        "approval" => prim(vec![port("shows", Any)], vec![Param::frozen("name", "approval"), Param::frozen("expires", "604800"), Param::frozen("steps", "person")], Type::Record),

        // ── state cell ── `"key"` (frozen) names which slot this leaf touches — see the
        // keyed-state-capability L4. `capabilities_of` now fails closed without one, the
        // same standard an unrecognized name already gets held to; the default here
        // ("value") keeps a freshly palette-dropped node immediately valid and usable,
        // matching every other leaf's own default-configured convention (`const` at
        // `Number 0`, `compare` at `op="="`).
        "store_read" => prim(vec![], vec![Param::frozen("key", "value")], Any),
        "store_write" => prim(vec![port("value", Any)], vec![Param::frozen("key", "value")], Effect),

        // ── collections ── `collection` (frozen) names which one; the default ("items") keeps a
        // dropped node valid. A listing's prefix and after are optional inputs; it answers a
        // record of up to `limit` items in key order.
        "collection_get" => prim(vec![port("key", Text)], vec![Param::frozen("collection", "items")], Any),
        "collection_list" => prim(
            vec![port("prefix", Text), port("after", Text)],
            vec![Param::frozen("collection", "items"), Param::frozen("limit", "100")],
            Type::Record,
        ),
        "collection_put" => prim(vec![port("key", Text), port("value", Any)], vec![Param::frozen("collection", "items")], Effect),
        "collection_delete" => prim(vec![port("key", Text)], vec![Param::frozen("collection", "items")], Effect),

        // ── named folders ── `folder` (frozen) names which one; the host binds the name to a real
        // folder. A file is read as text by its name (a path inside the folder); a listing is a
        // record of up to `limit` files in name order, as a collection's.
        "file_read" => prim(vec![port("name", Text)], vec![Param::frozen("folder", "files")], Text),
        "file_read_bytes" => prim(vec![port("name", Text)], vec![Param::frozen("folder", "files")], Bytes),
        "file_list" => prim(
            vec![port("prefix", Text), port("after", Text)],
            vec![Param::frozen("folder", "files"), Param::frozen("limit", "100")],
            Type::Record,
        ),
        "file_write" => prim(vec![port("name", Text), port("text", Any)], vec![Param::frozen("folder", "files")], Effect),
        "file_delete" => prim(vec![port("name", Text)], vec![Param::frozen("folder", "files")], Effect),
        // A file of any size without its bytes: a handle `{folder, name, size, hash, modified}`, to
        // pass on or copy. Part of one: `limit` lines from line `from` (from the end when
        // negative), or `length` bytes from `offset`, as text.
        "file_handle" => prim(vec![port("name", Text)], vec![Param::frozen("folder", "files")], Type::Record),
        // A route's answer that is the file a handle of the folder names: the host sends its
        // bytes, if they are still the handle's.
        "file_serve" => prim(vec![port("file", Type::Record)], vec![Param::frozen("folder", "site")], Effect),
        "file_lines" => prim(
            vec![port("name", Text), port("from", Number)],
            vec![Param::frozen("folder", "files"), Param::frozen("limit", "100")],
            Type::List(Box::new(Text)),
        ),
        "file_slice" => prim(vec![port("name", Text), port("offset", Number), port("length", Number)], vec![Param::frozen("folder", "files")], Text),
        "file_copy" => prim(vec![port("name", Text), port("from", Type::Record)], vec![Param::frozen("folder", "files")], Effect),
        // As a write and a copy, landing only where no file has the name: never a replace.
        "file_create" => prim(vec![port("name", Text), port("text", Any)], vec![Param::frozen("folder", "files")], Effect),
        "file_create_copy" => prim(vec![port("name", Text), port("from", Type::Record)], vec![Param::frozen("folder", "files")], Effect),

        // ── databases ── `database` (frozen) names which one, the host binding the name; `sql`
        // (frozen) is the statement, the tables it touches its capabilities (sql.rs). Its
        // parameters, `$1`, `$2`, …, arrive as a list on a wire, never in the text. A query's
        // rows are records by column name; `expect` is how many rows a write must change ("":
        // any number), or nothing it did lands.
        "db_query" => prim(vec![port("params", Type::list_any())], vec![Param::frozen("database", "db"), Param::frozen("sql", "select * from t")], Type::List(Box::new(Type::Record))),
        "db_one" => prim(vec![port("params", Type::list_any())], vec![Param::frozen("database", "db"), Param::frozen("sql", "select * from t")], Type::Record),
        "db_exec" => prim(
            vec![port("params", Type::list_any())],
            vec![Param::frozen("database", "db"), Param::frozen("sql", "delete from t where false"), Param::frozen("expect", "")],
            Effect,
        ),
        // A document database's (MongoDB): `collection` (frozen) is the capability, as a SQL
        // statement's tables are; `filter`, `update`, `document` and `sort` are frozen templates
        // (documents.rs), JSON whose holes, `$1`, `$2`, …, are the `params` list's values. A find
        // answers documents as records; `limit` is how many at most ("": all).
        "db_find" => prim(
            vec![port("params", Type::list_any())],
            vec![Param::frozen("database", "db"), Param::frozen("collection", "items"), Param::frozen("filter", "{}"), Param::frozen("sort", ""), Param::frozen("limit", "")],
            Type::List(Box::new(Type::Record)),
        ),
        "db_find_one" => prim(
            vec![port("params", Type::list_any())],
            vec![Param::frozen("database", "db"), Param::frozen("collection", "items"), Param::frozen("filter", "{}"), Param::frozen("sort", "")],
            Type::Record,
        ),
        "db_insert" => prim(
            vec![port("params", Type::list_any())],
            vec![Param::frozen("database", "db"), Param::frozen("collection", "items"), Param::frozen("document", "{}")],
            Effect,
        ),
        "db_update" => prim(
            vec![port("params", Type::list_any())],
            vec![Param::frozen("database", "db"), Param::frozen("collection", "items"), Param::frozen("filter", "{}"), Param::frozen("update", "{\"$set\":{}}"), Param::frozen("expect", "")],
            Effect,
        ),
        "db_delete" => prim(
            vec![port("params", Type::list_any())],
            vec![Param::frozen("database", "db"), Param::frozen("collection", "items"), Param::frozen("filter", "{}"), Param::frozen("expect", "")],
            Effect,
        ),
        // A channel's pack, sent once the run is over; and a subscription to the channel, which
        // a route answers with (`from`: "new" packs only, or the "kept" ones first).
        "channel_send" => prim(vec![port("pack", Any)], vec![Param::frozen("channel", "updates")], Effect),
        "channel_subscribe" => prim(vec![], vec![Param::frozen("channel", "updates"), Param::frozen("from", "new")], Effect),
        // A message sent through the mail resource an admin bound to `mail`, once the run is over
        // and its writes have landed. `to` is the recipients the text names, each in quotes, or
        // `*` when one is computed: the recipients are part of the grant (mail.rs).
        "mail_send" => prim(vec![port("message", Type::Record)], vec![Param::frozen("mail", "ops"), Param::frozen("to", "*")], Effect),
        // A message sent to the queue an admin bound to `queue`, once the run is over and its
        // writes have landed: `{data, group}`, `group` a FIFO queue's message group.
        "queue_send" => prim(vec![port("message", Type::Record)], vec![Param::frozen("queue", "payouts")], Effect),
        // A line for the deployment's log, which the host keeps apart from its runs: any value
        // but an effect, at a level (the console's: log, info, debug, warn or error).
        "log" => prim(vec![port("message", Any)], vec![Param::frozen("level", "log")], Effect),

        // ── sink ──
        "egress" => prim(vec![port("payload", Any)], vec![], Effect),
        // `method` and `host` are frozen (the host is the capability); the path, headers and
        // body arrive on wires. The response is `{status, headers, body}`, filled in by the host.
        // `scheme` is empty for HTTPS, `http` for a call over plain HTTP, which the flow then
        // needs (`PlainHttp`, inferred from it: kind.rs `hosts_of`).
        "http_request" => prim(
            vec![port("path", Text), port("headers", Type::Record), port("body", Any)],
            vec![Param::frozen("method", "GET"), Param::frozen("host", "example.com"), Param::frozen("scheme", "")],
            Type::Record,
        ),
        // A request whose answer the host also forwards as it arrives: to the route's caller (a
        // streamed reply), or, with `pipe` set, to that channel's subscribers. The flow still gets
        // the whole answer.
        "http_stream" => prim(
            vec![port("path", Text), port("headers", Type::Record), port("body", Any)],
            vec![Param::frozen("method", "POST"), Param::frozen("host", "example.com"), Param::frozen("scheme", ""), Param::frozen("pipe", "")],
            Type::Record,
        ),
        // A call to the action `action` of the deployed flow `flow`, both frozen (they are the
        // permission, `RunsAction("flow/action")`). What it sends is a value, `{}` when left out;
        // the answer is `{answer, run}` when the action ran, `{error, message}` when it didn't,
        // filled in by the host.
        "flow_call" => prim(
            vec![port("input", Any)],
            vec![Param::frozen("flow", "billing"), Param::frozen("action", "charge")],
            Type::Record,
        ),
        // A start of the action `action` of the deployed flow `flow`, its own flow's or another's:
        // the host runs it in-process until it finishes or first waits, and answers then, never
        // waiting for its end: `{answer, run}` when it finished, `{run, waiting}` when it waits
        // (each waiting point with its token), `{error, message}` when it didn't run.
        "flow_start" => prim(
            vec![port("input", Any)],
            vec![Param::frozen("flow", "billing"), Param::frozen("action", "charge")],
            Type::Record,
        ),
        // A request whose body is the file a handle names, its bytes streamed by the host.
        "http_upload" => prim(
            vec![port("path", Text), port("headers", Type::Record), port("file", Type::Record)],
            vec![Param::frozen("method", "PUT"), Param::frozen("host", "example.com"), Param::frozen("scheme", "")],
            Type::Record,
        ),

        _ => return None,
    };
    // A write, a call out or a wait takes its trigger last: what starts it, never read (eval drops
    // it), so a sink belongs to whatever started the run that reaches it (docs/L4s/triggers-L4.md
    // §3), and a wait is asked only where it is reached.
    // (One reached as placed takes neither as the catalog has it: [`REACHED_AS_PLACED`].)
    if takes_a_trigger(name) && !REACHED_AS_PLACED.contains(&name) {
        unit.inputs.push(port(TRIGGER, Any));
    }
    // A step that can fail says so on a second output, after its value: its failure, `{name,
    // message}`, where it failed (the text-means-JavaScript design of 2026-11-24, decision 1).
    if can_fail(name).is_some() && !REACHED_AS_PLACED.contains(&name) {
        unit.outputs.push(port(FAILED, Type::Record));
    }
    Some(unit)
}

/// The output a step that can fail ([`CAN_FAIL`]) gives its failure on, after its value:
/// `{name, message}` where it failed, nothing where it gave a value, wasn't given its inputs or
/// wasn't reached. A step gives one or the other once it runs, never both.
pub const FAILED: &str = "failed";

/// The steps that can fail, each with the failure it gives, as `catch (e)` would see it: `name`
/// as JavaScript names the error, `message` in fixed words. Nothing of what the step was given is
/// in either, so a failure says the same whatever a secret made its input.
///
/// A pure step fails where it was given every input and gave nothing (a text that isn't JSON, a
/// token that doesn't verify): what JavaScript throws there. A request fails where it got no
/// answer, whatever the reason, and a call between flows where the host's answer says one of the
/// kinds its table lists ([`CALL_FAILS`]): [`call_failure`]. Every other answer is a value.
pub const CAN_FAIL: &[(&str, &str, &str)] = &[
    ("json_parse", "SyntaxError", "JSON.parse: the text is not valid JSON"),
    ("csv_parse", "Error", "csv_parse: the text is not valid CSV"),
    ("xml_parse", "Error", "xml_parse: the text is not valid XML"),
    ("uri_decode", "URIError", "URI malformed"),
    ("base64", "InvalidCharacterError", "base64: the text is not valid base64"),
    ("gunzip", "Error", "gunzip: the bytes are not gzip data"),
    ("unzip", "Error", "unzip: the bytes are not a zip archive"),
    ("jwt_decode", "Error", "jwt_decode: the text is not a JWT"),
    ("jwt_verify", "Error", "jwt_verify: the token did not verify"),
    ("pgp_verify", "Error", "pgp_verify: the signature did not verify"),
    ("pgp_key", "Error", "pgp_key: the text is not a PGP public key"),
    ("http_request", "TypeError", "fetch failed"),
    ("http_upload", "TypeError", "fetch failed"),
    ("http_stream", "TypeError", "fetch failed"),
    ("flow_call", "Error", "the call failed"),
    ("flow_start", "Error", "the start failed"),
    // A read the host could not do ([`READS`], [`read_failure`]): the kind in fixed words.
    ("collection_get", "Error", "the collection read failed"),
    ("collection_list", "Error", "the collection read failed"),
    ("file_read", "Error", "the file read failed"),
    ("file_read_bytes", "Error", "the file read failed"),
    ("file_list", "Error", "the file read failed"),
    ("file_handle", "Error", "the file read failed"),
    ("file_lines", "Error", "the file read failed"),
    ("file_slice", "Error", "the file read failed"),
    ("db_query", "Error", "the database read failed"),
    ("db_one", "Error", "the database read failed"),
    ("db_find", "Error", "the database read failed"),
    ("db_find_one", "Error", "the database read failed"),
    // `throw new Error(message)`: the one whose message is what it was handed ([`thrown`]), so
    // its failure holds what made the message (taint.rs).
    ("fail", "Error", ""),
    // A read of a part of a value ([`PART_READS`]): its own rule words its failure
    // ([`Failing::Reads`]); these words name it where a failure is spoken of ("a read above it").
    ("field", "TypeError", "a read"),
    ("lookup", "TypeError", "a read"),
    ("get", "TypeError", "a read"),
    ("called_on", "TypeError", "a read"),
    // A comparison ([`COMPARISONS`]): its own rule words its failure ([`Failing::Compares`]).
    ("compare", "TypeError", "a comparison"),
    ("strict_equals", "TypeError", "a comparison"),
    // A calculation ([`ARITHMETIC`]): its own rule words its failure ([`Failing::Computes`]).
    ("add", "TypeError", "a calculation"),
    ("subtract", "TypeError", "a calculation"),
    ("multiply", "TypeError", "a calculation"),
    ("divide", "TypeError", "a calculation"),
    ("remainder", "TypeError", "a calculation"),
    ("power", "TypeError", "a calculation"),
    ("negate", "TypeError", "a calculation"),
];

/// The failure `fail` gives, `throw new Error(message)`'s: `{name: "Error", message}`, the
/// message as text (`""` where it was handed nothing, as `new Error(undefined)` has).
pub fn thrown(message: Option<&crate::Value>) -> crate::Value {
    let text = match message {
        Some(crate::Value::Text(t)) => t.clone(),
        Some(other) => match crate::primitives::compute("to_text", &[other], &[]) {
            Some(crate::Value::Text(t)) => t,
            _ => String::new(),
        },
        None => String::new(),
    };
    failure("Error", &text)
}

/// The failure leaf `name` gives, if it can fail ([`CAN_FAIL`]): its error's name and message.
pub fn can_fail(name: &str) -> Option<(&'static str, &'static str)> {
    CAN_FAIL.iter().find(|(leaf, _, _)| *leaf == name).map(|&(_, error, message)| (error, message))
}

/// The pure steps that can fail ([`CAN_FAIL`] but the [`CALLS`]), each with the message it fails
/// with where it is reached and handed nothing (decision 2 of the text-means-JavaScript design:
/// "once reached, such a step gives a value or a failure, never neither; not reached: nothing,
/// and no failure"). Its error's name is the leaf's own ([`can_fail`]). Each takes a
/// [`TRIGGER`] last, its reach: not reached, it gives nothing and no failure.
pub const FAILS_WHEN_REACHED: &[(&str, &str)] = &[
    ("json_parse", "JSON.parse: nothing to read"),
    ("csv_parse", "csv_parse: nothing to read"),
    ("xml_parse", "xml_parse: nothing to read"),
    ("uri_decode", "uri_decode: nothing to read"),
    ("base64", "base64: nothing to read"),
    ("gunzip", "gunzip: nothing to read"),
    ("unzip", "unzip: nothing to read"),
    ("jwt_decode", "jwt_decode: nothing to read"),
    ("jwt_verify", "jwt_verify: nothing to read"),
    ("pgp_verify", "pgp_verify: nothing to read"),
    ("pgp_key", "pgp_key: nothing to read"),
    // A throw reached with a message of nothing throws `new Error(undefined)`, whose message is "".
    ("fail", ""),
];

/// The reads of a part of a value a `.` or a `[]` makes: `field` (`a.name`), `lookup` (`a[key]`)
/// and `get` (`xs[i]`), and `called_on`, a method's read off what it is called on (`a.m` in
/// `a.m()`, stage 3 step 8), which gives `a` on. Reached, each fails where what it reads from is
/// missing or null, as JavaScript throws a TypeError there, unless its `missing` setting
/// ([`MISSING`]) is `nothing`, as `a?.name` is written; a part that isn't there is nothing, as
/// JavaScript gives undefined (stage 3, step 4). Each takes its reach ([`takes_a_trigger`]),
/// whatever its setting: not reached, it gives nothing and no failure.
pub const PART_READS: &[&str] = &["field", "lookup", "get", "called_on"];

/// Whether leaf `name` is a read of a part of a value ([`PART_READS`]).
pub fn is_part_read(name: &str) -> bool {
    PART_READS.contains(&name)
}

/// The part a read of a part reads ([`PART_READS`]), as its failure names it: a field or a method
/// by its name, a key or an item by what it is (a key or an index is a value, which a failure
/// never says).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    /// `field`: `cannot read "amount" of nothing`; `called_on`, the method's: `cannot read
    /// "toUpperCase" of nothing`, as JavaScript reads `x.toUpperCase` first.
    Field,
    /// `lookup`: `cannot read a key of nothing`.
    Key,
    /// `get`: `cannot read an item of nothing`.
    Item,
}

/// The comparisons: `compare` (`<`, `<=`, `>`, `>=`, and the canvas's `=` and `!=`) and
/// `strict_equals` (`===`, `!==`). Reached, each fails where its comparison can't be made, in words
/// that name the kinds of what it was handed, never a value (stage 3, step 5: the design's decision
/// 8, the owner 2026-11-24, "Yes, it fails", knowingly stricter than JavaScript, which converts):
/// `compare` where a side is missing or null, or the two aren't two numbers or two texts
/// (`cannot compare a text with a number`); `strict_equals` only where neither side arrived (the
/// owner, 2026-12-18: "Never equal"; one side missing is `false`, as JavaScript's `undefined ===
/// x`). Each takes its reach ([`takes_a_trigger`]): not reached, it gives nothing and no failure.
/// A `strict_equals` does only as placed so ([`REACHED_AS_PLACED`]).
pub const COMPARISONS: &[&str] = &["compare", "strict_equals"];

/// The leaves that take their reach and give their failure only where they are placed so, as a
/// list's method gives its function's failure only where it is placed with `failed`
/// ([`PASSES_EXTRA`]): `strict_equals`, whose catalog entry has neither and never fails (two
/// missing sides give nothing). The translator places `a === b` so, its two sides values that may
/// both be missing; `x === "admin"`, a side always there, can't fail, and is placed as the catalog
/// has it, as `strict_equals(a, b)` is (lower.rs `strict_equals`).
pub const REACHED_AS_PLACED: &[&str] = &["strict_equals"];

/// Whether leaf `name` is a comparison ([`COMPARISONS`]).
pub fn is_comparison(name: &str) -> bool {
    COMPARISONS.contains(&name)
}

/// The calculations: `add` (`+`), `subtract` (`-`), `multiply` (`*`), `divide` (`/`), `remainder`
/// (`%`), `power` (`**`, `Math.pow`) and `negate` (`-x`). Reached, each fails where its
/// calculation can't be made, in words that name the kinds of what it was handed, never a value
/// (stage 3, step 6: the design's decision 8, the owner 2026-11-24, "Yes, it fails", knowingly
/// stricter than JavaScript, which converts, and has NaN and Infinity, which a flow hasn't): a side
/// missing or null (`cannot multiply a number and nothing`, `cannot negate nothing`), two kinds it can't calculate with
/// (`cannot multiply a number and a text`; `add` joins a text with a number or a boolean, as
/// JavaScript's `+` does), a division by zero (`cannot divide a number by zero`), a result past the
/// largest number. Each takes its reach ([`takes_a_trigger`]): not reached, it gives nothing and
/// no failure.
pub const ARITHMETIC: &[&str] = &["add", "subtract", "multiply", "divide", "remainder", "power", "negate"];

/// Whether leaf `name` is a calculation ([`ARITHMETIC`]).
pub fn is_arithmetic(name: &str) -> bool {
    ARITHMETIC.contains(&name)
}

/// Whether leaf `name` is an operator that can fail: a comparison ([`COMPARISONS`]) or a
/// calculation ([`ARITHMETIC`]). Each is a value made of its sides, tied where its line is
/// reached, as a read of a part is.
pub fn is_operator(name: &str) -> bool {
    is_comparison(name) || is_arithmetic(name)
}

/// Whether leaf `name` is a pure step that takes its reach: one of [`FAILS_WHEN_REACHED`], a read
/// of a part ([`PART_READS`]) or an operator ([`COMPARISONS`], [`ARITHMETIC`]). Each computes a
/// value, or its failure where it is reached; none does anything, so none is held back or made
/// for what it does.
pub fn pure_and_reached(name: &str) -> bool {
    given_nothing(name).is_some() || is_part_read(name) || is_operator(name)
}

/// The message pure step `name` fails with where it is reached and handed nothing, if it is one
/// ([`FAILS_WHEN_REACHED`]).
pub fn given_nothing(name: &str) -> Option<&'static str> {
    FAILS_WHEN_REACHED.iter().find(|(leaf, _)| *leaf == name).map(|&(_, message)| message)
}

/// How a pure step that can fail says it failed, once reached: what it was handed and what it
/// gave decide whether it failed, and its failure's words are fixed, or name the kinds of what it
/// was handed, never a value of it (a failure says nearly the same whatever a secret made its
/// input; taint.rs). The leaf's own rule ([`failing`]), which both evaluators ask
/// ([`Failing::failure`]), so a step's failure and its words are its leaf's, not the evaluator's.
///
/// A call or a read of the host's is answered by the host ([`call_failure`], [`read_failure`]), and
/// a throw fails with what it is handed ([`thrown`]): none has a rule here.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Failing {
    /// A step of [`FAILS_WHEN_REACHED`]: handed nothing, it fails in those words; handed every
    /// input and giving nothing (a text that isn't JSON, a token that doesn't verify), in its
    /// [`CAN_FAIL`] words, as JavaScript throws there. `error` names the error both ways.
    GivesNothing { error: &'static str, nothing: &'static str, message: &'static str },
    /// A read of a part of a value ([`PART_READS`]): handed nothing or null to read from, it fails
    /// (`cannot read "amount" of nothing`, `… of null`), unless its `missing` setting is `nothing`;
    /// handed anything else, what it gave is its value, nothing for a part that isn't there.
    Reads { error: &'static str, part: Part },
    /// A comparison ([`COMPARISONS`]): `compare` fails where it gave nothing (a side missing or
    /// null, or two kinds it can't compare), `strict_equals` (`both`) only where neither side
    /// arrived; the words name each side's kind (`cannot compare a text with a number`).
    Compares { error: &'static str, both: bool },
    /// A calculation ([`ARITHMETIC`]): it fails where it gave nothing, in words that name what it
    /// is (`leaf`) and the kinds of the two sides it couldn't calculate with (`cannot multiply a
    /// number and a text`), or why two numbers gave none (`cannot divide a number by zero`).
    Computes { error: &'static str, leaf: &'static str },
}

/// What a comparison's failure calls a value it was handed ([`Failing::Compares`]): its kind,
/// never the value.
fn kind_of(v: Option<&crate::Value>) -> &'static str {
    use crate::Value;
    match v {
        None => "nothing",
        Some(v) if v.is_null() => "null",
        Some(Value::Number(_)) => "a number",
        Some(Value::Text(_)) => "a text",
        Some(Value::Boolean(_)) => "a boolean",
        Some(Value::List(_)) => "a list",
        Some(Value::Record(_)) => "a record",
        Some(Value::Bytes(_)) => "bytes",
        Some(Value::Sum { .. }) => "a choice",
        Some(Value::Effect { .. }) => "an effect",
    }
}

/// The rule pure leaf `name` fails by, once reached ([`Failing`]): none for a leaf that can't
/// fail, or that the host answers, or a throw.
pub fn failing(name: &str) -> Option<Failing> {
    if name == "fail" || CALLS.contains(&name) || is_read(name) {
        return None;
    }
    let (error, message) = can_fail(name)?;
    match name {
        "field" => Some(Failing::Reads { error, part: Part::Field }),
        "lookup" => Some(Failing::Reads { error, part: Part::Key }),
        "get" => Some(Failing::Reads { error, part: Part::Item }),
        "called_on" => Some(Failing::Reads { error, part: Part::Field }),
        "compare" => Some(Failing::Compares { error, both: false }),
        "strict_equals" => Some(Failing::Compares { error, both: true }),
        leaf if is_arithmetic(leaf) => ARITHMETIC.iter().find(|a| **a == leaf).map(|&leaf| Failing::Computes { error, leaf }),
        _ => Some(Failing::GivesNothing { error, nothing: given_nothing(name)?, message }),
    }
}

impl Failing {
    /// The failure of a step placed with `params` that fails by this rule, reached and handed
    /// `given` (each of its inputs but its reach, `None` where it didn't come) and giving `gave`:
    /// `{name, message}`, or none where what it gave is its value.
    pub fn failure(self, params: &[Param], given: &[Option<&crate::Value>], gave: Option<&crate::Value>) -> Option<crate::Value> {
        let setting = |k: &str| params.iter().find(|p| p.name() == k).and_then(|p| p.value());
        match self {
            Failing::GivesNothing { error, nothing, message } => match (given.iter().any(Option::is_none), gave) {
                (true, _) => Some(failure(error, nothing)),
                (false, None) => Some(failure(error, message)),
                (false, Some(_)) => None,
            },
            Failing::Reads { .. } if setting("missing") == Some("nothing") => None,
            Failing::Reads { error, part } => {
                let of = match given.first().copied().flatten() {
                    None => "nothing",
                    Some(v) if v.is_null() => "null",
                    Some(_) => return None,
                };
                let what = match part {
                    Part::Field => format!("\"{}\"", setting("name").unwrap_or_default()),
                    Part::Key => "a key".to_string(),
                    Part::Item => "an item".to_string(),
                };
                Some(failure(error, &format!("cannot read {what} of {of}")))
            }
            Failing::Compares { error, both } => {
                let made = match both {
                    true => given.iter().any(Option::is_some),
                    false => gave.is_some(),
                };
                if made {
                    return None;
                }
                let side = |i: usize| kind_of(given.get(i).copied().flatten());
                Some(failure(error, &format!("cannot compare {} with {}", side(0), side(1))))
            }
            Failing::Computes { .. } if gave.is_some() => None,
            Failing::Computes { error, leaf } => Some(failure(error, &cannot_calculate(leaf, given))),
        }
    }
}

/// Why calculation `leaf` ([`ARITHMETIC`]), handed `given`, gave nothing ([`Failing::Computes`]).
/// Its sides are taken left to right, as JavaScript's `1 + 2 + "a"` is: the first two it couldn't
/// calculate with are named by their kinds; where both were numbers, why they gave none.
fn cannot_calculate(leaf: &str, given: &[Option<&crate::Value>]) -> String {
    use crate::Value;
    let verb = |a: &str, b: &str| match leaf {
        "add" => format!("cannot add {a} and {b}"),
        "subtract" => format!("cannot subtract {b} from {a}"),
        "multiply" => format!("cannot multiply {a} and {b}"),
        "power" => format!("cannot raise {a} to {b}"),
        // One side: what it was handed (a negation of a number never fails).
        "negate" => format!("cannot negate {a}"),
        _ => format!("cannot divide {a} by {b}"),
    };
    // The sides as the calculation reaches them: what the ones before gave, and the next.
    let mut so_far: Option<Value> = given.first().copied().flatten().cloned();
    for next in given.iter().skip(1).copied() {
        let made = match (&so_far, next) {
            (Some(a), Some(b)) => crate::primitives::compute(leaf, &[a, b], &[]),
            _ => None,
        };
        match made {
            Some(v) => so_far = Some(v),
            None => {
                let (a, b) = (so_far.as_ref(), next);
                return match (a, b) {
                    (Some(Value::Number(x)), Some(Value::Number(y))) => out_of_range(leaf, *x, *y),
                    _ => verb(kind_of(a), kind_of(b)),
                };
            }
        }
    }
    // One side only (a step placed with its other input unwired): it is the one that is missing.
    verb(kind_of(so_far.as_ref()), "nothing")
}

/// Why two numbers gave no number for calculation `leaf`: a division by zero, a power JavaScript
/// gives NaN or Infinity for, or a result past the largest number.
fn out_of_range(leaf: &str, a: f64, b: f64) -> String {
    match leaf {
        "divide" | "remainder" if b == 0.0 => "cannot divide a number by zero".into(),
        "power" if a == 0.0 && b < 0.0 => "cannot raise zero to a negative power".into(),
        "power" if a < 0.0 && b.fract() != 0.0 => "cannot raise a negative number to a fraction".into(),
        "add" => "cannot add: the result is too large".into(),
        "subtract" => "cannot subtract: the result is too large".into(),
        "multiply" => "cannot multiply: the result is too large".into(),
        "power" => "cannot raise: the result is too large".into(),
        _ => "cannot divide: the result is too large".into(),
    }
}

/// The reads the host answers from what the run found: a collection's items, a folder's files, a
/// database's rows. Each gives its value (nothing for an item, a file or a row that isn't there,
/// as a property read of one that isn't gives undefined; an empty list or page where nothing
/// matched) or, where the host could not do the read, its failure ([`read_failure`]), whatever
/// kept it from it: a request with no answer fails as `fetch` does (S2 3a), and a read alike (S2
/// step 4). Each takes its reach ([`takes_a_trigger`]): not reached, it isn't asked.
pub const READS: &[&str] = &[
    "collection_get", "collection_list", "file_read", "file_read_bytes", "file_list", "file_handle", "file_lines", "file_slice", "db_query", "db_one",
    "db_find", "db_find_one",
];

/// Whether leaf `name` is a read of the host's ([`READS`]).
pub fn is_read(name: &str) -> bool {
    READS.contains(&name)
}

/// The kinds of read the host could not do, each in the fixed words a read's failure names
/// ([`read_failure`]): what kept it from the read, never what it read or asked by (a name, a
/// table, a value), which stay in the run's record of the read. The host gives one of these for
/// every error its reads can meet (holon's `folders::ReadError`, by the form of its answer); a
/// word not listed is said as `other`.
pub const READ_KINDS: &[(&str, &str)] = &[
    ("not_granted", "the deployment wasn't granted what it reads"),
    ("not_bound", "nothing is bound on this server to the name it reads"),
    ("bad_name", "a file's name that can't name a file in its folder"),
    ("too_large", "more than a run may read (a file's size, rows, bytes)"),
    ("too_many", "more reads than a run may make (files, statements)"),
    ("not_text", "a file read as text that isn't text (UTF-8)"),
    ("io", "the disk or the store couldn't be read"),
    ("not_kept", "what was read couldn't be kept for the run's record"),
    ("bad_query", "a query the host can't read (its SQL or its record)"),
    ("connect", "the database couldn't be reached"),
    ("query", "the database refused the query or failed in it"),
    ("wrong_kind", "the database is of the other kind (SQL for a MongoDB, a find for SQL)"),
];

/// The failure read `leaf` ([`READS`]) gives where the host could not do it, for the reason of
/// kind `kind` ([`READ_KINDS`]): `{name: "Error", message: "the file read failed (too_large)"}`.
/// A kind not listed is said as `other`, so no word the host didn't fix reaches the message.
pub fn read_failure(leaf: &str, kind: &str) -> Option<crate::Value> {
    if !is_read(leaf) {
        return None;
    }
    let (error, message) = can_fail(leaf)?;
    let kind = READ_KINDS.iter().find(|(k, _)| *k == kind).map_or("other", |(k, _)| k);
    Some(failure(error, &format!("{message} ({kind})")))
}

/// Whether leaf `name` is an outbound request (`http_request`, `http_upload`, `http_stream`): one
/// that got no answer fails, by its answer's form ([`call_failure`]), whatever the reason.
pub fn is_request(name: &str) -> bool {
    matches!(name, "http_request" | "http_upload" | "http_stream")
}

/// The kinds of a call's `{error, message}` answer (holon's calls.rs `failure`) that are failures:
/// `failed`, the action ran and failed (a line of it failed outside a `try`, or its run failed
/// before it could settle), as an awaited async function that throws rejects in JavaScript (S2
/// 2f). The other kinds (`waiting`, `refused`, `not_found`, …) are the owner's to decide, each one
/// an entry here; every other answer is a value, as today.
pub const CALL_FAILS: &[&str] = &["failed"];

/// The kinds of a start's answer that are failures: none. A start isn't awaited where it is made
/// (`const h = pay(x)`): in JavaScript a promise that rejects there doesn't stop the caller, so
/// the starter goes on, its value the start's answer as before. What `await h` then does, and what
/// a failed start leaves for `h.run`, are not designed yet (S2 2f).
pub const START_FAILS: &[&str] = &[];

/// The table of answer kinds that are failures for a call between flows (`leaf`, one of
/// [`CALLS`] but a request: [`is_request`]): a start's ([`START_FAILS`]) or a call's
/// ([`CALL_FAILS`]). A request has none: it fails by its answer's form ([`call_failure`]).
pub fn call_fails(leaf: &str) -> &'static [&'static str] {
    match leaf {
        _ if is_request(leaf) => &[],
        "flow_start" => START_FAILS,
        _ => CALL_FAILS,
    }
}

/// Whether leaf `name` is a step that can fail once it runs (S2): a pure one handed nothing or
/// what it can't read ([`FAILS_WHEN_REACHED`]), or a call one of whose answers is a failure (its
/// table, [`call_fails`], lists one). Outside a `try` such a step ends its handler's lines where
/// it fails, and a `catch (e)` around it reads its failure. A call whose table is empty gives
/// every answer as its value: no line ends at it.
pub fn fails_once_run(name: &str) -> bool {
    given_nothing(name).is_some() || is_part_read(name) || is_operator(name) || is_request(name) || is_read(name) || (CALLS.contains(&name) && can_fail(name).is_some() && !call_fails(name).is_empty())
}

/// Whether a step placed as leaf `name` fails once run: a leaf that does ([`fails_once_run`]) but
/// a read whose `missing` setting (`missing`, as placed) is `nothing` ([`reads_quietly`]) and one
/// reached as placed ([`REACHED_AS_PLACED`]) placed without an output `failed` (`has_failed`),
/// or a list's method placed with one, which gives on its function's failure (eval.rs `Did`, S2 3).
pub fn fails_with(name: &str, missing: Option<&str>, has_failed: bool) -> bool {
    (fails_once_run(name) && !reads_quietly(name, missing) && (has_failed || !REACHED_AS_PLACED.contains(&name))) || (has_failed && PASSES_EXTRA.contains(&name))
}

/// Whether a read placed as leaf `name` with its `missing` setting `missing` reads quietly, as
/// `a?.name` does: nothing where what it reads from is missing or null, never a failure
/// ([`PART_READS`]).
pub fn reads_quietly(name: &str, missing: Option<&str>) -> bool {
    is_part_read(name) && missing == Some("nothing")
}

/// The kinds of a call's failure decided by what the call was given rather than by the far side
/// (a header the request can't carry, a body past the limit): where one is listed, a call fed a
/// secret gives a failure that is the secret's (taint.rs), so its failing or not decides nothing
/// the host lets out. None yet: the owner's to decide, each one an entry here.
pub const DECIDED_BY_CONTENT: &[&str] = &[];

/// The failure a call (`leaf`, one of [`CALLS`]) gives for the host's `answer`: `{name, message}`,
/// the answer's kind in the message, in fixed words (`fetch failed (dns)`).
///
/// A request ([`is_request`]) fails by its answer's form: every answer the host gives a request
/// that got no answer is `{status: 0, error, message}` (holon's outbound.rs `failure`), whatever
/// the reason (it couldn't connect, the host wouldn't send it, the reply was too large), and
/// that is a failure, as JavaScript's `fetch` rejects (the owner, 2026-11-26: "Yes, every one").
/// Any answer with a status is a value, whatever the status. No list of kinds: one added later
/// fails as these do. Its `message` (what the transport said) isn't in the failure: the kind is.
///
/// A call between flows fails on an answer whose kind its table lists (`fails`,
/// [`CALL_FAILS`], [`START_FAILS`]).
pub fn call_failure(leaf: &str, answer: &crate::Value, fails: &[&str]) -> Option<crate::Value> {
    use crate::Value;
    let (error, message) = can_fail(leaf)?;
    let Value::Record(r) = answer else { return None };
    let Some(Value::Text(kind)) = r.get("error") else { return None };
    if is_request(leaf) {
        return (r.get("status") == Some(&Value::Number(0.0))).then(|| failure(error, &format!("{message} ({kind})")));
    }
    let kind = fails.iter().find(|k| **k == kind.as_str())?;
    Some(failure(error, &format!("{message} ({kind})")))
}

/// A failure as `catch (e)` sees it: `{name, message}`.
pub fn failure(name: &str, message: &str) -> crate::Value {
    use crate::Value;
    Value::Record(std::collections::BTreeMap::from([("name".to_string(), Value::Text(name.into())), ("message".to_string(), Value::Text(message.into()))]))
}

/// What a list method's failure says of where it failed: the words after its message.
const AT_ITEM: &str = ", at ";

/// The failure a list method's function gave for the item at `place` (from 0) of the list, as
/// the method hands it out (stage 3 step 7): its message names the item, `cannot compare a text
/// with a number, at the 2nd item`. One handed out of a list in that function names its item
/// already, so it names where that list is: `…, at the 2nd item of the 3rd item`. The place is
/// the item's in the list, whichever way the method walks it (`findLast` from the end). Only
/// the message changes; a failure that isn't `{name, message}` is handed out as it is.
pub fn failed_at_item(failure: crate::Value, place: usize) -> crate::Value {
    use crate::Value;
    let Value::Record(mut r) = failure else { return failure };
    let Some(Value::Text(message)) = r.get("message") else { return Value::Record(r) };
    let item = format!("the {} item", ordinal(place + 1));
    let said = match message.rfind(AT_ITEM).filter(|&at| names_items(&message[at + AT_ITEM.len()..])) {
        Some(_) => format!("{message} of {item}"),
        None => format!("{message}{AT_ITEM}{item}"),
    };
    r.insert("message".to_string(), Value::Text(said));
    Value::Record(r)
}

/// Whether `tail` is what [`failed_at_item`] writes after [`AT_ITEM`]: `the 2nd item`, `the 2nd
/// item of the 3rd item`, ….
fn names_items(tail: &str) -> bool {
    tail.split(" of ").all(|part| {
        let Some(n) = part.strip_prefix("the ").and_then(|p| p.strip_suffix(" item")) else { return false };
        let digits = n.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) && n == ordinal(digits.parse().unwrap_or(0))
    })
}

/// `1st`, `2nd`, `3rd`, `4th`, `11th`, `21st`, ….
pub fn ordinal(n: usize) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// Which of `unit`'s outputs is its [`FAILED`] one, for a leaf that can fail, or a module placed
/// with one (its last output, after its answer's).
pub fn failed_output(unit: &Unit) -> Option<usize> {
    match &unit.body {
        UnitBody::Primitive { name } if can_fail(name).is_some() => unit.outputs.iter().position(|p| p.name == FAILED),
        UnitBody::Module { .. } if unit.outputs.last().is_some_and(|p| p.name == FAILED) => Some(unit.outputs.len() - 1),
        _ => None,
    }
}

/// The param of a module unit naming what its calls are in their failure's words: `js` for the
/// engine a `js()` call places, so its failure reads "the js call failed (…)". A module without
/// it, or with a value [`CALL_WORDS`] doesn't list, is "the module call failed (…)".
pub const CALL_PARAM: &str = "call";

/// The values [`CALL_PARAM`] may give the words of a module's failure. A value not listed is said
/// as `module`, so no word the unit's author chose reaches the message.
pub const CALL_WORDS: &[&str] = &["js"];

/// The kinds of a module call that ran and gave no answer (S2 step 5), each with what it means.
/// Each is a failure of the line that made the call, as a throw is in JavaScript: a `catch (e)`
/// around it reads it, and outside one it ends the handler. Its message is the call's fixed
/// words, the kind, and the engine's own account (a budget's name and size, a body's message):
/// `the js call failed (fuel): out of fuel (200000000 instructions)`.
///
/// A call that was handed nothing (an argument missing) isn't run and gives no failure, and one
/// that ran out of the round's pooled fuel fails the whole run, which no `catch` holds, as the
/// round's step limit does.
pub const MODULE_KINDS: &[(&str, &str)] = &[
    ("fuel", "it ran past its own fuel"),
    ("memory", "it asked for memory past its own budget"),
    ("trap", "it trapped: an unreachable, a bounds violation, a division by zero"),
    ("answer", "it answered bytes that aren't a list of values"),
    ("effect", "its answer holds an effect, which only a leaf builds"),
    ("refused", "it couldn't run: not a module, not compiled, not started, or a budget that doesn't read"),
    // The js engine's own: its answer is `{error}`, for a body that threw or a value that can't
    // cross. The `js()` call's composite builds it from that answer (holon-author `js_node`).
    ("threw", "the js body threw, or returned a value that can't cross"),
];

/// A module call's fixed words for kind `kind` ([`MODULE_KINDS`]; one not listed is `other`), as
/// `call` ([`CALL_WORDS`]) says them: `the js call failed (fuel)`.
pub fn module_failed_words(call: Option<&str>, kind: &str) -> String {
    let call = call.filter(|c| CALL_WORDS.contains(c)).unwrap_or("module");
    let kind = MODULE_KINDS.iter().find(|(k, _)| *k == kind).map_or("other", |(k, _)| k);
    format!("the {call} call failed ({kind})")
}

/// The failure module `unit` gives where it ran and gave no answer, of kind `kind`, the engine's
/// account `detail` after the fixed words: `{name: "Error", message}`.
pub fn module_failure(unit: &Unit, kind: &str, detail: &str) -> crate::Value {
    let call = unit.params.iter().find(|p| p.name() == CALL_PARAM).and_then(|p| p.value());
    failure("Error", &format!("{}: {detail}", module_failed_words(call, kind)))
}

/// What the js engine says of an error, split as JavaScript's own reads: the error as its
/// `String(e)` is (`RangeError: a score is from 0 to 100, not 140`), and where in the source it
/// was given the engine placed it, line and column. The engine (Boa) writes a run's error
/// `Name: message (unknown at :L:C)` followed by a frame a line (`\n    at <main> (…)`), and a
/// syntax error `… at line L, col C` with ` (native)` after it. The one rule for every reader of
/// the engine's words: the js step's answer ([`js_answer`]), `holon check`'s mistakes, explain.
pub fn js_said(text: &str) -> (String, Option<(u32, u32)>) {
    // What the engine adds below its first line is indented: a frame, or a line it went on with.
    let head = text.split("\n    ").next().unwrap_or(text);
    let head = head.strip_suffix(" (native)").unwrap_or(head);
    let numbers = |rest: &str| {
        let mut n = rest.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(str::parse::<u32>);
        match (n.next(), n.next()) {
            (Some(Ok(l)), Some(Ok(c))) => Some((l, c)),
            _ => None,
        }
    };
    for marker in [" (unknown at :", " at line "] {
        if let Some(i) = head.rfind(marker)
            && let Some(at) = numbers(&head[i + marker.len()..])
        {
            return (head[..i].to_string(), Some(at));
        }
    }
    (head.to_string(), None)
}

/// A js engine's answer (`{ error }` or `{ value }`), its error said as [`js_said`] splits it:
/// `error` the words alone, `line` and `col` where it was, in the source the engine was given.
/// What a module placed with `call: "js"` gives (eval.rs `run_module_outputs`): the place stays
/// in the step's record, for explain and `holon runs --run`; the words a flow may send on, as
/// `e.message` after the call's fixed words, read as JavaScript's.
pub fn js_answer(answer: crate::Value) -> crate::Value {
    match answer {
        crate::Value::Record(mut r) => {
            if let Some(crate::Value::Text(text)) = r.get("error") {
                let (said, at) = js_said(text);
                r.insert("error".into(), crate::Value::Text(said));
                if let Some((line, col)) = at {
                    r.insert("line".into(), crate::Value::Number(line.into()));
                    r.insert("col".into(), crate::Value::Number(col.into()));
                }
            }
            crate::Value::Record(r)
        }
        other => other,
    }
}

/// The input every sink takes last: the value that starts it (a route's request, a holon's own
/// trigger, whatever `after` names). It is never read; it only has to be there.
pub const TRIGGER: &str = "trigger";

/// The output a higher-order leaf ([`PASSES_EXTRA`]) whose function does something is placed
/// with, after its answer: the Effects its function's applications made, in the order applied
/// (eval.rs `Did`). Such a leaf takes its function's [`TRIGGER`] last, and passes it on to each
/// application with the other values after the item.
pub const DID: &str = "did";

/// The sinks: the leaves whose output is an Effect the host performs, and the calls out. Each
/// takes a [`TRIGGER`] input last. `channel_subscribe` and `file_serve` are a route's answers
/// and take none.
pub const TRIGGERED: &[&str] = &[
    "store_write",
    "collection_put",
    "collection_delete",
    "file_write",
    "file_delete",
    "file_copy",
    "file_create",
    "file_create_copy",
    "db_exec",
    "db_insert",
    "db_update",
    "db_delete",
    "channel_send",
    "mail_send",
    "queue_send",
    "log",
    "egress",
    "http_request",
    "http_upload",
    "http_stream",
    "flow_call",
    "flow_start",
];

/// The waiting points: a wait for an event and a wait for people. Neither is a sink (what it
/// asks is the run's own, answered by the server), but each is a step that does something: a run
/// that asks one parks there. So each takes a [`TRIGGER`] last, as a sink does, and is asked only
/// where it is reached; not connected, never.
pub const WAITS: &[&str] = &["await", "approval"];

/// Whether leaf `name` takes a [`TRIGGER`]: a sink ([`TRIGGERED`]), a wait ([`WAITS`]), a pure
/// step that can fail ([`FAILS_WHEN_REACHED`]), whose reach tells "handed nothing" (a failure)
/// from "nobody asked" (nothing), a read of the host's ([`READS`]), asked only where it is
/// reached, so it fails only there, or a read of a part of a value ([`PART_READS`]) or an
/// operator ([`COMPARISONS`], [`ARITHMETIC`]), each of which fails only where it is reached too.
pub fn takes_a_trigger(name: &str) -> bool {
    TRIGGERED.contains(&name) || WAITS.contains(&name) || pure_and_reached(name) || is_read(name)
}

/// Whether leaf `name` is tied to its reach as a step that can fail is, where it is placed in a
/// branch or below a line that can fail: a pure one ([`FAILS_WHEN_REACHED`]), a read of the
/// host's ([`READS`]), of a part of a value ([`PART_READS`], whatever its setting), or an operator
/// ([`COMPARISONS`], [`ARITHMETIC`]). None is made for what it does: each is a value, computed
/// where it is read.
pub fn reach_tied(name: &str) -> bool {
    pure_and_reached(name) || is_read(name)
}

/// The sinks that answer: each asks the far side to do something and gives back what it said.
/// Once made, a call can't be taken back, so it is made for what it does: it is kept as an effect
/// whether or not its answer is read, and its answer is never its caller's to give.
pub const CALLS: &[&str] = &["http_request", "http_upload", "http_stream", "flow_call", "flow_start"];

/// Whether leaf `name`, tied to a trigger, is made when the trigger arrives, whatever reads its
/// answer: a call ([`CALLS`]), or a list method ([`PASSES_EXTRA`]) whose function does something
/// and so takes its trigger. A composite's boundary exposes such a leaf's outputs (`default_spec`),
/// and the editor's replay starts from it as the run does.
pub fn made_when_tied(name: &str) -> bool {
    CALLS.contains(&name) || PASSES_EXTRA.contains(&name)
}

/// [`made_when_tied`] for a placed leaf `name` with `params`: a pure step that can fail is tied to
/// its reach whatever it does ([`FAILS_WHEN_REACHED`]), so a `json_parse` is made as a call only
/// with a function (`fn`, its reviver); without one it is a value, computed where it is read.
pub fn tied_as_a_call(name: &str, params: &[crate::Param]) -> bool {
    made_when_tied(name) && (given_nothing(name).is_none() || params.iter().any(|p| p.name() == "fn" && p.value().is_some_and(|f| !f.is_empty())))
}

/// The leaves whose value the host supplies as the run starts (`Resolver::sourced`): the clock, the
/// run's random bytes (as a number, or as they are), a secret, the file, the mail, the feed's
/// event or the queue's message that started the run, a state key. Each computes nothing; the other reads (a collection's, a folder's, a database's, a
/// waiting point) ask as the run goes.
pub const SOURCED: &[&str] = &["clock", "random", "random_bytes", "secret", "file_arrival", "mail_arrival", "feed_event", "queue_message", "store_read"];

/// What a sourced leaf gives of the value the host supplied for it. The host draws 32 random
/// bytes for a run (`Random`, host-capabilities L4 §5.1.11): `random_bytes` gives them as they
/// are, and `random` a number from 0 up to 1 read from their first 53 bits, as many as a double
/// holds. The others give what was supplied.
pub fn sourced_value(unit: &Unit, supplied: Option<&crate::Value>) -> Option<crate::Value> {
    use crate::Value;
    let name = match &unit.body {
        UnitBody::Primitive { name } => name.as_str(),
        _ => "",
    };
    match (name, supplied?) {
        ("random", Value::Bytes(b)) => Some(Value::Number((u64::from_be_bytes(b.get(..8)?.try_into().ok()?) >> 11) as f64 / (1u64 << 53) as f64)),
        ("random_bytes", v @ Value::Bytes(_)) => Some(v.clone()),
        ("random" | "random_bytes", _) => None,
        (_, v) => Some(v.clone()),
    }
}

/// Whether `unit` is a sink or wait leaf with its trigger: the last input, by name (a leaf placed
/// before it had one has none, and is computed as it always was). A module placed with one takes
/// it as its reach (S2 step 5): not reached, it isn't run and gives no failure; reached, it gives
/// its answer or its failure ([`module_failure`]). The module itself never sees it.
pub fn takes_trigger(unit: &Unit) -> bool {
    let takes = match &unit.body {
        UnitBody::Primitive { name } => takes_a_trigger(name),
        UnitBody::Module { .. } => true,
        UnitBody::Composite { .. } => false,
    };
    takes && unit.inputs.last().is_some_and(|p| p.name == TRIGGER)
}

/// Every genesis primitive's canonical interface, in manifest order. A convenience over
/// `GENESIS` + [`interface_of`] (what the editor's palette will be derived from).
pub fn genesis_units() -> Vec<Unit> {
    GENESIS.iter().filter_map(|&n| interface_of(n)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{capabilities_of, compatible, eval, MapResolver, Value};

    #[test]
    fn interface_of_unknown_is_none() {
        // Fail-closed, like capabilities_of: a name the engine doesn't vouch for has no interface.
        assert!(interface_of("while").is_none());
        assert!(interface_of("recurse").is_none());
        assert!(interface_of("").is_none());
    }

    #[test]
    fn genesis_has_178_leaves() {
        // The §13a count — a tripwire if the frozen set is ever changed by accident.
        // 37 + to_text + is_truthy + guard + default + equals (the universal any-typed
        // primitives) + the record kit (record, field, with_field, without_field, keys), added
        // deliberately for M1 (docs/PLATFORM_LAYOUT.md), json_parse + json_stringify, and the
        // keyed record kit (lookup, insert, remove), find, extend, http_request, secret, and the
        // durable-run trio (await, resume_token, approval), the signature kit (sha256, hmac_sha256,
        // hex, base64, secure_equals), split, the collection kit (get, list, put, delete), and
        // as_text (the language's string interpolation) and coalesce (its `??` and `if … else`
        // with a fallback on a wire), both for docs/LANGUAGE.md, range, and the named-folder kit
        // (file_read, file_list, file_write, file_delete, file_handle, file_lines, file_slice,
        // file_copy), and a folder's trigger and a file as a request's body (file_arrival,
        // http_upload), and the create-only pair (file_create, file_create_copy), and the
        // channel pair (channel_send, channel_subscribe), and http_stream, and the database kit
        // (db_query, db_one, db_exec), and the document kit (db_find, db_find_one, db_insert,
        // db_update, db_delete), and flow_call and flow_start; less ingress, which a flow without
        // handlers read its trigger by; and the number leaves (math, max, min, aggregate, atan2,
        // power, remainder, bitwise, number_test, to_number, number_format); and the list leaves
        // (at, indices, entries, any, all, filter, find_index, find_last, find_last_index,
        // sort_by, includes, last_index_of, reverse, to_spliced, with_item, fill, copy_within,
        // sort, flat, is_list, unique), find among them now; and the record leaves (values,
        // from_entries, merge, has, group_by, same_value, type_of); and the date leaves (date_part,
        // date_utc, date_set, date_text, date_parse); and the text leaves (text_at, code_at,
        // from_codes, text_contains, trim, pad, repeat, replace, normalize, uri_encode, uri_decode,
        // is_well_formed); and fail (the language's throw); and the bytes leaves (text_to_bytes,
        // bytes_to_text, bytes_length, bytes_concat, bytes_to_list, list_to_bytes, file_read_bytes);
        // and the decimal leaves (decimal_add, decimal_sub, decimal_mul, decimal_div,
        // decimal_round, decimal_sum, decimal_compare) and CSV's (csv_parse, csv_format); and the
        // calendar leaves (date_add, business_day_add, business_days_between, is_business_day);
        // and XML's (xml_parse, xml_format, xml_find, xml_text, xml_attribute); and compression's
        // (gzip, gunzip, zip, unzip); and JWT's (jwt_verify, jwt_decode); and OpenPGP's
        // (pgp_encrypt, pgp_verify, pgp_key) and the run's random bytes (random_bytes); and
        // mail's (mail_send), and a mailbox's trigger (mail_arrival), and a feed's (feed_event),
        // and a queue's (queue_send, queue_message), and a file as a route's answer (file_serve); and
        // approval, a waiting point people decide; and has_value, whether a value arrived; and drop_null,
        // a value where it is not null, what `??` reads; and strict_equals, `===`, false where one
        // side is missing; and negate, `-x`; and called_on, what a method is called on.
        assert_eq!(GENESIS.len(), 200);
    }

    #[test]
    fn coalesce_is_in_the_catalog_with_two_any_inputs() {
        assert!(GENESIS.contains(&"coalesce"));
        let unit = interface_of("coalesce").unwrap();
        let inputs: Vec<_> = unit.inputs.iter().map(|p| (p.name.as_str(), p.ty.clone())).collect();
        assert_eq!(inputs, [("a", Type::Any), ("b", Type::Any)]);
        assert_eq!(unit.outputs.len(), 1);
        assert_eq!(unit.outputs[0].ty, Type::Any);
        assert!(unit.params.is_empty());
        // Not variadic: a variadic leaf fails closed on an absent input, the opposite of this one.
        assert!(!VARIADIC.contains(&"coalesce"));
    }

    #[test]
    fn as_text_is_in_the_catalog_with_to_texts_shape() {
        assert!(GENESIS.contains(&"as_text"));
        let unit = interface_of("as_text").unwrap();
        assert_eq!(unit.inputs.len(), 1);
        assert_eq!(unit.inputs[0].ty, Type::Any);
        assert_eq!(unit.outputs.len(), 1);
        assert_eq!(unit.outputs[0].ty, Type::Text);
        // Its own name in its body, not to_text's (the shared interface arm must not leak it).
        assert_eq!(unit.body, UnitBody::Primitive { name: "as_text".into() });
    }

    #[test]
    fn to_text_is_in_the_catalog_with_the_right_shape() {
        // The palette is DERIVED from GENESIS + interface_of (never a hand-written editor
        // copy, I1) — this is the one test proving the two actually agree for the new
        // leaf, the same way every other genesis primitive already has one.
        assert!(GENESIS.contains(&"to_text"));
        let unit = interface_of("to_text").unwrap();
        assert_eq!(unit.inputs.len(), 1);
        assert_eq!(unit.inputs[0].ty, Type::Any);
        assert_eq!(unit.outputs.len(), 1);
        assert_eq!(unit.outputs[0].ty, Type::Text);
    }

    #[test]
    fn is_truthy_is_in_the_catalog_with_the_right_shape() {
        assert!(GENESIS.contains(&"is_truthy"));
        let unit = interface_of("is_truthy").unwrap();
        assert_eq!(unit.inputs.len(), 1);
        assert_eq!(unit.inputs[0].ty, Type::Any);
        assert_eq!(unit.outputs.len(), 1);
        assert_eq!(unit.outputs[0].ty, Type::Boolean);
    }

    #[test]
    fn guard_is_in_the_catalog_with_the_right_shape() {
        assert!(GENESIS.contains(&"guard"));
        let unit = interface_of("guard").unwrap();
        assert_eq!(unit.inputs.len(), 2);
        assert_eq!(unit.inputs[0].ty, Type::Boolean);
        assert_eq!(unit.inputs[1].ty, Type::Any);
        assert_eq!(unit.outputs.len(), 1);
        assert_eq!(unit.outputs[0].ty, Type::Any);
    }

    #[test]
    fn default_is_in_the_catalog_with_the_right_shape() {
        assert!(GENESIS.contains(&"default"));
        let unit = interface_of("default").unwrap();
        assert_eq!(unit.inputs.len(), 1);
        assert_eq!(unit.inputs[0].ty, Type::Any);
        assert_eq!(unit.outputs.len(), 1);
        assert_eq!(unit.outputs[0].ty, Type::Any);
        // Its default fallback params resolve to a real value on their own, matching
        // const's own default-value convention (a freshly dropped node stays valid).
        assert_eq!(
            crate::primitives::compute("default", &[], &unit.params),
            Some(crate::Value::Number(0.0)),
        );
    }

    #[test]
    fn equals_is_in_the_catalog_with_the_right_shape() {
        assert!(GENESIS.contains(&"equals"));
        let unit = interface_of("equals").unwrap();
        assert_eq!(unit.inputs.len(), 2);
        assert_eq!(unit.inputs[0].ty, Type::Any);
        assert_eq!(unit.inputs[1].ty, Type::Any);
        assert_eq!(unit.outputs.len(), 1);
        assert_eq!(unit.outputs[0].ty, Type::Boolean);
    }
    /// Regression: the palette dropped `compare` with `op="eq"`, an operator `compare` doesn't
    /// accept (its ops are `< > <= >= = !=`), so a freshly placed compare node never fired.
    #[test]
    fn compare_default_op_is_one_compare_accepts() {
        use crate::primitives::compute;
        let params = interface_of("compare").unwrap().params;
        let n = |x: f64| Value::Number(x);
        assert_eq!(compute("compare", &[&n(5.0), &n(5.0)], &params), Some(Value::Boolean(true)));
        assert_eq!(compute("compare", &[&n(5.0), &n(6.0)], &params), Some(Value::Boolean(false)));
    }

    #[test]
    fn variadic_leaves_actually_tolerate_more_than_two_inputs() {
        // Not just trusting the classification: prove every VARIADIC name's compute genuinely
        // folds 3 inputs correctly, and that a strictly-binary sibling (subtract, two-input like
        // add) correctly refuses to, via the arity mismatch in its own destructure.
        use crate::primitives::compute;
        let n = |x: f64| Value::Number(x);
        let b = |x: bool| Value::Boolean(x);
        let t = |x: &str| Value::Text(x.to_string());

        assert_eq!(compute("add", &[&n(1.0), &n(2.0), &n(3.0)], &[]), Some(n(6.0)));
        assert_eq!(compute("multiply", &[&n(2.0), &n(3.0), &n(4.0)], &[]), Some(n(24.0)));
        assert_eq!(compute("and", &[&b(true), &b(true), &b(false)], &[]), Some(b(false)));
        assert_eq!(compute("or", &[&b(false), &b(false), &b(true)], &[]), Some(b(true)));
        // As JavaScript's `&&` and `||`: the input that decides, of any kind, or the last.
        assert_eq!(compute("and", &[&t("yes"), &n(5.0)], &[]), Some(n(5.0)));
        assert_eq!(compute("and", &[&n(0.0), &t("never")], &[]), Some(n(0.0)));
        assert_eq!(compute("or", &[&t(""), &n(0.0), &t("none")], &[]), Some(t("none")));
        assert_eq!(compute("or", &[&t("ann"), &t("anonymous")], &[]), Some(t("ann")));
        assert_eq!(compute("max", &[&n(1.0), &n(7.0), &n(3.0)], &[]), Some(n(7.0)));
        assert_eq!(compute("min", &[&n(1.0), &n(7.0), &n(-3.0)], &[]), Some(n(-3.0)));
        assert_eq!(
            compute("concat", &[&t("a"), &t("b"), &t("c")], &[]),
            Some(t("abc"))
        );
        assert_eq!(
            compute("list", &[&n(1.0), &n(2.0), &n(3.0)], &[]),
            Some(Value::List(vec![n(1.0), n(2.0), n(3.0)]))
        );
        let r = |k: &str, x: f64| Value::Record([(k.to_string(), n(x))].into());
        assert_eq!(compute("merge", &[&r("a", 1.0), &r("b", 2.0), &r("a", 3.0)], &[]), Some(Value::Record([("a".to_string(), n(3.0)), ("b".to_string(), n(2.0))].into())));

        // subtract is two-input like add but is NOT variadic — not associative, so
        // core gives it no N-ary meaning. Its own strict-binary destructure refuses 3 inputs.
        assert!(!VARIADIC.contains(&"subtract"));
        assert_eq!(compute("subtract", &[&n(1.0), &n(2.0), &n(3.0)], &[]), None);
    }

    #[test]
    fn every_genesis_name_resolves() {
        // Each enumerated name resolves, and the unit's body name matches it (no typo drift between
        // the GENESIS list and the interface_of match).
        for &n in GENESIS {
            let u = interface_of(n).unwrap_or_else(|| panic!("no interface for genesis name {n}"));
            match &u.body {
                UnitBody::Primitive { name } => assert_eq!(name, n),
                _ => panic!("{n} should be a primitive"),
            }
        }
        assert_eq!(genesis_units().len(), GENESIS.len());
    }

    #[test]
    fn the_two_catalogs_agree() {
        // The interface axis and the capability axis cover the same atom set — drift in either
        // (a name in one table but not the other) is caught here. Uses each name's REAL
        // catalog params (not bare &[]) so store_read/store_write's own default key
        // actually has to resolve for this to pass — proving the two catalogs agree
        // end to end, not just superficially by name.
        for &n in GENESIS {
            let iface = interface_of(n).unwrap();
            assert!(capabilities_of(n, &iface.params).is_some(), "{n} missing from capabilities_of");
        }
    }

    #[test]
    fn catalogued_units_evaluate() {
        // Prove the interfaces are wired right by *running* them, not just trusting §13a prose:
        // the default const yields 0, and add/not compute as compute() does.
        let r = MapResolver::new();
        let n = |x: f64| Value::Number(x);

        let konst = interface_of("const").unwrap();
        assert_eq!(eval(&konst, &[], &r).into_vec(), vec![Some(n(0.0))]);

        // `add` gives its sum, and no failure: a calculation can fail (stage 3 step 6).
        let add = interface_of("add").unwrap();
        assert_eq!(eval(&add, &[Some(n(2.0)), Some(n(3.0)), Some(Value::Boolean(true))], &r).into_vec(), vec![Some(n(5.0)), None]);

        let not = interface_of("not").unwrap();
        assert_eq!(eval(&not, &[Some(Value::Boolean(true))], &r).into_vec(), vec![Some(Value::Boolean(false))]);
    }

    #[test]
    fn sum_and_join_are_element_typed() {
        // The monomorphic list leaves declare their element type precisely (P1.3.2 inch 1 follow-on).
        let sum = interface_of("sum").unwrap();
        assert_eq!(sum.inputs[0].ty, Type::List(Box::new(Type::Number)));
        let join = interface_of("join").unwrap();
        assert_eq!(join.inputs[0].ty, Type::List(Box::new(Type::Text)));

        // The tightening bites: a typed List<Text> is refused by sum, but a constructed List<Any>
        // (what the `list` constructor produces) still bridges in — so existing graphs keep working.
        assert!(!compatible(&Type::List(Box::new(Type::Text)), &sum.inputs[0].ty));
        assert!(compatible(&Type::list_any(), &sum.inputs[0].ty));
    }

    #[test]
    fn pair_declares_a_product() {
        // The binary product constructor declares Product([Any, Any]) — its value rides the list
        // value, but its type is a Product, kept distinct from List by the checker.
        let pair = interface_of("pair").unwrap();
        assert_eq!(pair.inputs.len(), 2);
        assert_eq!(pair.outputs[0].ty, Type::Product(vec![Type::Any, Type::Any]));
    }

    #[test]
    fn some_and_none_declare_an_option() {
        // Both arms of Option<T> declare the SAME Sum shape (arity 2, Unit at slot 1) — the type
        // doesn't change depending on which arm you construct, only the runtime value's tag does.
        let some = interface_of("some").unwrap();
        let none = interface_of("none").unwrap();
        let option_ty = Type::Sum(vec![Type::Any, Type::Product(vec![])]);
        assert_eq!(some.inputs.len(), 1);
        assert_eq!(some.outputs[0].ty, option_ty.clone());
        assert_eq!(none.inputs.len(), 0);
        assert_eq!(none.outputs[0].ty, option_ty);
    }

    /// **Guards:** a list method's failure names its item by its place from 1 in plain English
    /// (`the 2nd item`, `the 11th`, `the 21st`), and one handed out of a list inside the method's
    /// function names the inner item of the outer (`the 2nd item of the 3rd item`), however deep;
    /// a message that only nearly ends so has the item named after it; only the message changes.
    /// **Why:** stage 3 step 7: a failure in a list method's function said why, not where.
    /// **If it fails:** the place and the message it gave.
    #[test]
    fn a_failure_at_an_item_names_it() {
        let message = |v: &crate::Value| match v {
            crate::Value::Record(r) => r.get("message").cloned(),
            _ => None,
        };
        let said = |m: &str, place: usize| message(&failed_at_item(failure("TypeError", m), place));
        let text = |s: &str| Some(crate::Value::Text(s.into()));
        for (place, item) in [(0, "1st"), (1, "2nd"), (2, "3rd"), (3, "4th"), (10, "11th"), (11, "12th"), (12, "13th"), (20, "21st"), (21, "22nd"), (22, "23rd"), (100, "101st"), (110, "111th"), (111, "112th")] {
            assert_eq!(said("cannot compare a text with a number", place), text(&format!("cannot compare a text with a number, at the {item} item")), "{place}");
        }
        let inner = failed_at_item(failure("TypeError", "cannot read \"n\" of nothing"), 1);
        let outer = failed_at_item(inner, 2);
        assert_eq!(message(&outer), text("cannot read \"n\" of nothing, at the 2nd item of the 3rd item"));
        assert_eq!(message(&failed_at_item(outer, 0)), text("cannot read \"n\" of nothing, at the 2nd item of the 3rd item of the 1st item"));
        // An author's message that ends as it would, or nearly, is named after it.
        assert_eq!(said("stopped, at the end", 1), text("stopped, at the end, at the 2nd item"));
        assert_eq!(said("stopped, at the 2st item", 1), text("stopped, at the 2st item, at the 2nd item"));
        let named = failed_at_item(failure("Error", "no"), 0);
        let crate::Value::Record(r) = &named else { panic!("{named:?}") };
        assert_eq!(r.get("name"), Some(&crate::Value::Text("Error".into())), "the name is as it was");
        assert_eq!(failed_at_item(crate::Value::Text("x".into()), 3), crate::Value::Text("x".into()), "what isn't a failure is handed out as it is");
    }
}
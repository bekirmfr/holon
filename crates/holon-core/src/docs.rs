//! What each genesis primitive does, in a sentence or two, for the people placing it: the fifth
//! catalog fact, keyed by name like the others (behaviour in [`crate::primitives::compute`],
//! capability in [`crate::capabilities_of`], interface in [`crate::interface_of`], variadic in
//! [`crate::VARIADIC`]). The editor shows it on each node and in the palette, read from here so it
//! can't drift from core: a test holds every genesis name to having one.
//!
//! Every node shares one rule, said once here rather than on each: a node whose wired input
//! didn't arrive produces nothing, and nothing flows on from it (`default` is how a flow fills a
//! gap). "Produces nothing" below means the same.

/// What `name` does, or `None` if it is not a genesis primitive.
pub fn describe(name: &str) -> Option<&'static str> {
    Some(match name {
        // ── language core ──
        "const" => "A fixed value set on the node: a number, true or false, text, or JSON. The type picks which.",
        "add" => "Adds its numbers, as JavaScript's + does; with a text among them, joins them, writing a number or a boolean as text (1 + 2 + \"a\" is \"3a\"). Takes more inputs with +. Reached with a side missing or null, or one it can't add (a list, a boolean beside numbers), it fails (\"cannot add a number and nothing\"), as it does past the largest number.",
        "multiply" => "Multiplies its numbers. Takes more inputs with +. Reached with a side missing, null or not a number, it fails (\"cannot multiply a number and a text\"), where JavaScript would convert.",
        "subtract" => "Subtracts b from a: a − b. Reached with a side missing, null or not a number, it fails (\"cannot subtract nothing from a number\").",
        "divide" => "Divides a by b: a ÷ b. Reached with a side missing, null or not a number, or b zero, it fails (\"cannot divide a number by zero\"), where JavaScript gives Infinity.",
        "compare" => "Compares two numbers, or two texts code unit by code unit as JavaScript does, with the chosen operator (=, !=, <, <=, >, >=): true or false. Reached with a side missing or null, or two values of other kinds (a text and a number), it fails (\"cannot compare a text with a number\"), where JavaScript would convert.",
        "and" => "JavaScript's &&: the first input that counts as false (false, 0, NaN, an empty text, null, or nothing), or the last if none does. Read in order: the one that decides is passed on, and the inputs after it aren't run. Takes more inputs with +.",
        "or" => "JavaScript's ||: the first input that counts as true (anything but false, 0, NaN, an empty text, null, or nothing), or the last if none does. Read in order: the one that decides is passed on, and the inputs after it aren't run. Takes more inputs with +.",
        "not" => "The opposite of a true or false.",
        "select" => "Passes on if_true when cond is true, if_false when it's false.",
        "cons" => "A list with item put first, before the items of list.",
        "head" => "A list's first item; nothing for an empty list.",
        "tail" => "A list without its first item; nothing for an empty list.",
        "is_empty" => "Whether a list has no items.",
        "fold" => "Runs its function over a list, carrying a result along: starting from init, each item and the result so far give the next result.",
        "map" => "Runs its function on each item of a list: the list of results.",

        // ── numbers ──
        "math" => "One of JavaScript's Math functions of a number, chosen by fn: abs, sign, floor, ceil, trunc, round, sqrt, cbrt, exp, expm1, log, log2, log10, log1p, sin, cos, tan, their inverses and hyperbolic forms, fround, f16round, clz32. Produces nothing where JavaScript gives NaN or Infinity.",
        "max" => "The largest of its numbers (0 over -0). Takes more inputs with +.",
        "min" => "The smallest of its numbers (-0 under 0). Takes more inputs with +.",
        "aggregate" => "One number from a list of numbers, chosen by fn: its max, its min, hypot (the square root of the sum of the squares) or sum_precise (the exact sum, rounded once). The max or min of an empty list produces nothing.",
        "atan2" => "The angle from the x axis to the point (x, y), in radians: Math.atan2(y, x).",
        "power" => "a to the power b, as Math.pow(a, b). Reached with a side missing, null or not a number, or where JavaScript gives NaN or Infinity, it fails (\"cannot raise zero to a negative power\").",
        "remainder" => "What is left of a after dividing by b, with a's sign: a % b. Reached with a side missing, null or not a number, or b zero, it fails (\"cannot divide a number by zero\").",
        "negate" => "The number with its sign turned, as JavaScript's -x: -0 for 0. Reached with x missing, null or not a number, it fails (\"cannot negate nothing\"), where JavaScript would convert.",
        "bitwise" => "A 32-bit integer operation on two numbers, chosen by op: and, or, xor, shl, shr, ushr (JavaScript's &, |, ^, <<, >>, >>>) or imul (Math.imul).",
        "number_test" => "Whether a value is a finite number, an integer, a safe integer or NaN, chosen by test. With coerce \"none\" only a number can pass (Number.isFinite); with \"number\" the value is read as a number first (isFinite, isNaN).",
        "to_number" => "A value read as a number, by grammar: number (Number(x)), float (parseFloat) or int (parseInt, in radix when it is wired). Produces nothing when it doesn't read as a finite number.",
        "number_format" => "A number written as text, by style: string (toString, in radix digits when wired), fixed (toFixed), precision (toPrecision) or exponential (toExponential), digits as each takes them. Digits out of range produce nothing.",

        // ── text ──
        "concat" => "Joins texts end to end. Takes more inputs with +.",
        "uppercase" => "The text in upper case.",
        "lowercase" => "The text in lower case.",
        "text_length" => "How long a text is in UTF-16 code units, as JavaScript's s.length counts: a character past U+FFFF, an emoji say, is two.",
        "slice" => "Part of a text or a list, by mode, a text in UTF-16 code units. length: end units or items from start (counting from 0). end: from start up to end, each counting from the end when negative, end the length when unwired (s.slice(start, end)). substring: a text's, from start up to end, each clamped to the text, the two swapped when end comes first. Nothing when a piece would cut an emoji in half.",
        "index_of" => "Where needle first appears at or after from (0 when unwired): in a list, the first item that equals it, from counting from the end when negative; in a text, in UTF-16 code units. −1 when it doesn't.",
        "split" => "Cuts a text at each sep into a list of pieces; join's inverse. An empty sep cuts every UTF-16 code unit (nothing for a text with an emoji); limit, when wired, keeps that many pieces.",
        "text_at" => "The UTF-16 code unit of a text at index, as a text: s.charAt(i). The empty text past either end; nothing for half of an emoji.",
        "code_at" => "The number of a text's character at index: unit, the UTF-16 code unit (s.charCodeAt(i)); point, the code point an emoji begins there (s.codePointAt(i)). Nothing past either end.",
        "from_codes" => "A text made of character numbers: unit, UTF-16 code units (String.fromCharCode); point, code points (String.fromCodePoint). Takes more inputs with +. Nothing when a half of an emoji is left alone, or a number isn't a code point.",
        "text_contains" => "Whether part begins a text at position (start, s.startsWith(t, p)), or ends it there (end, s.endsWith(t, p)). Unwired, position is the start or the end.",
        "trim" => "A text without JavaScript's white space and line ends on one side or both: s.trim(), s.trimStart(), s.trimEnd().",
        "pad" => "A text filled to length UTF-16 code units at its start or end with fill, a space when unwired: s.padStart(n, f), s.padEnd(n, f).",
        "repeat" => "A text count times over: s.repeat(k). Nothing for a negative count.",
        "replace" => "A text with the first match of pattern, or every match, replaced: s.replace(a, b), s.replaceAll(a, b). In the replacement, $& is the match, $` what comes before it, $' what comes after and $$ a $.",
        "normalize" => "A text in a Unicode normalization form, NFC, NFD, NFKC or NFKD: s.normalize(form).",
        "uri_encode" => "A text escaped for a URL: component (encodeURIComponent) escapes all but letters, digits and -_.!~*'(); uri (encodeURI) keeps ;/?:@&=+$,# too.",
        "uri_decode" => "A text with its %XX escapes read back as UTF-8: decodeURIComponent, decodeURI (uri, which leaves ;/?:@&=+$,# escaped). Nothing for an escape that isn't valid.",
        "is_well_formed" => "True for a text, which is always well formed in Holon: s.isWellFormed(). Nothing for anything else.",

        // ── lists ──
        "list" => "A list of its inputs, in order. Takes more inputs with +.",
        "get" => "The item of a list at index (counting from 0); nothing past its end. Its missing setting is \"nothing\" where the text writes xs?.[i], \"fail\" where it writes xs[i]; on a missing or null list, \"fail\" fails (\"cannot read an item of nothing\") and \"nothing\" gives nothing.",
        "append" => "A list with item added at the end.",
        "extend" => "A list with every item of items added at the end.",
        "length" => "How many items a list has.",
        "range" => "The numbers from 0 to n-1, as a list: map over it to do something n times. n is a whole number up to 10000; any other is nothing.",
        "sum" => "The total of a list of numbers.",
        "join" => "Joins a list of texts into one, with sep between each.",
        "at" => "The item of a list, or the UTF-16 code unit of a text, at index, counting from the end when it is negative (xs.at(-1) is the last); nothing out of range or for half of an emoji.",
        "indices" => "A list's positions: 0 to its length − 1 (xs.keys()).",
        "entries" => "A list's [index, item] pairs, or a record's [key, value] pairs in key order.",
        "any" => "Whether its function answers true for any item of a list, stopping at the first (xs.some). Its answer is read as JavaScript reads a condition: false, 0 and \"\" are false, anything else true.",
        "all" => "Whether its function answers true for every item of a list, stopping at the first false (xs.every).",
        "filter" => "The items of a list its function answers true for, in order.",
        "find" => "The first item of a list its function answers true for, stopping there; nothing when none does.",
        "find_index" => "The position of the first item its function answers true for, stopping there; −1 when none does.",
        "find_last" => "The last item of a list its function answers true for, looking from the end; nothing when none does.",
        "find_last_index" => "The position of the last item its function answers true for, looking from the end; −1 when none does.",
        "sort_by" => "The items of a list in the order its function puts them: given two items a and b, it answers a number, below 0 for a first, above 0 for b first, 0 to keep their order. Stable, and the same order every time. An answer that isn't a number produces nothing.",
        "includes" => "Whether an item of a list at or after from equals needle (lists and records by what they hold), or a text holds needle at or after from; from 0 when unwired.",
        "last_index_of" => "The position of the last item of a list that equals needle, or of needle in a text, at or before from (the end when unwired); −1 when there is none.",
        "reverse" => "The items of a list in reverse order.",
        "to_spliced" => "A list with count items from start replaced by the items of items: start counts from the end when negative; count unwired is the rest of the list, items unwired is none.",
        "with_item" => "A list with the item at index replaced by value, index counting from the end when negative; nothing out of range.",
        "fill" => "A list with the positions from start up to end set to value, each counting from the end when negative; start unwired is 0, end the length.",
        "copy_within" => "A list with the items from start up to end copied over those from target, as they were before; each counts from the end when negative, start unwired is 0, end the length.",
        "sort" => "The items of a list in JavaScript's default order: each written as text and compared character by character (so 10 comes before 9). Stable.",
        "flat" => "A list with the items of its lists spread into it, depth levels deep (a whole number, or all).",
        "is_list" => "Whether a value is a list.",
        "unique" => "Each item of a list once, where it first appears (lists and records by what they hold).",
        "pair" => "Two values held together as one.",
        "some" => "An optional value that is there: holds its input.",
        "none" => "An optional value that isn't there.",

        // ── records ──
        "record" => "An empty record, to add fields to with with_field.",
        "field" => "One field of a record, by the name set on the node; nothing when the record hasn't it. Its missing setting is \"nothing\" where the text writes r?.name, \"fail\" where it writes r.name; on a missing or null record, \"fail\" fails (\"cannot read \\\"name\\\" of nothing\") and \"nothing\" gives nothing.",
        "with_field" => "The record with a field set to value, by the name set on the node (added, or replaced).",
        "without_field" => "The record without the named field.",
        "keys" => "The names of a record's fields, in order.",
        "lookup" => "One field of a record, by a key that arrives on a wire (a route's path param, say); nothing when it isn't there. Its missing setting is \"nothing\" where the text writes r?.[key], \"fail\" where it writes r[key]; on a missing or null record, \"fail\" fails (\"cannot read a key of nothing\") and \"nothing\" gives nothing.",
        "insert" => "The record with key set to value, the key arriving on a wire.",
        "remove" => "The record without key, the key arriving on a wire.",
        "values" => "A record's values, in key order: Object.values(r).",
        "from_entries" => "A record made of [key, value] pairs, a later key replacing an earlier: Object.fromEntries(es). Nothing when a pair isn't a list of a text key and a value.",
        "merge" => "Every field of its records, a later record's where two have one: { ...a, ...b }. Shallow: a record inside is replaced, not merged. Takes more records with +.",
        "has" => "Whether a record has the key, with any value, null included: k in r, Object.hasOwn(r, k).",
        "group_by" => "The items of a list in lists by the key its function answers for each, a text: Object.groupBy(xs, f). Each list keeps the items' order; the keys come sorted. A key that isn't a text produces nothing.",
        "same_value" => "Whether two values are the same as JavaScript's Object.is says: -0 isn't 0. Lists and records compare by what they hold.",
        "type_of" => "What JavaScript's typeof says of a value: \"number\", \"boolean\", \"string\" or \"object\" (a list, a record or null).",
        "date_part" => "A date's time value, or one of its parts in UTC, chosen by part: time (new Date(x): a number of milliseconds since 1970, or a text as date_parse reads it), year, month (0 to 11), date, day (0 is Sunday), hours, minutes, seconds, milliseconds (getUTCFullYear() and the rest). Given an offset (+01:00, or minutes east of UTC), the part there: its hours, its date. Nothing for a date out of range.",
        "date_utc" => "The time value of a date and time in UTC: Date.UTC(year, month, date, hours, minutes, seconds, ms), month counting from 0, the parts after the year optional (month 0, date 1, the rest 0); a year 0 to 99 is 1900 plus it. Takes the parts after the year with +.",
        "date_set" => "A date with parts replaced, from part on, the rest its own: new Date(t).setUTCHours(h, m, s, ms) and the other setUTC… methods, as the time value they give. The date is a time value or a text, as for new Date(t). A part past its end carries (hour 25 is 1 the next day).",
        "date_text" => "A date as text, by format: iso (new Date(t).toISOString(): 2000-02-29T12:00:00.000Z), date (2000-02-29) or utc (toUTCString(): Tue, 29 Feb 2000 12:00:00 GMT). Given an offset (+01:00, or minutes east of UTC), iso and date are the time there, iso written with it: 2000-02-29T13:00:00.000+01:00. The date is a time value or a text, as for new Date(t).",
        "date_add" => "A date amount days, months or years later (earlier when negative), by unit, as a time value. A month keeps the day of the month, or is the month's last day when it has fewer: January 31 and a month is February 28. Given an offset, its calendar's months.",
        "business_day_add" => "The date days business days after date (before it when negative), as YYYY-MM-DD; with 0, date itself when it is a business day, else the next. A business day is in neither the weekend (sat_sun by default, fri_sat or none) nor holidays, a list of dates such as 2026-12-25.",
        "business_days_between" => "How many business days come after from up to to, to included; negative when to is before from. Dates are YYYY-MM-DD texts or time values; holidays, a list of dates, and the weekend as for business_day_add.",
        "is_business_day" => "Whether a date (YYYY-MM-DD, or a time value's date in UTC) is in neither the weekend (sat_sun by default, fri_sat or none) nor holidays, a list of dates.",
        "date_parse" => "The time value a date's text gives: Date.parse(t), in JavaScript's date format (2000-02-29, 2000-02-29T12:00:00Z, …). A time without Z or an offset produces nothing: Holon has no local time.",
        "json_parse" => "Reads JSON text into a value (records, lists, numbers, text…); nothing when it isn't valid JSON. With fn, a function of each key and value, applied from the inside out, its answer standing in for the value (JSON.parse(t, reviver)); one it answers nothing for is left out.",
        "json_stringify" => "Writes a value out as JSON text, as JavaScript's JSON.stringify: indent lays it out a member a line, keys (a JSON list) keeps only those keys of every record, in that order, and fn, a function of each key and value applied from the outside in, writes its answer instead (the replacer); one it answers nothing for is left out.",

        // ── signatures and encodings ──
        "sha256" => "The SHA-256 digest of a text (its UTF-8) or of bytes, as hex or base64.",
        "hmac_sha256" => "The HMAC-SHA256 signature of message under key, each a text or bytes, as hex or base64: how webhooks are signed.",
        "hex" => "Encodes text as hex, or decodes hex back to text.",
        "base64" => "Encodes text as base64, or decodes it back; standard or URL-safe alphabet. Its bytes are the text's UTF-8, or with latin1 each character one byte: btoa(s), atob(s).",
        "secure_equals" => "Whether two texts, or two byte strings, are equal, compared in constant time: for checking signatures and tokens without leaking where they differ.",
        "text_to_bytes" => "A text's bytes: its UTF-8, or what its hex, base64 or base64url says (nothing if it isn't that). new TextEncoder().encode(s), Uint8Array.fromHex(s), Uint8Array.fromBase64(s).",
        "bytes_to_text" => "Bytes as a text: read as UTF-8 (nothing if they aren't), or written as hex, padded base64 or unpadded base64url. new TextDecoder().decode(b), b.toHex(), b.toBase64().",
        "bytes_length" => "How many bytes: b.length.",
        "bytes_concat" => "Bytes joined, in order.",
        "bytes_to_list" => "Bytes as a list of numbers from 0 to 255: Array.from(b).",
        "list_to_bytes" => "A list of whole numbers from 0 to 255 as bytes: new Uint8Array(xs). Nothing if an item isn't one, where JavaScript wraps it.",

        // ── decimals ──
        "decimal_add" => "The exact sum of decimals written as text (1234.56), or of numbers as their shortest text: 0.1 and 0.2 give 0.3. Its scale is the largest of theirs: 1.10 and 2 give 3.10. Nothing for a text that isn't a decimal.",
        "decimal_sub" => "a − b, exactly, its scale the larger of theirs.",
        "decimal_mul" => "The exact product of decimals, its scale the sum of theirs: 19.99 times 3 is 59.97.",
        "decimal_div" => "a ÷ b to scale places, rounded by rounding (half_even by default). Nothing when b is zero.",
        "decimal_round" => "A decimal to scale places, padded with zeros (5 to 2 places is 5.00), rounded by rounding: half_even (a bank's, the default), half_up, half_down, up (away from zero), down (toward zero), ceiling or floor.",
        "decimal_sum" => "The exact sum of a list's decimals: a control sum. 0 for an empty list.",
        "decimal_compare" => "−1, 0 or 1 as a is less than, equal to or more than b, by value: 1.10 and 1.1 are equal.",

        // ── CSV ──
        "csv_parse" => "Reads CSV (RFC 4180): with header first_row (the default), a list of records keyed by the first row's names; with none, a list of lists. Every field is a text. Nothing for a malformed file: a quote that never closes, a row with more or fewer fields than the header, a column named twice.",
        "csv_format" => "Writes CSV: given columns, each row a record written in that order (a missing field empty), the names first unless header is none; without, each row a list. A field holding the separator, a quote or a line break is quoted, and each line ends with CRLF.",

        // ── XML ──
        "xml_parse" => "Reads XML 1.0 into its root element, a list as JsonML writes one: the name, then a record of its attributes when it has any, then its children in order, each an element or a text. Names are kept as written, a prefix too; comments, instructions and the white space between elements are dropped. Nothing for text that isn't well-formed, or that has a DOCTYPE: no entity is ever defined or fetched.",
        "xml_format" => "Writes an element, a list as xml_parse gives one, as XML: the declaration first unless declaration is none, on one line or indented two spaces a level (layout). Texts and attributes are escaped, a number or a Boolean written as JavaScript writes it. Nothing for a name that isn't an XML name, a character XML can't hold, or an item that is neither an element, a text, a number nor a Boolean.",
        "xml_find" => "The elements along a path of names separated by /, the first among the element's children, in document order; * is any name. An empty list when none matches.",
        "xml_text" => "An element's text, every text in it at any depth joined, as the DOM's textContent; given a path, the first match's. Nothing when none matches.",
        "xml_attribute" => "An element's attribute, by name; nothing when it has none so named.",

        // ── compression ──
        "gzip" => "Gzips a text (its UTF-8) or bytes: deflated at level 6, with no file name and time 0, so the same data gives the same bytes everywhere.",
        "gunzip" => "The bytes inside a gzip, each member's joined. Nothing for a header, checksum or length that is wrong, bytes after the last member that aren't another, or past 64 MiB inflated.",
        "zip" => "Zips a record of files, name to a text (its UTF-8) or bytes: each deflated, in name order, dated 1980-01-01. Nothing for a name that would land outside the folder it is unzipped into (empty, a directory's, starting with /, holding a .. part or a backslash), a value that isn't a text or bytes, or more than 10,000 files.",
        "unzip" => "A zip's files, a record of name to bytes, its directories left out. Nothing for what isn't a zip, an entry encrypted or compressed other than stored or deflated, a checksum or size that doesn't match, two entries of one name, the 64-bit form, more than 10,000 files or past 64 MiB inflated.",

        // ── JWT ──
        "jwt_verify" => "A JWT's claims, its payload as a record, when its signature verifies with key and they hold at now (seconds, as exp is): exp required and after now, nbf not after it, each widened by leeway; iss equal to issuer and aud holding audience, each when given. The key decides the algorithm, never the token: a shared secret (a text or bytes that isn't a public key, at least the hash's length) allows HS256, HS384 and HS512; an RSA key (2,048 to 4,096 bits) RS256 to PS512; a P-256 key ES256; an Ed25519 key EdDSA. A public key is a PEM (a text or bytes), a DER key (bytes) or a JWK (a record or its JSON), whatever whitespace or byte-order mark comes first, and never a secret; a JWKS gives the key the token's kid names. Nothing for a token that doesn't verify, alg none, or crit.",
        "jwt_decode" => "A JWT's header and payload, {header, payload}, verifying nothing: what it says before it is trusted, to pick the key that checks it. Nothing for what isn't three base64url parts whose header and payload are JSON objects.",

        // ── OpenPGP ──
        "pgp_encrypt" => "An OpenPGP message: data (a text's UTF-8, or bytes) encrypted to each of keys, to its newest encryption key valid at now, as GnuPG reads it: a session key for each, then AES-256 with the modification detection code over the data, dated now. random is the run's random bytes (random_bytes), from which every random byte is drawn, so a rerun writes the same message. A key is a public key, armored or bytes: version 4, RSA (2,048 to 4,096 bits) or Curve25519, valid by its own signatures (not expired, not revoked). armor ascii gives the armored text, as bytes. Nothing for a key without an encryption key valid at now, or fewer than 32 random bytes.",
        "pgp_verify" => "{signer, key, created} when one of signature's signatures (detached, armored or bytes) over data verifies with one of keys: the primary key's fingerprint, the signing key's, and when it signed. The key must be able to sign and be valid when it signed (not expired, not revoked; a subkey bound by its primary and its own back-signature), the signature made no later than now and not expired at it, over SHA-224 to SHA-512. A text signature is over the data with CR LF line endings. Nothing otherwise, SHA-1 signatures included.",
        "pgp_key" => "What one public key says, as its own signatures bear out: {fingerprint, user_ids, created, expires, revoked}, its fingerprint as GnuPG writes it (40 hex digits, upper case), expires absent when it never does. What a person compares before trusting a key. Nothing for several keys at once, a secret key, or a key no self-signature holds for.",

        // ── any value ──
        "to_text" => "Any value written out as text, as a literal: a text comes out in quotes.",
        "as_text" => "Any value as it reads in a message: a text is itself, a number or true/false as written, a record or list as JSON. For putting a value into a text.",
        "is_truthy" => "Whether a value counts as true, as JavaScript's Boolean(x) says: false for false, 0, NaN, empty text and none; true for anything else, an empty list or record included. How if (x) and !x read a value that isn't true or false.",
        "guard" => "Passes value on only when cond is true; otherwise nothing, so what follows doesn't run.",
        "default" => "Passes its input on, or the value set on the node when the input didn't arrive: how a flow fills a gap.",
        "has_value" => "Whether value arrived: true when it did (false, 0 and NaN too), false when it didn't. How a flow asks whether a step gave anything, as a try, a wait and an after do.",
        "drop_null" => "Passes value on, or nothing when it is null. So a fallback after it fills the gap: how ?? treats a null as missing, as JavaScript does.",
        "called_on" => "Passes value on: what a method is called on, the method's name set on the node. Its missing setting is \"nothing\" where the text writes x?.m(), \"fail\" where it writes x.m(); on a missing or null value, \"fail\" fails (\"cannot read \\\"m\\\" of nothing\"), as JavaScript does, and \"nothing\" gives nothing.",
        "coalesce" => "Passes a on, or b when a didn't arrive: a fallback that is itself computed, where default's is a fixed value.",
        "fail" => "JavaScript's throw new Error(message): where it is reached, no value, and its failure {name: \"Error\", message}, the message also in the run's log. A catch (e) reads the failure; caught by nothing, it ends the handler, and a route answers 500 with the message.",
        "equals" => "Whether two values are the same.",
        "strict_equals" => "Whether a and b are the same, as === asks. False where only one of them arrived; nothing where neither did, so two missing values never count as equal. Written a === b with two values (neither a literal), it takes its reach and fails there instead (\"cannot compare nothing with nothing\").",

        // ── outside the run ──
        "http_request" => "Calls the host set on the node (HTTPS, or plain HTTP with scheme set to http, which the deployment then needs granted) with the method, path, headers and body, and answers {status, headers, body}, whatever the status. One that gets no answer (it can't connect, takes too long, or the server won't send it) fails, as fetch rejects: its failure, on failed, is {name: TypeError, message: fetch failed (kind)}. Performed by the server between rounds, within the deployment's limits; the host is a permission it asks for. Holds back when a wired input didn't arrive.",
        "flow_call" => "Runs the action set on the node of the deployed flow set on the node, with the input (a value; {} when none is wired), and answers {answer, run} when it ran, or {error, message} when it didn't (not_found, not_running, no_action, waiting, failed, too_deep, refused). Performed by the server between rounds, in-process, as an ordinary action run of the other flow, logged there as run by this flow; the pair is a permission it asks for. Holds back when a wired input didn't arrive.",
        "flow_start" => "Starts the action set on the node of the deployed flow set on the node (this flow's own, or another's), with the input (a value; {} when none is wired), and doesn't wait for it to end: the server runs it in-process until it finishes or first waits, and answers then, {answer, run} when it finished, {run, waiting} when it waits (waiting names each point it waits at, with the token that resumes it), or {error, message} when it didn't run. Never waits itself, so a route hands out the link of a run that waits. The pair is a permission it asks for. Holds back when a wired input didn't arrive.",
        "http_stream" => "Calls the host set on the node like http_request, and the server forwards the answer's body to the route's caller as it arrives (a 2xx answer; the reply is 200 with the answer's content type): a model's tokens, say, as they come. With pipe set to a channel's name, the pieces go to that channel's subscribers instead, as they arrive (a shared live transcript). The flow still gets the whole answer, as http_request's.",
        "http_upload" => "Calls the host set on the node like http_request, with the file a handle names as the body: the server streams its bytes from the folder (one the deployment reads), never through the flow, and fails the call if the file changed since the run read it.",
        "mail_arrival" => "The message that came to the mailbox of the mail resource an admin bound to the name set on the node (mail), which started the run: {from, name, to, cc, subject, date, message_id, text, html, attachments, authenticated, verdict}. authenticated is the mailbox's own server's word that the domain in From sent it (DMARC passed); From alone proves nothing. attachments is a record of each file's name to its text (a text, JSON, XML or CSV type) or bytes. A server's on.mail handler runs once for each message, which is moved to the binding's done folder once the run is over.",
        "queue_message" => "The message that came to the queue an admin bound to the name set on the node (queue), which started the run: {data, id, attributes, sent, count, group}. data is its body, a value when it is JSON, else its text; id is the queue's id for it; attributes its message attributes of type String or Number, as text; sent when it was sent, in seconds since 1970; count how many times the queue has handed it out; group a FIFO queue's message group. A server's on.queue handler runs once for each message, one at a time, in the order they came; the host deletes it once its run is over, and a message run on already isn't run again.",
        "feed_event" => "The event the feed an admin bound to the name set on the node (feed) sent, which started the run: {data, id, event}. data is a value when the event's data is JSON, else its text; id is the event's id when the feed gives one; event is its name, message unless the feed names it. A server's on.feed handler runs once for each event, one at a time, in the order they came; the host keeps where the feed is, so a reconnect resumes after the last event run on, and an event run on already isn't run again.",
        "file_arrival" => "The file in a folder that started the run: its handle {folder, name, size, hash, modified, event}, event new or changed; for a file deleted (on: deleted), as last seen, without a hash. A flow with one runs once for each file that arrives there and settles (or, on: deleted, is removed), its name matching the glob matching if set, not on requests.",
        "clock" => "The time the run started, in seconds since 1970. The same everywhere in one run, and recorded, so a replay sees it too.",
        "random" => "A random number from 0 up to 1, the same everywhere in one run, and recorded: read from the run's random bytes.",
        "random_bytes" => "The run's 32 random bytes, the same everywhere in one run, and recorded: what pgp_encrypt draws a message's randomness from.",
        "secret" => "A secret's value, by the name set on the node, from the deployment's secrets (set in the flow's Settings). Never logged: it shows as ‹secret:name›. Reading it is a permission.",
        "await" => "Waits for an event: the run parks here and continues, perhaps days later, when the event arrives (through its resume_token), or answers {expired: true} after expires seconds. Asked only once its trigger arrives: where the run doesn't reach it, it doesn't wait.",
        "approval" => "Waits for people to decide: the run parks here until those its steps name, signed in to Holon, approve it (person: one person; person*2: two different people; whoever started the run takes no step but one marked ^, starter: true, and an agent that started it none), or one declines it, and answers {approved, by} (by: who approved), with declined_by and reason when declined, or expired: true after expires seconds. Those who decide it see shows, what the run puts there (an amount, a payee), or the run's input when it isn't wired. Only the server delivers it: it has no token, and no route resumes it. Asked only once its trigger arrives: where the run doesn't reach it, it doesn't wait. Waiting for it is a permission.",
        "resume_token" => "The token that delivers an event to the waiting point (await) named on the node: put it in a link or a callback. Never logged.",
        "store_read" => "The deployment's state under the key set on the node, as the run started. Reading it is a permission.",
        "store_write" => "Sets the deployment's state under the key set on the node to value, when the run finishes. Writing it is a permission.",
        "collection_get" => "The item of a collection under key, as the run found the collection; nothing when there is none. Reading it is a permission.",
        "collection_list" => "A record of a collection's items, by key, in key order, up to limit: those whose key starts with prefix, after the key after (both optional, for paging).",
        "collection_put" => "Puts value into a collection under key when the run finishes (added, or replaced). Writing it is a permission.",
        "collection_delete" => "Deletes a collection's item under key when the run finishes.",
        "file_read" => "The text of the file name in a folder, as the run found it; nothing when there is none. The folder is a name an admin binds to a real folder. Reading it is a permission.",
        "file_read_bytes" => "The bytes of the file name in a folder, any file, as the run found it; nothing when there is none. folder.bytes(name). Reading it is a permission.",
        "file_list" => "A record of a folder's files (name, size, hash, modified) in name order, up to limit: those whose name starts with prefix, after the name after (both optional, for paging).",
        "file_write" => "Writes a text, or bytes as they are, to the file name in a folder when the run finishes (created, or replaced whole). Writing it is a permission.",
        "file_delete" => "Deletes the file name in a folder when the run finishes.",
        "file_handle" => "A handle to the file name in a folder, of any size, without its bytes: {folder, name, size, hash, modified}; nothing when there is none. Copy it to another folder, or pass it on.",
        "file_lines" => "Up to limit lines of the file name in a folder, from line from (0 is the first; -100 is the 100th from the end), without their line endings. Only those lines are read into the flow; the log proves them part of the file.",
        "file_slice" => "length bytes of the file name in a folder from byte offset (from the end when negative), as text. Only those bytes are read into the flow; the log proves them part of the file.",
        "file_copy" => "Copies the file a handle names into this folder as name when the run finishes, host to host: its bytes never pass through the flow. Fails if the file changed since the run read it.",
        "file_create" => "Writes a text, or bytes as they are, to the file name in a folder when the run finishes, only if no file has that name then: it never replaces one (the run answers 500 if one is there).",
        "file_create_copy" => "Copies the file a handle names into this folder as name when the run finishes, only if no file has that name then: it never replaces one.",
        "db_query" => "The rows sql selects from a database, as records by column name, as the run found them; params are its $1, $2, …. The database is a name an admin binds. Reading each table it names is a permission.",
        "db_one" => "The first row sql selects from a database, as a record by column name; nothing when there is none. params are its $1, $2, ….",
        "db_find" => "The documents filter selects from a collection of a document database (MongoDB), as records, as the run found them; params are its $1, $2, …. sort orders them and limit caps how many. Reading the collection is a permission.",
        "db_find_one" => "The first document filter selects from a collection, as a record; nothing when there is none. params are its $1, $2, ….",
        "db_insert" => "Adds document to a collection when the run finishes, in one transaction with the run's other writes there; params are its $1, $2, ….",
        "db_update" => "Applies update (its $set, $inc, … operators) to the documents filter selects, when the run finishes; params are their $1, $2, …. With expect, it must match exactly that many documents, or nothing the run did there lands.",
        "db_delete" => "Deletes the documents filter selects when the run finishes; params are its $1, $2, …. With expect, it must delete exactly that many, or nothing the run did there lands.",
        "db_exec" => "Runs sql (an insert, update or delete) on a database when the run finishes, in one transaction with the run's other writes there; params are its $1, $2, …. With expect, it must change exactly that many rows, or nothing the run did there lands.",
        "channel_send" => "Sends pack on the channel set on the node once the run is over and its writes have landed: every caller subscribed to the channel gets it as a server-sent event. Sending on it is a permission.",
        "log" => "Writes message as a line of the deployment's log, at the level set on the node (log, info, debug, warn or error, as the console's methods), once the run is over. The line is kept by the host beside the run, and is no effect the run performed: `holon verify` checks the run without it, and a replay writes none. What the run computed to write it, a template's text say, is in its record as any value is. Text is written as it is, any other value as JSON; a line computed from a secret is withheld, as the record withholds an effect's payload computed from one.",
        "queue_send" => "Sends message to the queue an admin bound to the name set on the node (queue), once the run is over and its writes have landed: {data, group}. data is the body, sent as JSON (text as it is); group, text, is a FIFO queue's message group, whose messages come out in the order sent. Sending to it is a permission.",
        "mail_send" => "Sends message through the mail resource an admin bound to the name set on the node (mail), once the run is over and its writes have landed: {to, cc, subject, text, html, attachments}, to and cc an address or a list, attachments a record of a file name to its text or bytes. From is the binding's, never the flow's. to set on the node is the recipients the text names, or * when one is computed: a recipient it doesn't name gives nothing, and the host sends only to those the binding allows. At most 50 recipients and 10 MiB. Sending through it, to each recipient, is a permission.",
        "file_serve" => "A route's answer that is the file a handle of the folder set on the node names: the host sends its bytes as they are, with the type its name says, if the file is still the handle's. Answering with a folder's files is a permission.",
        "channel_subscribe" => "A subscription to the channel set on the node, for a route to answer with: the caller gets each pack sent on it from then on (from \"kept\": the packs the channel keeps first), as server-sent events. Letting callers subscribe is a permission.",
        "egress" => "Sends its payload out of the flow as a message, when the run finishes.",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_genesis_primitive_says_what_it_does() {
        for name in crate::GENESIS {
            let text = describe(name).unwrap_or_else(|| panic!("{name} has no description"));
            assert!(text.len() > 10 && text.ends_with('.'), "{name}: {text:?}");
        }
        assert_eq!(describe("no_such_leaf"), None);
    }
}

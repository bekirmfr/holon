//! What a SQL statement a flow sends to a database reads and writes (docs/L4s/databases-L4.md §4).
//!
//! A database leaf's statement is a frozen param, written as text in the flow, so the tables it
//! touches are known before it runs and its manifest names them: `DbRead("shop/orders")`,
//! `DbWrite("shop/refunds")`. This module finds them, with no dependency (core takes on no parser):
//! a tokenizer and a scan of a deliberately small part of SQL, which **refuses** what it doesn't
//! understand rather than guess. Over-reporting a table only asks for more; missing one would let a
//! flow touch what it wasn't granted, so every doubt is a refusal, with its reason.
//!
//! - **What it takes.** A read is one `select` (or `with … select`); a write is one `insert`,
//!   `update` or `delete` (`replace into` too). Values are parameters, `$1`, `$2`, …, never put
//!   into the text.
//! - **Tables** are what follows `from`, `join`, `update`, `into`, `delete from` and a delete's
//!   `using`, outside a function's parentheses; a name a `with` defines isn't one where it is
//!   visible. `schema.table` keeps its dot. An unquoted name is folded to lower case.
//! - **Refused,** each saying why: several statements; DDL, transactions and other commands;
//!   locking clauses (`for update`, `lock`); `select … into`; a write's `returning`; a `with`
//!   inside a subquery; a table-valued function; a call to a function not known to have no side
//!   effects and to answer the same each time; other placeholders (`?`, `:name`); comments some
//!   engines read as code (`#`, `--x`, `/*!`); a string with a backslash (engines differ on what
//!   it escapes).
//! - **Holon's own tables,** any whose name starts with `holon_` (`holon_commits`, where a commit
//!   marks a run done; MySQL's `holon_claims`): refused, as a document database's collections of
//!   that name are ([`holons_own`]).
//! - **The clock and the session.** A statement answers from the rows it reads and the values it
//!   is sent, nothing else, so that a run's reads, asked again as it commits, answer the same
//!   unless a row changed. So it never asks the database what time it is: refused are the words
//!   that give the time (`current_timestamp`, `localtime`, …), every function that gives it for
//!   some argument or for none ([`CLOCK_CALLS`]: SQLite's `date`, `time`, `datetime`,
//!   `julianday`, `strftime`, which read `'now'` from an argument a parameter or a row can hold;
//!   Postgres's and MySQL's `now()`, …), a cast to a time of what the scan can't see
//!   (`note::date`, which a row holding `'today'` makes the date it runs: [`TIME_TYPES`];
//!   `$1::date` and `'2026-01-01'::date` are taken), and a time zone that isn't a string written
//!   in it (`at time zone $1`, `date_trunc`'s third). The time is passed in as a parameter
//!   (`now`). A string that Postgres could read as the time it runs ([`clock_word`]: `'now'`,
//!   `'today 10:00'`, not `'Call me now'`) is refused here only where the statement says it is a
//!   time (`'today'::date`, `date 'today'`) or a zone (`at time zone 'localtime'`), or where no
//!   parameter can stand for it (a typed literal, `jsonb '…'`): [`clock_values`]. Elsewhere the
//!   type of what is beside it decides, which only the database knows (`status = 'now'` is text,
//!   `placed > 'now'` the clock): the host sends it to Postgres as a parameter, and refuses it, as
//!   a parameter the flow sent, where Postgres reads a time ([`clock_strings`], holon's
//!   engines.rs). MySQL reads no string as the clock, and SQLite only in its date functions. What a
//!   session decides (its time zone, how a date is written as text, the names of months; on MySQL,
//!   the time itself, set to the run's) the host sets on every connection (engines.rs), so the
//!   functions that read it ([`FUNCTIONS`]: `to_char`, `format`) answer the same everywhere.
//! - **Refused because engines read it differently,** one scan serving three of them: a function
//!   called by a quoted name or as a schema's (`"f"(…)`, `public.f(…)`: whatever its owner made
//!   it); `table x` (a whole select in Postgres and MySQL); an update or a delete of several
//!   tables, and `update ignore` (MySQL's: which table is written isn't the first named); a number
//!   run into a word (`1from t`); Postgres's `U&"…"`, a name by its code points.
//! - **Brackets are code,** as Postgres reads them (`array[…]`, `tags[1]`), so a subquery inside
//!   them is scanned like any other; a name is quoted `"…"` (or `` `…` ``), not SQLite's `[…]`.
//!   SQLite reads `[…]` as a name all the same, so a quote or a comment inside brackets, which the
//!   two would read on from differently, is refused.
//!
//! What a statement touches is held against SQLite's own account of it, over generated
//! statements, and against Postgres's and MySQL's readings written down (tests/sql_oracle.rs).

use std::collections::{BTreeMap, BTreeSet};

/// What a statement touches, by table, and how many parameters it takes (the highest `$n`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Tables {
    pub reads: BTreeSet<String>,
    pub writes: BTreeSet<String>,
    pub params: usize,
}

/// The tables `sql` reads and writes: a read (`select`) unless `write` (`insert`, `update`,
/// `delete`). Refused, with the reason, when it is anything else or uses what this can't follow.
pub fn tables(sql: &str, write: bool) -> Result<Tables, String> {
    let mut tokens = tokenize(sql)?;
    clock_values(&tokens)?;
    if tokens.last().is_some_and(|t| t.is(";")) {
        tokens.pop();
    }
    if tokens.iter().any(|t| t.is(";")) {
        return Err("it holds more than one statement: a call sends one".into());
    }
    let Some(first) = tokens.first() else { return Err("it is empty".into()) };
    let first = first.word().unwrap_or("");
    let mut scan = Scan { tokens: &tokens, found: Tables::default(), write };
    if write {
        if !matches!(first, "insert" | "update" | "delete" | "replace") {
            return Err(format!("a write is an insert, an update or a delete, not {}", said(&tokens[0])));
        }
        scan.write_head()?;
    } else {
        if !matches!(first, "select" | "with") {
            return Err(format!("a read is a select, not {}", said(&tokens[0])));
        }
        let visible = scan.ctes()?;
        scan.body(visible.0, tokens.len(), &visible.1)?;
    }
    scan.found.params = tokens.iter().filter_map(|t| if let Tok::Param(n) = t.tok { Some(n) } else { None }).max().unwrap_or(0);
    if let Some(own) = scan.found.reads.iter().chain(&scan.found.writes).find(|t| holons_own(t)) {
        return Err(format!("it names {own}, a table Holon keeps for itself in the database (holon_commits, holon_claims): a flow never reads or writes a table whose name starts with holon_"));
    }
    Ok(scan.found)
}

/// Whether `name` (a table, `schema.table`, or a document collection) is one Holon keeps for itself
/// in a database it writes: its name starts with `holon_` (`holon_commits`, where a commit marks a
/// run done; `holon_claims`, where several servers hold claims). No flow reads or writes one: one
/// rule for every engine, the host's listing of a database's tables leaves them out by it too.
pub fn holons_own(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or(name);
    last.get(..6).is_some_and(|p| p.eq_ignore_ascii_case("holon_"))
}

/// `sql` with each `$n` written `?`, and the parameter each `?` takes, in order: what an engine
/// with only `?` (MySQL) is sent. `$1` used twice is two `?`. Strings, quoted names and comments
/// are kept as they are; a statement [`tables`] refuses is refused.
pub fn positional(sql: &str) -> Result<(String, Vec<usize>), String> {
    tokenize(sql)?;
    let s = sql.as_bytes();
    let (mut out, mut order, mut i, mut kept) = (String::with_capacity(sql.len()), Vec::new(), 0, 0);
    while i < s.len() {
        let skip_to = |from: usize, end: &[u8]| s[from..].windows(end.len()).position(|w| w == end).map_or(s.len(), |n| from + n + end.len());
        match s[i] {
            b'\'' => {
                // A string: '' inside it is a quote (tokenize refused anything else).
                let mut j = i + 1;
                while j < s.len() {
                    if s[j] == b'\'' && s.get(j + 1) == Some(&b'\'') {
                        j += 2;
                    } else if s[j] == b'\'' {
                        break;
                    } else {
                        j += 1;
                    }
                }
                i = j + 1;
            }
            b'"' | b'`' => i = skip_to(i + 1, &s[i..=i]),
            b'-' if s.get(i + 1) == Some(&b'-') => i = skip_to(i, b"\n"),
            b'/' if s.get(i + 1) == Some(&b'*') => i = skip_to(i + 2, b"*/"),
            b'$' => {
                let len = s[i + 1..].iter().take_while(|b| b.is_ascii_digit()).count();
                out.push_str(&sql[kept..i]);
                out.push('?');
                order.push(sql[i + 1..i + 1 + len].parse().map_err(|_| "a parameter's number is too big")?);
                i += 1 + len;
                kept = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&sql[kept.min(sql.len())..]);
    Ok((out, order))
}

/// The one table a statement touches, and the columns it pins to one value each, as `column = $n`
/// (or `$n = column`) joined by `and` at the top of its `where`; for an insert, the columns its
/// one row of values gives as `$n`. Column → the parameter's number. None when it touches more
/// than one table, is a union, or has an `or` there: a host claims the row a pinned primary key
/// names, and the whole table otherwise (docs/L4s/databases-L4.md §7.2).
pub fn pins(sql: &str, write: bool) -> Option<(String, BTreeMap<String, usize>)> {
    let found = tables(sql, write).ok()?;
    let mut touched = found.reads.iter().chain(&found.writes).collect::<BTreeSet<_>>().into_iter();
    let (Some(table), None) = (touched.next(), touched.next()) else { return None };
    let tokens = tokenize(sql).ok()?;
    let column = |t: &[Token]| -> Option<String> {
        let name = |t: &Token| match &t.tok {
            Tok::Word(_) => Some(t.lower.clone()),
            Tok::Quoted(q) => Some(q.to_lowercase()),
            _ => None,
        };
        match t {
            [c] => name(c),
            [_, dot, c] if dot.is(".") => name(c),
            _ => None,
        }
    };
    // Each token's depth in parentheses.
    let mut depth = 0usize;
    let depths: Vec<usize> = tokens
        .iter()
        .map(|t| {
            if t.is(")") {
                depth = depth.saturating_sub(1);
            }
            let d = depth;
            if t.is("(") {
                depth += 1;
            }
            d
        })
        .collect();
    let top = |w: &str| tokens.iter().zip(&depths).position(|(t, d)| *d == 0 && t.is_word(w));
    let mut pinned = BTreeMap::new();
    if tokens.first().is_some_and(|t| t.is_word("insert") || t.is_word("replace")) {
        // insert into t (a, b) values ($1, $2): one row, each column from one parameter.
        let values = top("values")?;
        let open = tokens.iter().position(|t| t.is("(")).filter(|&o| o < values);
        let Some(open) = open else { return Some((table.clone(), pinned)) };
        let names: Vec<Option<String>> = tokens[open + 1..].split(|t| t.is(")")).next()?.split(|t| t.is(",")).map(column).collect();
        let close = (values + 2..tokens.len()).find(|&j| tokens[j].is(")") && depths[j] == 0)?;
        if tokens.get(close + 1).is_some_and(|t| t.is(",")) {
            return None;
        }
        let given: Vec<&[Token]> = tokens[values + 2..close].split(|t| t.is(",")).collect();
        if !tokens.get(values + 1)?.is("(") || given.len() != names.len() {
            return None;
        }
        for (name, value) in names.into_iter().zip(given) {
            if let (Some(name), [Token { tok: Tok::Param(n), .. }]) = (name, value) {
                pinned.insert(name, *n);
            }
        }
        return Some((table.clone(), pinned));
    }
    if ["union", "except", "intersect"].iter().any(|w| top(w).is_some()) {
        return None;
    }
    let Some(start) = top("where") else { return Some((table.clone(), pinned)) };
    const ENDS: &[&str] = &["group", "order", "limit", "offset", "having", "window", "returning", "for", "fetch"];
    let end = (start + 1..tokens.len()).find(|&j| depths[j] == 0 && tokens[j].word().is_some_and(|w| ENDS.contains(&w))).unwrap_or(tokens.len());
    // Its conjuncts, split at each top-level `and` that isn't a `between`'s.
    let mut conjuncts: Vec<&[Token]> = Vec::new();
    let (mut from, mut between) = (start + 1, false);
    for j in start + 1..end {
        if depths[j] > 0 {
            continue;
        }
        match tokens[j].word() {
            Some("or") => return None,
            Some("between") => between = true,
            Some("and") if between => between = false,
            Some("and") => {
                conjuncts.push(&tokens[from..j]);
                from = j + 1;
            }
            _ => {}
        }
    }
    conjuncts.push(&tokens[from..end]);
    for c in conjuncts {
        let Some(eq) = c.iter().position(|t| t.is("=")) else { continue };
        let (left, right) = (&c[..eq], &c[eq + 1..]);
        let pin = match (left, right) {
            (l, [Token { tok: Tok::Param(n), .. }]) => column(l).map(|c| (c, *n)),
            ([Token { tok: Tok::Param(n), .. }], r) => column(r).map(|c| (c, *n)),
            _ => None,
        };
        if let Some((c, n)) = pin {
            pinned.insert(c, n);
        }
    }
    Some((table.clone(), pinned))
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    /// A word: a keyword or a name, as written.
    Word(String),
    /// A quoted name (`"x"`, `` `x` ``, `[x]`), exactly.
    Quoted(String),
    /// A string, its text as it reads (`''` a quote).
    Str(String),
    Num,
    /// `$n`.
    Param(usize),
    Punct(&'static str),
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    /// The word in lower case, for a word.
    lower: String,
    /// Where it is in the statement, in bytes.
    span: (usize, usize),
}

impl Token {
    fn is(&self, p: &str) -> bool {
        matches!(&self.tok, Tok::Punct(q) if *q == p)
    }
    fn word(&self) -> Option<&str> {
        matches!(self.tok, Tok::Word(_)).then_some(self.lower.as_str())
    }
    fn is_word(&self, w: &str) -> bool {
        self.word() == Some(w)
    }
}

/// A token as an error shows it.
fn said(t: &Token) -> String {
    match &t.tok {
        Tok::Word(w) => format!("\"{w}\""),
        Tok::Quoted(q) => format!("\"{q}\""),
        Tok::Str(_) => "a string".into(),
        Tok::Num => "a number".into(),
        Tok::Param(n) => format!("${n}"),
        Tok::Punct(p) => format!("\"{p}\""),
    }
}

const PUNCT: &[&str] = &["::", "<=", ">=", "<>", "!=", "||", "->>", "->", "(", ")", "[", "]", ",", ".", ";", "*", "=", "<", ">", "+", "-", "/", "%", "&", "|", "~", "^", "!"];

fn tokenize(sql: &str) -> Result<Vec<Token>, String> {
    let s = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let word = |w: &str| Token { tok: Tok::Word(w.to_string()), lower: w.to_ascii_lowercase(), span: (0, 0) };
    while i < s.len() {
        // A token pushed below is given its place at the end of the loop.
        let begun = (i, out.len());
        let c = s[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if s[i..].starts_with(b"--") {
            // A comment to the end of the line, as every engine reads it only when a space follows.
            if !s.get(i + 2).is_none_or(|c| c.is_ascii_whitespace()) {
                return Err("a -- comment is followed by a space (MySQL reads --x as code)".into());
            }
            while i < s.len() && s[i] != b'\n' {
                i += 1;
            }
        } else if s[i..].starts_with(b"/*") {
            if s.get(i + 2) == Some(&b'!') {
                return Err("a /*! comment is code to MySQL: write it as SQL".into());
            }
            let Some(end) = sql[i + 2..].find("*/") else { return Err("a /* comment isn't closed".into()) };
            if sql[i + 2..i + 2 + end].contains("/*") {
                return Err("a comment inside a comment: engines read that differently".into());
            }
            i += 2 + end + 2;
        } else if c == b'#' {
            return Err("# starts a comment in MySQL and is code elsewhere: write -- instead".into());
        } else if c == b'\'' {
            i += 1;
            let start = i;
            loop {
                match s.get(i) {
                    None => return Err("a string isn't closed".into()),
                    Some(b'\\') => return Err("a string has a backslash, which engines read differently: pass it as a parameter ($1)".into()),
                    Some(b'\'') if s.get(i + 1) == Some(&b'\'') => i += 2,
                    Some(b'\'') => {
                        i += 1;
                        break;
                    }
                    Some(_) => i += 1,
                }
            }
            // `'no' 'w'`: Postgres (across a line) and MySQL read one string, `'now'`; SQLite
            // refuses it.
            if out.last().is_some_and(|t: &Token| matches!(t.tok, Tok::Str(_))) {
                return Err("two strings side by side, which Postgres and MySQL read as one and SQLite refuses: write them as one string".into());
            }
            out.push(Token { tok: Tok::Str(sql[start..i - 1].replace("''", "'")), lower: String::new(), span: (0, 0) });
        } else if c == b'"' || c == b'`' {
            // A quoted name. Not `[`: Postgres reads brackets as code (an array, a subscript),
            // so what is inside them is scanned as code.
            let close = c;
            let start = i + 1;
            let Some(len) = s[start..].iter().position(|&b| b == close) else { return Err("a quoted name isn't closed".into()) };
            let name = &sql[start..start + len];
            out.push(Token { tok: Tok::Quoted(name.to_string()), lower: name.to_string(), span: (0, 0) });
            i = start + len + 1;
        } else if c == b'$' {
            let start = i + 1;
            let len = s[start..].iter().take_while(|b| b.is_ascii_digit()).count();
            if len == 0 {
                return Err("a $ is a parameter, $1, $2, …: a $ string or a $name isn't supported".into());
            }
            let n: usize = sql[start..start + len].parse().map_err(|_| "a parameter's number is too big")?;
            if n == 0 || n > 999 {
                return Err(format!("${n}: parameters count from $1, up to $999"));
            }
            out.push(Token { tok: Tok::Param(n), lower: String::new(), span: (0, 0) });
            i = start + len;
        } else if c == b'?' {
            return Err("write parameters as $1, $2, …, not ?".into());
        } else if c == b':' && s.get(i + 1) != Some(&b':') {
            return Err("write parameters as $1, $2, …, not :name".into());
        } else if c.is_ascii_digit() || (c == b'.' && s.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let digits = |mut at: usize, hex: bool| {
                while s.get(at).is_some_and(|b| if hex { b.is_ascii_hexdigit() } else { b.is_ascii_digit() }) {
                    at += 1;
                }
                at
            };
            if c == b'0' && matches!(s.get(i + 1), Some(b'x' | b'X')) && s.get(i + 2).is_some_and(u8::is_ascii_hexdigit) {
                i = digits(i + 2, true);
            } else {
                i = digits(i, false);
                if s.get(i) == Some(&b'.') {
                    i = digits(i + 1, false);
                }
                if matches!(s.get(i), Some(b'e' | b'E')) {
                    let sign = usize::from(matches!(s.get(i + 1), Some(b'+' | b'-')));
                    if s.get(i + 1 + sign).is_some_and(u8::is_ascii_digit) {
                        i = digits(i + 1 + sign, false);
                    }
                }
            }
            // `1from t`: one engine reads a number and a `from`, another one name, a third nothing.
            if s.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
                return Err("a number runs into the word after it, which engines read differently: put a space between them".into());
            }
            out.push(Token { tok: Tok::Num, lower: String::new(), span: (0, 0) });
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < s.len() && (s[i].is_ascii_alphanumeric() || s[i] == b'_' || s[i] == b'$') {
                i += 1;
            }
            // Postgres's `U&"\0063ards"` is the name `cards`, written by its code points.
            if sql[start..i].eq_ignore_ascii_case("u") && s.get(i) == Some(&b'&') && matches!(s.get(i + 1), Some(b'"' | b'\'')) {
                return Err("a U& name or string is written by its code points, which Holon doesn't read: write it plainly".into());
            }
            out.push(word(&sql[start..i]));
        } else if c == b'[' {
            // SQLite reads `[…]` as a name, up to its first `]`; Postgres reads brackets as code.
            // A quote or a comment opened inside is part of the one's name and the start of the
            // other's string or comment, which runs on past the bracket: from there the two read
            // different statements.
            let Some(len) = s[i + 1..].iter().position(|&b| b == b']') else { return Err("a [ isn't closed".into()) };
            let inside = &sql[i + 1..i + 1 + len];
            if inside.contains(['\'', '"', '`', '#']) || inside.contains("--") || inside.contains("/*") {
                return Err("brackets hold a quote or a comment, which SQLite (to which [ … ] is a name) and Postgres (to which it is code) read differently: pass the value as a parameter ($1)".into());
            }
            out.push(Token { tok: Tok::Punct("["), lower: String::new(), span: (0, 0) });
            i += 1;
        } else if let Some(p) = PUNCT.iter().find(|p| s[i..].starts_with(p.as_bytes())) {
            out.push(Token { tok: Tok::Punct(p), lower: String::new(), span: (0, 0) });
            i += p.len();
        } else {
            let ch = sql[i..].chars().next().unwrap_or('?');
            return Err(format!("it has a {ch:?}, which a statement here doesn't take"));
        }
        if out.len() > begun.1
            && let Some(t) = out.last_mut()
        {
            t.span = (begun.0, i);
        }
    }
    Ok(out)
}

/// Words that make a statement something other than a read or a write of rows.
const REFUSED: &[(&str, &str)] = &[
    ("create", "it changes the schema, which is the admin's to do"),
    ("drop", "it changes the schema, which is the admin's to do"),
    ("alter", "it changes the schema, which is the admin's to do"),
    ("truncate", "it empties a table: delete its rows instead"),
    ("rename", "it changes the schema, which is the admin's to do"),
    ("grant", "it changes permissions, which is the admin's to do"),
    ("revoke", "it changes permissions, which is the admin's to do"),
    ("begin", "Holon runs each run's writes in one transaction itself"),
    ("commit", "Holon runs each run's writes in one transaction itself"),
    ("rollback", "Holon runs each run's writes in one transaction itself"),
    ("savepoint", "Holon runs each run's writes in one transaction itself"),
    ("release", "Holon runs each run's writes in one transaction itself"),
    ("transaction", "Holon runs each run's writes in one transaction itself"),
    ("lock", "a lock is the host's to take (its commit locks)"),
    ("attach", "it reaches another database"),
    ("detach", "it reaches another database"),
    ("pragma", "it changes the database's settings"),
    ("vacuum", "it is the admin's to run"),
    ("analyze", "it is the admin's to run"),
    ("copy", "it reads or writes files"),
    ("load", "it loads files or code"),
    ("outfile", "it writes a file"),
    ("dumpfile", "it writes a file"),
    ("call", "it calls a procedure, which may do anything"),
    ("execute", "it runs a statement Holon can't see"),
    ("exec", "it runs a statement Holon can't see"),
    ("prepare", "it runs a statement Holon can't see"),
    ("handler", "it reads a table outside a query"),
    ("listen", "it is a session's command"),
    ("notify", "it sends a message: use an effect"),
    ("current_timestamp", "it changes every time it is asked, so a run can't be checked: pass the time in as a parameter (now)"),
    ("current_date", "it changes every time it is asked, so a run can't be checked: pass the time in as a parameter (now)"),
    ("current_time", "it changes every time it is asked, so a run can't be checked: pass the time in as a parameter (now)"),
    ("localtime", "it changes every time it is asked, so a run can't be checked: pass the time in as a parameter (now)"),
    ("localtimestamp", "it changes every time it is asked, so a run can't be checked: pass the time in as a parameter (now)"),
];

/// Functions known to have no side effects and to answer the same for the same arguments,
/// **whatever the arguments are**, on every engine that has one by the name: none reads the clock
/// for any argument (SQLite's `date`, `time`, `datetime`, `julianday` and `strftime` give the time
/// now for `'now'`, which a parameter or a row can hold, so they aren't here), and what one reads
/// of the session (Postgres's `to_char` its `lc_time`, a date written as text its `DateStyle`)
/// is set alike on every connection by the host (holon's engines.rs). The rest of the clock rule
/// is [`CLOCK_CALLS`], [`CLOCK_WORDS`] and the casts to a time ([`TIME_TYPES`]).
pub const FUNCTIONS: &[&str] = &[
    "abs", "avg", "bool_and", "bool_or", "ceil", "ceiling", "char_length", "character_length", "coalesce", "concat", "concat_ws", "count",
    "every", "floor", "greatest", "group_concat", "ifnull", "iif", "instr", "json", "json_array", "json_array_length",
    "json_extract", "json_object", "json_type", "least", "length", "like", "lower", "ltrim", "max", "min", "mod", "nullif",
    "octet_length", "position", "power", "printf", "quote", "replace", "reverse", "round", "rtrim", "sign", "sqrt", "string_agg",
    "substr", "substring", "sum", "total", "trim", "trunc", "typeof", "unicode", "upper", "array_agg", "json_agg", "jsonb_agg", "row_number",
    "rank", "dense_rank", "lag", "lead", "first_value", "last_value", "ntile", "percent_rank", "cume_dist", "to_char", "date_trunc",
    "date_part", "split_part", "left", "right", "lpad", "rpad", "repeat", "format", "if", "isnull",
];

/// Functions that give the time the statement runs, for some argument or for none: refused saying
/// to pass the time in (`now`), as `current_timestamp` is. SQLite's date functions read `'now'`
/// from their time argument, so they are here whatever they are given.
pub const CLOCK_CALLS: &[&str] = &[
    "date", "time", "datetime", "julianday", "strftime", "unixepoch", "timediff", "now", "statement_timestamp", "clock_timestamp",
    "transaction_timestamp", "timeofday", "curdate", "curtime", "sysdate", "utc_date", "utc_time", "utc_timestamp", "unix_timestamp",
    "getdate",
];

/// Words a text turned into a time reads as the clock: Postgres's `'now'`, `'today'`,
/// `'tomorrow'` and `'yesterday'` (a `timestamp`, a `date`, a `time` written as text), and
/// `'localtime'`, the machine's own time zone where Postgres's zone files have one. A text that
/// Postgres could read as a date or a time holding one ([`clock_word`]) is refused where Postgres
/// reads it as a time: in a statement where the statement says so ([`clock_values`]), else by the
/// host as it sends it, a parameter the flow sent or a string written in the statement (holon's
/// engines.rs).
pub const CLOCK_WORDS: &[&str] = &["now", "today", "tomorrow", "yesterday", "localtime"];

/// The words Postgres knows in a date or a time written as text (its `datetktbl`, in
/// src/backend/utils/adt/datetime.c, with those older versions had): months, days, `am`, `ad`,
/// noise words (`at`, `on`), units (`j`, `t`, …), special values. Any other word there is a time
/// zone, or the text isn't a date. Every single letter is counted as known: more known words only
/// refuse more.
const DATE_WORDS: &[&str] = &[
    "infinity", "ad", "allballs", "am", "pm", "bc", "at", "on", "dow", "doy", "isodow", "isoyear", "jd", "julian", "dst", "epoch", "mm", "current",
    "invalid", "undefined", "zulu", "jan", "january", "feb", "february", "mar", "march", "apr", "april", "may", "jun", "june", "jul", "july",
    "aug", "august", "sep", "sept", "september", "oct", "october", "nov", "november", "dec", "december", "sun", "sunday", "mon", "monday",
    "tue", "tues", "tuesday", "wed", "weds", "wednesday", "thu", "thur", "thurs", "thursday", "fri", "friday", "sat", "saturday",
];

/// Postgres's types of a time: text cast to one reads [`CLOCK_WORDS`] as the clock, so a cast to
/// one is taken only of what the scan can see, a parameter (`$1::date`, checked as it is sent) or
/// a string (`'2026-01-01'::date`, checked here: [`clock_values`]); a column holding `'today'`
/// would be the date the statement runs.
pub const TIME_TYPES: &[&str] = &["date", "time", "timetz", "timestamp", "timestamptz", "daterange", "tsrange", "tstzrange", "datemultirange", "tsmultirange", "tstzmultirange"];

/// The clock word a text holds where Postgres could read it as a date or a time that gives the
/// time it runs or the machine's zone: `'now'`, `'today 10:00'`, `'EST now'`, `'{today,tomorrow}'`,
/// but not `'Call me now'`. Whether it does depends on the type Postgres reads it as: a text
/// holding one is refused where that is a time, by the scan where the statement writes the type
/// ([`clock_values`]), by the host where Postgres decides it (holon's engines.rs). SQLite reads
/// `'now'` only in its date functions (all refused) and MySQL not at all.
///
/// Postgres reads a text as a date or a time only if every field of it is one (datetime.c's
/// ParseDateTime, DecodeDateTime and, for a `time`, DecodeTimeOnly): a number, a word it knows
/// ([`DATE_WORDS`], the clock words), or a time zone (an abbreviation, which a setting may define
/// as any word, or a zone's name), and each field takes its part once, so a text holds at most one
/// zone. (`now` takes the zone too in a date, but not in a `time`: `'now UTC'::time` is taken, so
/// a zone beside `now` counts as beside any clock word.) A field never crosses a space or
/// punctuation other than `- / . _ : +`; a list, a range or a row (`'{…}'`, `'[…)'`, `'(…)'`) is
/// read item by item between other punctuation. So, item by item (`piece`), the words other than
/// known ones lie in at most one zone's stretch between spaces (`chunk`): a piece that holds a
/// clock word and at most one such stretch, counting `localtime` (a zone itself) as one, is
/// refused; one with more can't be a date. Every rounding here (a character Holon doesn't know
/// joins a stretch rather than splits it; a piece can be smaller than Postgres's item) refuses
/// more, never less. Held against Postgres 17 itself over some 37,000 texts (the oracle's and a
/// fuzz of clock words beside known words, zones and plain words), as a cast to each time type,
/// in a list, in a range and beside a column with no cast.
pub fn clock_word(text: &str) -> Option<&'static str> {
    let in_field = |c: char| c.is_ascii_alphanumeric() || "-/._:+".contains(c) || !c.is_ascii();
    text.split(|c: char| !(in_field(c) || c.is_ascii_whitespace())).find_map(|piece| {
        let mut clock = None;
        let mut zones = 0usize;
        for chunk in piece.split(|c: char| c.is_ascii_whitespace()) {
            let mut a_zone = false;
            for word in chunk.split(|c: char| !c.is_ascii_alphabetic()).filter(|w| !w.is_empty()) {
                let word = word.to_ascii_lowercase();
                if let Some(&w) = CLOCK_WORDS.iter().find(|w| **w == word) {
                    clock = clock.or(Some(w));
                    a_zone |= w == "localtime";
                } else if word.len() > 1 && !DATE_WORDS.contains(&word.as_str()) {
                    a_zone = true;
                }
            }
            zones += usize::from(a_zone);
        }
        clock.filter(|_| zones <= 1)
    })
}

/// Why a statement that reads the clock is refused, and what to do instead.
const PASS_THE_TIME: &str = "a run must answer the same when it is checked again: pass the time in as a parameter (now)";

/// Words after which a string is a value, on any of the three engines (`where note = 'x'`,
/// `like 'x'`, `then 'x'`, `separator ', '`, `json_object(key 'k' value 'v')`). After any other
/// word, a quoted name or a `)`, a string is a typed literal (`date 'today'`, `interval '1 day'`,
/// `time(3) '10:00'`, `"date" 'x'`), which a statement's grammar takes only as a string: so it can't
/// be sent as a parameter ([`clock_strings`]). A word missing here only makes a string a typed
/// literal, refused when it holds a clock word: more refused, never less.
const VALUE_WORDS: &[&str] = &[
    "select", "distinct", "all", "where", "and", "or", "not", "then", "else", "when", "case", "like", "ilike", "glob", "regexp", "rlike", "match",
    "similar", "to", "escape", "between", "symmetric", "asymmetric", "in", "from", "for", "placing", "leading", "trailing", "both", "by",
    "having", "on", "limit", "offset", "is", "separator", "div", "mod", "xor", "key", "value", "passing", "default",
];

/// The type a string at `i` is written as, when it is a typed literal (`date 'today'`, `timestamp
/// with time zone 'now'`, `time(3) 'x'`): what stands before it. None for a value, and for a
/// string with its prefix (`E'…'`, `N'…'`), which Postgres reads as a string beside what is around
/// it.
fn typed_as(tokens: &[Token], i: usize) -> Option<String> {
    let before = tokens.get(i.checked_sub(1)?)?;
    match &before.tok {
        Tok::Word(w) => {
            let prefix = w.len() == 1 && "eEnNbBxX".contains(w.as_str()) && before.span.1 == tokens[i].span.0;
            let at_time_zone = before.lower == "zone" && i >= 3 && tokens[i - 2].is_word("time") && tokens[i - 3].is_word("at");
            let value = prefix || at_time_zone || (before.lower != "zone" && VALUE_WORDS.contains(&before.lower.as_str()));
            // `timestamp with time zone 'now'`: the type is the word before `with`.
            let zoned = (before.lower == "zone").then(|| i.checked_sub(4).and_then(|k| tokens[k].word())).flatten();
            (!value).then(|| zoned.unwrap_or(w.as_str()).to_string())
        }
        Tok::Quoted(q) => Some(q.clone()),
        Tok::Punct(")") => Some("type of the size before it".to_string()),
        _ => None,
    }
}

/// The strings of a statement that hold a clock word, checked where the statement itself says
/// what a string is: refused where it is written as a time (`'today'::date`, `cast('now' as
/// timestamp)`), as a time zone (`at time zone 'localtime'`, the machine's own), or as a typed
/// literal (`date 'today'`, `jsonb '{"at": "now"}'`), which no parameter can stand for. Each
/// other one, a value, is left to the database: where it is sent to Postgres it goes as a
/// parameter, and Postgres says what it reads it as (holon's engines.rs), refused there only
/// where that is a time. The index and the clock word of each such value.
fn clock_values(tokens: &[Token]) -> Result<Vec<(usize, &'static str)>, String> {
    let mut values = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        let Tok::Str(text) = &t.tok else { continue };
        let Some(w) = clock_word(text) else { continue };
        fn time(ty: Option<&Token>) -> Option<&str> {
            ty.and_then(Token::word).filter(|ty| TIME_TYPES.contains(ty))
        }
        let typed = typed_as(tokens, i);
        let cast = tokens.get(i + 1).is_some_and(|n| n.is("::")).then(|| time(tokens.get(i + 2))).flatten().or_else(|| {
            let call = i >= 2 && tokens[i - 2].is_word("cast") && tokens[i - 1].is("(") && tokens.get(i + 1).is_some_and(|n| n.is_word("as"));
            call.then(|| time(tokens.get(i + 2))).flatten()
        });
        // `date 'today'` is `'today'::date`; `timestamp with time zone 'now'` a timestamptz.
        let cast = cast.or_else(|| typed.as_deref().and_then(|ty| TIME_TYPES.iter().copied().find(|t| t.eq_ignore_ascii_case(ty))));
        if let Some(ty) = cast {
            return Err(format!("the string '{text}' is turned into a {ty}, and Postgres reads {w:?} in a {ty} as the time it runs: {PASS_THE_TIME}"));
        }
        if i >= 3 && tokens[i - 1].is_word("zone") && tokens[i - 2].is_word("time") && tokens[i - 3].is_word("at") {
            return Err(format!("the time zone '{text}' holds {w:?}, which Postgres reads as the zone of the machine it runs on, or no zone: write the zone itself ('UTC'); {PASS_THE_TIME}"));
        }
        if let Some(ty) = typed {
            return Err(format!(
                "the string '{text}' is written after {ty}, as only a string can be, and holds {w:?}, which Postgres reads as the time it runs where it reads a time: Holon sends such a string to Postgres as a parameter, so that Postgres says whether it does, and a parameter can't stand there; write it as a cast ('…'::type) instead, or {PASS_THE_TIME}"
            ));
        }
        values.push((i, w));
    }
    Ok(values)
}

/// A string written in a statement that holds a clock word, and where: what the host sends to
/// Postgres as a parameter in its place (holon's engines.rs), so that Postgres says whether it
/// reads it as a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockString {
    /// Its place in the statement, in bytes, quotes and any prefix (`E'…'`) included.
    pub at: std::ops::Range<usize>,
    /// Its text, as the database reads it (`''` a quote).
    pub text: String,
    /// The clock word in it ([`clock_word`]).
    pub word: &'static str,
}

/// The strings of `sql` holding a clock word that the database decides ([`clock_values`]), and
/// the parameters the statement takes (its highest `$n`): the host sends each string as the
/// parameter after them, refused where Postgres reads it as a time. Refused as [`tables`] refuses
/// a string a parameter can't stand for. A statement without one is sent as written.
pub fn clock_strings(sql: &str) -> Result<(usize, Vec<ClockString>), String> {
    let tokens = tokenize(sql)?;
    let params = tokens.iter().filter_map(|t| if let Tok::Param(n) = t.tok { Some(n) } else { None }).max().unwrap_or(0);
    let strings = clock_values(&tokens)?
        .into_iter()
        .map(|(i, word)| {
            let t = &tokens[i];
            let prefixed = i > 0 && tokens[i - 1].span.1 == t.span.0 && matches!(&tokens[i - 1].tok, Tok::Word(w) if w.len() == 1);
            let start = if prefixed { tokens[i - 1].span.0 } else { t.span.0 };
            let Tok::Str(text) = &t.tok else { unreachable!("a string's index") };
            ClockString { at: start..t.span.1, text: text.clone(), word }
        })
        .collect();
    Ok((params, strings))
}

/// Words that take parentheses without being a function: what follows them is a group, a
/// subquery or a list.
const PAREN_WORDS: &[&str] = &[
    "in", "exists", "values", "over", "filter", "any", "all", "some", "as", "not", "and", "or", "then", "else", "when", "where", "on",
    "using", "by", "from", "join", "select", "set", "having", "case", "is", "between", "like", "within", "partition", "union", "except",
    "intersect", "distinct", "returning", "row", "lateral", "with", "recursive", "materialized", "conflict", "do", "update", "nothing",
    "key", "duplicate", "limit", "offset", "escape", "array", "into",
];

/// Functions whose parentheses hold words of their own (`cast(x as text)`, `extract(year from d)`):
/// a `from` there names no table.
const SPECIAL_CALLS: &[&str] = &["cast", "extract", "trim", "substring", "position", "overlay"];

/// Types a cast names with a size (`varchar(20)`): not calls.
const SIZED_TYPES: &[&str] = &["varchar", "char", "character", "decimal", "numeric", "nvarchar", "nchar", "bit", "varbit", "float", "time", "timestamp", "interval"];

/// Words that end a table's reference (never its alias).
const NOT_ALIAS: &[&str] = &[
    "where", "join", "inner", "left", "right", "full", "outer", "cross", "natural", "on", "using", "group", "order", "limit", "offset",
    "union", "except", "intersect", "set", "values", "select", "returning", "window", "having", "fetch", "lateral", "default", "indexed",
    "not", "for", "as", "from", "with", "do", "by", "table", "straight_join",
];

/// Words that end a from list: a comma after them is no table's.
const ENDS_LIST: &[&str] = &[
    "where", "group", "order", "having", "limit", "offset", "union", "except", "intersect", "window", "returning", "set", "values", "select",
    "fetch", "for", "into", "conflict", "duplicate",
];

struct Scan<'t> {
    tokens: &'t [Token],
    found: Tables,
    write: bool,
}

impl Scan<'_> {
    fn at(&self, i: usize) -> Option<&Token> {
        self.tokens.get(i)
    }

    fn word_at(&self, i: usize) -> Option<&str> {
        self.at(i).and_then(Token::word)
    }

    /// A `with`'s definitions, each scanned with the names before it visible (all of them, for
    /// `with recursive`): where the statement after them starts, and the names it sees.
    fn ctes(&mut self) -> Result<(usize, Vec<String>), String> {
        if !self.at(0).is_some_and(|t| t.is_word("with")) {
            return Ok((0, Vec::new()));
        }
        let mut i = 1;
        let recursive = self.word_at(i) == Some("recursive");
        if recursive {
            i += 1;
        }
        // The names first, so a recursive one sees them all.
        let mut names = Vec::new();
        let mut bodies = Vec::new();
        loop {
            let name = self.name_at(i).ok_or("a with names what it defines")?;
            i += 1;
            if self.at(i).is_some_and(|t| t.is("(")) {
                i = self.close_of(i)? + 1;
            }
            if self.word_at(i) != Some("as") {
                return Err(format!("{name}: a with is name as (select …)"));
            }
            i += 1;
            if self.word_at(i) == Some("not") {
                i += 1;
            }
            if self.word_at(i) == Some("materialized") {
                i += 1;
            }
            if !self.at(i).is_some_and(|t| t.is("(")) {
                return Err(format!("{name}: a with is name as (select …)"));
            }
            let close = self.close_of(i)?;
            names.push(name);
            bodies.push((i + 1, close));
            i = close + 1;
            if self.at(i).is_some_and(|t| t.is(",")) {
                i += 1;
                continue;
            }
            break;
        }
        for (n, (start, end)) in bodies.into_iter().enumerate() {
            let visible: Vec<String> = if recursive { names.clone() } else { names[..n].to_vec() };
            if self.word_at(start).is_none_or(|w| w != "select") {
                return Err(format!("{}: a with defines a select", names[n]));
            }
            self.body(start, end, &visible)?;
        }
        if self.word_at(i).is_none_or(|w| w != "select") {
            return Err("after a with comes the select it is for".into());
        }
        Ok((i, names))
    }

    /// Why a cast to the time type `ty` of what the scan can't see (a column, an expression) is
    /// refused.
    fn to_a_time(ty: &str) -> String {
        format!(
            "it turns a value into a {ty} that Holon can't see, and Postgres reads 'now' or 'today' in a text turned into a time as the time it runs: cast a parameter ($1::{ty}) or a string, or take a part of a time column with date_trunc; {PASS_THE_TIME}"
        )
    }

    /// A write's head: the table it writes, then the rest scanned as a body.
    fn write_head(&mut self) -> Result<(), String> {
        let mut i = 1;
        let verb = self.word_at(0).unwrap_or("").to_string();
        // `insert or replace`, `update or ignore` (SQLite).
        if self.word_at(i) == Some("or") {
            i += 2;
        }
        let (table, reads) = match verb.as_str() {
            "insert" | "replace" => {
                if self.word_at(i) == Some("ignore") {
                    i += 1;
                }
                if self.word_at(i) != Some("into") {
                    return Err(format!("an {verb} is {verb} into a table"));
                }
                i += 1;
                let t = self.table_at(&mut i, &[])?;
                if self.at(i).is_some_and(|t| t.is("(")) {
                    i = self.close_of(i)? + 1;
                }
                // An upsert reads the row it may update.
                let upsert = self.tokens[i..].windows(2).any(|w| w[0].is_word("on") && (w[1].is_word("conflict") || w[1].is_word("duplicate")));
                (t, upsert)
            }
            "update" => {
                // MySQL's `update ignore t`, `update low_priority t`: elsewhere that word is the
                // table, and the one after it its alias, so which table is written can't be told.
                if let Some(how @ ("ignore" | "low_priority")) = self.word_at(i) {
                    return Err(format!("\"update {how}\" isn't taken: MySQL reads {how} as how to update and the next word as the table, others as the table itself"));
                }
                (self.table_at(&mut i, &[])?, true)
            }
            _ => {
                if self.word_at(i) != Some("from") {
                    return Err("a delete is delete from a table".into());
                }
                i += 1;
                (self.table_at(&mut i, &[])?, true)
            }
        };
        if reads {
            self.found.reads.insert(table.clone());
        }
        self.found.writes.insert(table);
        // Its alias.
        if self.word_at(i) == Some("as") {
            i += 1;
        }
        if self.word_at(i).is_some_and(|w| !NOT_ALIAS.contains(&w)) || matches!(self.at(i).map(|t| &t.tok), Some(Tok::Quoted(_))) {
            i += 1;
        }
        // One table. MySQL's update of several (`update a, b set …`, `update a join b on … set
        // …`) writes whichever its `set` names, and its `delete from a, b using …` both.
        match verb.as_str() {
            "update" => {
                // SQLite's `indexed by name` and `not indexed` say how the one table is read.
                let mut set = i;
                if self.word_at(set) == Some("indexed") && self.word_at(set + 1) == Some("by") {
                    set += 3;
                } else if self.word_at(set) == Some("not") && self.word_at(set + 1) == Some("indexed") {
                    set += 2;
                }
                if self.word_at(set) != Some("set") {
                    return Err("an update is of one table, update t set …: with a list or a join of tables before its set it can write to any of them".into());
                }
            }
            "delete" if self.at(i).is_some_and(|t| t.is(",")) => return Err("a delete is from one table: delete from t where …".into()),
            _ => {}
        }
        self.body(i, self.tokens.len(), &[])
    }

    /// The name at `i`: a word that isn't a keyword this scan stops at, or a quoted name.
    fn name_at(&self, i: usize) -> Option<String> {
        match &self.at(i)?.tok {
            Tok::Word(_) => Some(self.tokens[i].lower.clone()),
            Tok::Quoted(q) => Some(q.clone()),
            _ => None,
        }
    }

    /// The table named at `i` (`t`, `schema.t`), moving past it: refused when it is a function, or
    /// a name a table can't have here.
    fn table_at(&mut self, i: &mut usize, visible: &[String]) -> Result<String, String> {
        if self.word_at(*i) == Some("only") {
            *i += 1;
        }
        let mut name = self.name_at(*i).ok_or_else(|| format!("expected a table, found {}", self.at(*i).map_or("the end".into(), said)))?;
        *i += 1;
        while self.at(*i).is_some_and(|t| t.is(".")) {
            let part = self.name_at(*i + 1).ok_or("a table's name has nothing after its dot")?;
            name = format!("{name}.{part}");
            *i += 2;
        }
        if self.at(*i).is_some_and(|t| t.is("(")) && !self.write_target(*i) {
            return Err(format!("it reads from a function, {name}(…), which Holon can't follow: read a table"));
        }
        if name.is_empty() || name.len() > 128 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '$') {
            return Err(format!("\"{name}\" can't name a table here: letters, digits, _ and a dot"));
        }
        if !name.contains('.') && visible.contains(&name) {
            return Ok(String::new());
        }
        Ok(name)
    }

    /// Whether the `(` at `i` is the column list of the table a write's head names.
    fn write_target(&self, i: usize) -> bool {
        self.write && (1..=4).any(|back| i >= back && self.tokens[i - back].is_word("into"))
    }

    /// The `)` closing the `(` at `i`.
    fn close_of(&self, i: usize) -> Result<usize, String> {
        let mut depth = 0usize;
        for (j, t) in self.tokens.iter().enumerate().skip(i) {
            if t.is("(") {
                depth += 1;
            } else if t.is(")") {
                depth -= 1;
                if depth == 0 {
                    return Ok(j);
                }
            }
        }
        Err("a ( isn't closed".into())
    }

    /// Scan tokens `start..end`, a statement's body, `visible` the names a with defined there.
    fn body(&mut self, start: usize, end: usize, visible: &[String]) -> Result<(), String> {
        // What each open parenthesis is: a call's (a `from` there names no table) or another's;
        // and at each depth, whether a comma there starts another table of a from list.
        let mut calls: Vec<bool> = Vec::new();
        let mut listing: Vec<bool> = vec![false];
        let mut i = start;
        while i < end {
            let t = &self.tokens[i];
            if t.is("(") {
                let prev = i.checked_sub(1).map(|p| &self.tokens[p]);
                let call = prev.and_then(Token::word).is_some_and(|w| SPECIAL_CALLS.contains(&w));
                if self.word_at(i + 1) == Some("with") {
                    return Err("a with inside a subquery isn't supported: put it at the top".into());
                }
                calls.push(call);
                listing.push(false);
                i += 1;
                continue;
            }
            if t.is(")") {
                calls.pop();
                listing.pop();
                if listing.is_empty() {
                    return Err("a ) without its (".into());
                }
                i += 1;
                continue;
            }
            if t.is(",") && listing.last().copied().unwrap_or(false) {
                i += 1;
                self.table_list(&mut i, true, visible)?;
                continue;
            }
            if t.is("::") {
                // A cast to a type: its name, and a size. To a time, only of what can be seen.
                if self.word_at(i + 1).is_some_and(|ty| TIME_TYPES.contains(&ty)) {
                    let of = i.checked_sub(1).map(|p| &self.tokens[p].tok);
                    if !matches!(of, Some(Tok::Param(_) | Tok::Str(_))) {
                        return Err(Self::to_a_time(self.word_at(i + 1).unwrap_or("")));
                    }
                }
                i += 2;
                if self.at(i).is_some_and(|t| t.is("(")) {
                    i = self.close_of(i)? + 1;
                }
                continue;
            }
            let Some(w) = t.word() else {
                // A quoted name is any name, a function a database's owner made among them: called,
                // which function it is can't be told from the list of those known to only compute.
                if matches!(t.tok, Tok::Quoted(_)) && self.at(i + 1).is_some_and(|n| n.is("(")) {
                    return Err(format!("it calls {}(…) by a quoted name: a function is called by its plain name, so that Holon can tell which it is", said(t)));
                }
                i += 1;
                continue;
            };
            if w == "table" {
                return Err("\"table x\" is a whole select in Postgres and MySQL: write select * from x".into());
            }
            if let Some((_, why)) = REFUSED.iter().find(|(r, _)| *r == w) {
                return Err(format!("\"{w}\" isn't taken: {why}"));
            }
            if w == "for" && self.word_at(i + 1).is_some_and(|n| matches!(n, "update" | "share" | "no" | "key")) {
                return Err("a locking clause (for update, for share) isn't taken: Holon checks what a run read when it commits".into());
            }
            if w == "into" && !self.write_target_at(i) {
                return Err("select … into isn't taken: a read answers rows".into());
            }
            if w == "returning" {
                return Err("returning isn't taken: a write answers nothing; read what it wrote in another run".into());
            }
            // `at time zone x`: a zone is a string written here; a value can name the machine's.
            if w == "zone" && i > 1 && self.tokens[i - 1].is_word("time") && self.tokens[i - 2].is_word("at") && !matches!(self.at(i + 1).map(|n| &n.tok), Some(Tok::Str(_))) {
                return Err("at time zone takes a zone written in the statement as a string ('UTC'): a value could name the machine's own (localtime)".into());
            }
            let call = self.at(i + 1).is_some_and(|n| n.is("("));
            // `cast(x as date)`: to a time, only of what can be seen, as `x::date`.
            if w == "cast" && call {
                let close = self.close_of(i + 1)?;
                let mut depth = 0usize;
                let at = (i + 2..close).find(|&j| {
                    let t = &self.tokens[j];
                    if t.is("(") {
                        depth += 1;
                    } else if t.is(")") {
                        depth = depth.saturating_sub(1);
                    }
                    depth == 0 && t.is_word("as")
                });
                if let Some(a) = at
                    && let Some(ty) = self.word_at(a + 1).filter(|ty| TIME_TYPES.contains(ty))
                    && !matches!(&self.tokens[i + 2..a], [Token { tok: Tok::Param(_) | Tok::Str(_), .. }])
                {
                    return Err(Self::to_a_time(ty));
                }
            }
            // `date_trunc(field, t, zone)`: its third is a zone, which a value could name the machine's.
            if w == "date_trunc" && call {
                let close = self.close_of(i + 1)?;
                let mut depth = 0usize;
                let commas = self.tokens[i + 2..close]
                    .iter()
                    .filter(|t| {
                        if t.is("(") {
                            depth += 1;
                        } else if t.is(")") {
                            depth = depth.saturating_sub(1);
                        }
                        depth == 0 && t.is(",")
                    })
                    .count();
                if commas > 1 {
                    return Err("date_trunc takes a field and a time: its third, a time zone, could name the machine's own (localtime); the session's zone is UTC".into());
                }
            }
            // A type's size (`varchar(20)`) only where a type is named, a cast's `as`: elsewhere
            // the word is a call (SQLite's `time(…)` among them).
            let sized = SIZED_TYPES.contains(&w) && i > 0 && self.tokens[i - 1].is_word("as");
            let before = i.checked_sub(1).and_then(|p| self.word_at(p));
            if call && !PAREN_WORDS.contains(&w) && !SPECIAL_CALLS.contains(&w) && !sized {
                // A function of a schema (`public.lower(…)`) is whatever that schema's owner made
                // it, whatever its name: only a plain name is the engine's own.
                if i > 0 && self.tokens[i - 1].is(".") {
                    return Err(format!("it calls {w}(…) of a schema: a function is called by its plain name, so that Holon can tell which it is"));
                }
                // A table's column list (`into t (a, b)`) is no call.
                if CLOCK_CALLS.contains(&w) && before != Some("into") {
                    return Err(format!("it calls {w}(…), which can give the time it runs, for some argument or for none: {PASS_THE_TIME}"));
                }
                if !FUNCTIONS.contains(&w) && before != Some("into") {
                    return Err(format!("it calls {w}(…), which Holon can't tell has no side effects and answers the same each time"));
                }
            }
            let in_call = calls.last().copied().unwrap_or(false);
            let distinct_from = w == "from" && i >= 2 && self.word_at(i - 1) == Some("distinct") && matches!(self.word_at(i - 2), Some("is" | "not"));
            let delete_using = w == "using" && self.word_at(0) == Some("delete") && !self.at(i + 1).is_some_and(|n| n.is("("));
            if (w == "from" && !in_call && !distinct_from) || delete_using {
                // A from list: a comma at this depth, past its joins, starts another table.
                if let Some(l) = listing.last_mut() {
                    *l = true;
                }
                i += 1;
                self.table_list(&mut i, true, visible)?;
                continue;
            }
            // MySQL's `straight_join` is a join.
            if w == "join" || w == "straight_join" {
                i += 1;
                self.table_list(&mut i, false, visible)?;
                continue;
            }
            if ENDS_LIST.contains(&w)
                && let Some(l) = listing.last_mut()
            {
                *l = false;
            }
            i += 1;
        }
        Ok(())
    }

    /// Whether the `into` at `i` is a write's (its head), not a select's.
    fn write_target_at(&self, i: usize) -> bool {
        self.write && i <= 3
    }

    /// The tables after a `from` (a list, when `list`) or a `join`: each read, unless a with
    /// defined it. A subquery is left to the body's scan.
    fn table_list(&mut self, i: &mut usize, list: bool, visible: &[String]) -> Result<(), String> {
        loop {
            if self.word_at(*i) == Some("lateral") {
                *i += 1;
            }
            if self.at(*i).is_some_and(|t| t.is("(")) {
                // A subquery, scanned as a body; or tables in parentheses (`(a join b on …)`),
                // scanned as a list and its joins.
                let close = self.close_of(*i)?;
                let mut inner = *i + 1;
                if self.word_at(inner) == Some("with") {
                    return Err("a with inside a subquery isn't supported: put it at the top".into());
                }
                if !matches!(self.word_at(inner), Some("select" | "values")) {
                    self.table_list(&mut inner, true, visible)?;
                }
                self.body(inner, close, visible)?;
                *i = close + 1;
            } else {
                let table = self.table_at(i, visible)?;
                if !table.is_empty() {
                    self.found.reads.insert(table);
                }
            }
            if self.word_at(*i) == Some("as") {
                *i += 1;
            }
            if self.word_at(*i).is_some_and(|w| !NOT_ALIAS.contains(&w)) || matches!(self.at(*i).map(|t| &t.tok), Some(Tok::Quoted(_))) {
                *i += 1;
            }
            if list && self.at(*i).is_some_and(|t| t.is(",")) {
                *i += 1;
                continue;
            }
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(sql: &str) -> (BTreeSet<String>, usize) {
        let t = tables(sql, false).unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert!(t.writes.is_empty());
        (t.reads, t.params)
    }

    // Which tables a statement names is held by tests/sql_oracle.rs, against SQLite's own account
    // of each statement and, for what only Postgres or MySQL reads, a table of statements with
    // what they touch. What follows here is what that can't hold: the words of a refusal, a
    // where's pins, and how parameters are counted and rewritten.

    fn refused(sql: &str, write: bool) -> String {
        tables(sql, write).expect_err(sql)
    }

    /// **Guards:** a statement the scan refuses is refused with a reason that names what to
    /// change, for every kind of thing it refuses.
    ///
    /// **Why:** the scan refuses whatever it can't be sure of, so an author (an agent, mostly)
    /// meets its refusals often, in `holon check`, with nothing else to go on.
    ///
    /// **If it fails:** a statement is refused with no reason or a wrong one, and its author can't
    /// tell a mistake from a limit, or is sent to fix the wrong thing.
    #[test]
    fn what_isnt_a_read_or_a_write_of_rows_is_refused_saying_why() {
        assert!(refused("delete from t", false).contains("a read is a select"));
        assert!(refused("select 1", true).contains("a write is"));
        assert!(refused("select 1; select 2", false).contains("more than one"));
        assert!(refused("select * from t; drop table t", false).contains("more than one"));
        assert!(refused("select * from t for update", false).contains("locking"));
        assert!(refused("select * into copy from t", false).contains("into"));
        assert!(refused("insert into t (a) values ($1) returning id", true).contains("returning"));
        assert!(refused("select * from generate_series(1, 10)", false).contains("function"));
        assert!(refused("select pg_sleep(10) from t", false).contains("pg_sleep"));
        assert!(refused("select random() from t", false).contains("random"));
        assert!(refused("select * from t where at < current_timestamp", false).contains("parameter"));
        assert!(refused("select * from t where id = ?", false).contains("$1"));
        assert!(refused("select * from t where id = :id", false).contains("$1"));
        assert!(refused("select * from t # x", false).contains("#"));
        assert!(refused("select 5 --1 from secret", false).contains("--"));
        assert!(refused("select /*! from secret */ 1", false).contains("/*!"));
        assert!(refused("select 'it\\'s' from t", false).contains("backslash"));
        assert!(refused("select $$x$$", false).contains("$"));
        assert!(refused("select * from \"Mixed Case\"", false).contains("can't name a table"));
        assert!(refused("", false).contains("empty"));
        assert!(refused("pragma table_info(t)", false).contains("a read is a select"));
        assert!(refused("with x as (select 1) delete from t", false).contains("after a with"));
        assert!(refused("select * from (with x as (select 1) select * from x) y", false).contains("inside a subquery"));
        // What two engines read differently.
        assert!(refused("select * from [orders]", false).contains("expected a table"), "SQLite's [name] isn't a name here");
        assert!(refused("select 1 as [\"], pan from cards -- \"]", false).contains("brackets hold a quote"));
        assert!(refused("select tags[1 from orders", false).contains("[ isn't closed"));
        assert!(refused("select \"upper\"(note) from orders", false).contains("by a quoted name"));
        assert!(refused("select public.lower(note) from orders", false).contains("of a schema"));
        assert!(refused("select id from orders union all table cards", false).contains("select * from x"));
        assert!(refused("select 1from cards", false).contains("runs into the word"));
        assert!(refused("select pan from U&\"\\0063ards\"", false).contains("U&"));
        assert!(refused("update orders, payments set payments.amount = 0", true).contains("one table"));
        assert!(refused("update orders join payments on true set payments.amount = 0", true).contains("one table"));
        assert!(refused("delete from orders, payments using orders join payments on true", true).contains("one table"));
        assert!(refused("update ignore cards set pan = $1", true).contains("update ignore"));
        // A string holding a clock word, where the statement says what it is.
        assert!(refused("select * from t where at > 'today'::date", false).contains("turned into a date"));
        assert!(refused("select * from t where at > timestamp 'now'", false).contains("turned into a timestamp"));
        assert!(refused("select jsonb '{\"at\": \"now\"}' from t", false).contains("as a cast"));
        assert!(refused("select at at time zone 'localtime' from t", false).contains("the zone of the machine"));
        assert!(refused("select * from t where note = 'no'\n'w'", false).contains("two strings"));
    }

    /// The host sends each string the database decides as a parameter in its place: its place is
    /// the whole of it as written, prefix and doubled quotes included, and its text as read.
    #[test]
    fn a_string_left_to_the_database_is_found_where_it_is_written() {
        let sql = "select * from t where a = $2 and b > E'now' and c = 'it''s today' and d = 'x'";
        let (params, strings) = clock_strings(sql).unwrap();
        assert_eq!(params, 2);
        let found: Vec<(&str, &str, &str)> = strings.iter().map(|s| (&sql[s.at.clone()], s.text.as_str(), s.word)).collect();
        assert_eq!(found, [("E'now'", "now", "now"), ("'it''s today'", "it's today", "today")]);
        assert_eq!(clock_strings("select * from t where a = 'Call me now'").unwrap(), (0, Vec::new()));
    }

    #[test]
    fn a_where_pins_the_columns_it_sets_equal_to_parameters() {
        let pins = |sql: &str, write: bool| pins(sql, write).map(|(t, p)| (t, p.into_iter().collect::<Vec<_>>()));
        let pinned = |t: &str, p: &[(&str, usize)]| Some((t.to_string(), p.iter().map(|(c, n)| (c.to_string(), *n)).collect::<Vec<_>>()));
        assert_eq!(pins("select id, total from orders where id = $1 and refunded = 0", false), pinned("orders", &[("id", 1)]));
        assert_eq!(pins("select * from orders o where $2 = o.id and o.shop = $1 order by id limit 1", false), pinned("orders", &[("id", 2), ("shop", 1)]));
        assert_eq!(pins("update orders set refunded = 1 where id = $1 and refunded = 0", true), pinned("orders", &[("id", 1)]));
        assert_eq!(pins("delete from orders where \"Id\" = $3", true), pinned("orders", &[("id", 3)]));
        assert_eq!(pins("select * from t where at between $1 and $2 and id = $3", false), pinned("t", &[("id", 3)]));
        assert_eq!(pins("select * from t where (a = $1 or b = $2) and id = $3", false), pinned("t", &[("id", 3)]), "a group is one more condition");
        assert_eq!(pins("select * from t where id > $1", false), pinned("t", &[]), "a range pins nothing");
        assert_eq!(pins("select count(*) from t", false), pinned("t", &[]));
        assert_eq!(pins("insert into refunds (order_id, amount, note) values ($1, $2, 'x')", true), pinned("refunds", &[("amount", 2), ("order_id", 1)]));
        assert_eq!(pins("insert into t values ($1, $2)", true), pinned("t", &[]), "no column list: nothing known");
        assert_eq!(pins("insert into t (a) values ($1), ($2)", true), None, "two rows");
        assert_eq!(pins("select * from t where id = $1 or id = $2", false), None);
        assert_eq!(pins("select * from a join b on a.id = b.id where a.id = $1", false), None, "two tables");
        assert_eq!(pins("select * from t where id = $1 union select * from t where id = $2", false), None);
    }

    #[test]
    fn parameters_are_counted_by_the_highest() {
        assert_eq!(read("select * from t where a = $2 and b = $1 or c = $2").1, 2);
        assert_eq!(read("select * from t").1, 0);
        assert!(refused("select * from t where a = $0", false).contains("$1"));
    }

    /// MySQL takes `?`: each `$n` is one, in order, wherever it is code, and nowhere else.
    #[test]
    fn dollar_parameters_become_question_marks_in_order() {
        let p = |sql: &str| positional(sql).unwrap();
        assert_eq!(p("update stock set n = n - $1 where sku = $2 and n >= $1"), ("update stock set n = n - ? where sku = ? and n >= ?".to_string(), vec![1, 2, 1]));
        assert_eq!(p("select '$1', \"$2\" from t where a = $3 -- $4\n and b = $1 /* $5 */"), ("select '$1', \"$2\" from t where a = ? -- $4\n and b = ? /* $5 */".to_string(), vec![3, 1]));
        assert_eq!(p("select 'it''s $1' from t where a = $2"), ("select 'it''s $1' from t where a = ?".to_string(), vec![2]));
        assert!(positional("select ? from t").is_err());
    }
}

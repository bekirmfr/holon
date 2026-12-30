//! A flow written in TypeScript's syntax, `NAME.holon.ts` (docs/L4s/typescript-syntax-L4.md): read
//! with a TypeScript parser, oxc's, into the syntax tree the lowering reads ([`super::ast`]), so a
//! flow written and the same flow drawn are the same unit. This is the note's first two slices: imports, the kind statement, the four handlers and
//! their options, `const`, writes, `return`, `status` and `respond`, functions, in-place arrows,
//! `js()`, the library's methods and types as port types; then the statements (§5): `let` and
//! `var`, each new value a new name, destructuring, `if` and `switch` choosing names and writes
//! as `if` and `match` do, `if (x !== undefined)` as `after`, early returns folded into one
//! answer, changes in place, and `await event(…)`. What a later slice brings is refused, saying so.
//!
//! Each import names one thing the flow uses (§3): a secret, the state, a collection, a folder, a
//! database, a channel, an outbound host, the clock, randomness or another flow's action; from
//! `"holon"`, the vocabulary and the leaves. A name reads as what it was imported as, so the text
//! never declares what it uses twice, and the headers the lowering reads are made from the imports.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use holon_core::approval;
use holon_core::{family_values, interface_of, is_tag, is_taint_key, PASSES_EXTRA, TRIGGER, VARIADIC};
use oxc_allocator::Allocator;
use oxc_ast::ast as js;
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};

use super::ast::*;
use super::lower::{alias, is_optional, lower, LowerError, Lowered, RESERVED, ROUTE_WAITS, SOCKET_WAITS};
use super::nesting;
use super::reached::{Atom, Site, Why};
use crate::templates;

type R<T> = Result<T, LowerError>;

/// Read and lower a `.holon.ts` text.
pub fn compile(src: &str) -> R<Lowered> {
    nesting::check(src)?;
    nesting::on_deep_stack(|| {
        let (file, sites) = read_sites(src)?;
        let mut lowered = lower(&file)?;
        lowered.sites = sites;
        Ok(lowered)
    })
}

/// [`compile`], with the parts of the doing sites' tests ([`super::reached::parts`]) and, for each,
/// the nodes and outputs it was lowered to: what a run's values are read through to say where
/// each site is reached. The lowering is [`compile`]'s.
pub fn compile_watched(src: &str) -> R<(Lowered, Vec<Expr>, super::lower::Found)> {
    nesting::check(src)?;
    nesting::on_deep_stack(|| {
        let (file, sites) = read_sites(src)?;
        let mut parts = Vec::new();
        for site in &sites {
            for test in site.path.iter().filter_map(|a| if let Atom::Holds { test, .. } = a { Some(test) } else { None }) {
                super::reached::parts(test, &mut parts);
            }
            for need in &site.needs {
                need_parts(need, &mut parts);
            }
        }
        let (mut lowered, mut found) = super::lower::lower_watching(&file, &parts)?;
        for item in &file.items {
            if let Item::Holon(def) = item {
                found.inputs.insert(def.name.text.clone(), def.inputs.iter().map(|p| p.name.text.clone()).collect());
            }
        }
        lowered.sites = sites;
        Ok((lowered, parts, found))
    })
}

/// A needed value's parts, and those of each part of a record or a list written in place, read
/// where the lowering made no step of the whole (`reached_runs`).
fn need_parts(need: &Expr, out: &mut Vec<Expr>) {
    let mut mine = Vec::new();
    super::reached::parts(need, &mut mine);
    for part in mine {
        if !out.contains(&part) {
            out.push(part.clone());
        }
        match &part.kind {
            ExprKind::Record { spread, fields } => {
                for e in spread.iter().map(|s| &**s).chain(fields.iter().map(|(_, e)| e)).filter(|e| !matches!(e.kind, ExprKind::Lambda { .. })) {
                    need_parts(e, out);
                }
            }
            ExprKind::List(xs) => xs.iter().for_each(|x| need_parts(x, out)),
            _ => {}
        }
    }
}

/// Read a `.holon.ts` text into the syntax tree the lowering reads.
pub fn parse(src: &str) -> R<File> {
    nesting::check(src)?;
    nesting::on_deep_stack(|| read(src))
}

/// [`parse`], for a text counted already, on a stack with room for it.
fn read(src: &str) -> R<File> {
    read_sites(src).map(|(file, _)| file)
}

/// [`read`], with each doing site of the text and what reaches it ([`super::reached`]).
fn read_sites(src: &str) -> R<(File, Vec<Site>)> {
    // R198: every line ends at `\n` once read, as the printer writes it. JavaScript reads `\r\n`
    // and a lone `\r` as one line's end, as `\n` is (ECMAScript's LineTerminatorSequence), and a
    // template's text turns both into `\n`; kept, a js() body held them, so a CRLF copy of a text was
    // another flow than its LF copy, and its steps written back (as `\n`) another again.
    let src: std::borrow::Cow<str> = if src.contains('\r') { std::borrow::Cow::Owned(src.replace("\r\n", "\n").replace('\r', "\n")) } else { std::borrow::Cow::Borrowed(src) };
    let src = &*src;
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, src, SourceType::ts()).parse();
    let lines = Lines::new(src);
    if let Some(e) = parsed.diagnostics.errors().next() {
        let at = e.labels.first().map(|l| l.offset()).unwrap_or(0);
        let pos = lines.pos(at);
        return Err(LowerError { span: Span { start: pos, end: pos }, message: e.message.to_string() });
    }
    Reader::new(src, lines).program(&parsed.program)
}

/// Each line's first byte, to turn oxc's byte offsets into the line and column (in characters) a
/// span carries.
struct Lines<'s> {
    src: &'s str,
    starts: Vec<usize>,
}

impl<'s> Lines<'s> {
    fn new(src: &'s str) -> Lines<'s> {
        let mut starts = vec![0];
        starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
        Lines { src, starts }
    }

    fn pos(&self, at: u32) -> Pos {
        let at = (at as usize).min(self.src.len());
        let line = self.starts.partition_point(|&s| s <= at) - 1;
        let col = self.src[self.starts[line]..at].chars().count();
        Pos { line: line as u32 + 1, col: col as u32 + 1 }
    }
}

fn fail<T>(span: Span, message: impl Into<String>) -> R<T> {
    Err(LowerError { span, message: message.into() })
}

/// What a name imported from `"holon"` is.
#[derive(Clone, Debug, PartialEq)]
enum Vocab {
    Flow,
    Route,
    Every,
    On,
    Action,
    Js,
    Respond,
    Status,
    Stripe,
    Event,
    Approval,
    /// A leaf (or template) called by its name: `sha256(text)`.
    Leaf(String),
}

/// What an imported name stands for in the flow.
#[derive(Clone, Debug, PartialEq)]
enum Noun {
    Secret(String),
    State,
    /// A collection, folder, database or channel, by its declared name, and which.
    Declared(&'static str, String),
    /// An outbound host: its requests, `gemini.post(path, …)`.
    Host(String),
    Now,
    Random,
    RandomBytes,
    /// Another flow's action: `flow:billing`'s `charge`.
    Action { flow: String, action: String },
    Vocab(Vocab),
}

/// What a name in a handler or function reads as.
#[derive(Clone, Debug)]
enum Local {
    /// A binding or a parameter, by the name the lowering knows it by.
    Bound(String),
    /// A `let`'s or a `var`'s name, by the name the lowering knows its value by now: `None`
    /// before it is given one.
    Var(Option<String>),
    /// A name that stands for an expression: a part of a destructured request, a clock's tick.
    Alias(Expr),
}

/// Which handler (or function) a block of statements is in.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Block {
    Route,
    Action,
    Every,
    File,
    Mail,
    Feed,
    Queue,
    /// A websocket's blocks: `open` answers as a route does, `message` with a value alone, as an
    /// action does, and `close` nobody.
    Open,
    Message,
    Close,
    Function,
}

/// The function `const`s and declarations at the top level, by name: graph holons, written
/// `async` or not, and js ones.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Def {
    Holon { r#async: bool },
    Js,
}

/// A condition the statement being read runs under (§5).
#[derive(Clone, Debug)]
enum Guard {
    /// An `if`'s or a case's condition.
    Branch(Expr),
    /// That a `return` before it, in the same list of statements, didn't answer.
    Live(Expr),
    /// In a `try` block, that no step of a line before it failed (`!has_value(failure)`, stage 3
    /// step 4c): what follows a failure isn't run.
    Arrived(Expr),
    /// `x`, in `if (x !== undefined) { … }`: what the writes and calls in it wait for.
    After(Expr),
}

/// What a handler's run received that is always there, as the text reads it: a read of a part
/// of it can't fail. The text's side of what the lowering knows on the graph (lower.rs
/// `always_there`, `templates::always_there`), so both count the same reads as able to fail.
#[derive(Clone, Default)]
struct There {
    /// The handler's parameter, by the name the tree reads it, where it is always there: a route's
    /// or a websocket block's request, a file, a mail, a feed's event, a queue's message.
    received: Option<String>,
    /// Whether it is a request: its params, query, headers and request are always there too.
    request: bool,
    /// Whether it is a route's request: its raw body is always there too, a text (empty or not).
    route: bool,
    /// The flows whose actions the text imports, by the name the tree reads them (lower.rs
    /// `call_noun`): `worker.touch`, a start's target, names the action, and is no read.
    flows: BTreeSet<String>,
}

impl There {
    /// Whether a read of a part of `base` can't fail: `base` is always there.
    fn holds(&self, base: &Expr) -> bool {
        let received = |b: &Expr| matches!(&b.kind, ExprKind::Name(n) if self.received.as_deref() == Some(n.as_str()));
        match &base.kind {
            ExprKind::Record { .. } | ExprKind::List(_) => true,
            // A value written in place (a `const` step): `"a,b".split(",")` (stage 3 step 8).
            ExprKind::Number { .. } | ExprKind::Duration { .. } | ExprKind::Text(_) | ExprKind::Bool(_) => true,
            // A text the text builds: `` `${a}`.padStart(8, "0") ``, `String(n).padStart(…)`.
            ExprKind::Interpolated(_) => true,
            ExprKind::Leaf { leaf, .. } => crate::templates::always_there(&crate::canvas::PlacedBody::Primitive, super::lower::alias(&leaf.text), "out"),
            ExprKind::Called { call, .. } => self.holds(call),
            ExprKind::Paren(inner) => self.holds(inner),
            ExprKind::Name(n) => received(base) || self.flows.contains(n),
            ExprKind::Field { base, name, .. } => {
                received(base) && ((self.request && matches!(name.text.as_str(), "request" | "params" | "query" | "headers")) || (self.route && name.text == "body"))
            }
            _ => false,
        }
    }

    /// Whether `x` is a read of a part that may fail: written with `.` or `[]`, off a value that
    /// may be missing or null (stage 3 step 4), or a method's read of what it is called on
    /// (`x.m()`, step 8). `a?.b` and `a?.m()` never fail.
    fn may_fail(&self, x: &Expr) -> bool {
        match &x.kind {
            ExprKind::Field { base, optional, .. } | ExprKind::Index { base, optional, .. } => !optional && !self.holds(base),
            ExprKind::Called { base, optional, built, .. } => !optional && !built && !self.holds(base),
            _ => false,
        }
    }
}

/// What a handler's or a function's body has read so far, beside its scopes.
#[derive(Default)]
struct Frame {
    /// The names bound so far, so that each new one is new.
    used: BTreeSet<String>,
    /// The parameters, by the text's names: each stays what it was passed.
    params: BTreeSet<String>,
    guards: Vec<Guard>,
    /// How many branches in.
    depth: usize,
    /// Each state key written, with what it holds by now: written once, where it is last settled.
    writes: Vec<(String, Expr, Span)>,
    /// The returns, in order.
    exits: Vec<Exit>,
    /// The collections and folders this run writes to: read after, refused (§12).
    written: BTreeSet<String>,
    /// The state keys written in an `if (x !== undefined)`, tied to `x`.
    tied: BTreeSet<String>,
    /// The bindings made for a condition or a subject, written back where read if read once.
    hidden: Vec<String>,
    /// Those of `hidden` made for an `if`'s test (`if_statement`).
    tests: HashSet<String>,
    /// Those of `hidden` made for a `switch`'s subject (`switch`).
    subjects: HashSet<String>,
    /// Those of `hidden` whose failure a `try` block tests ([`Reader::go_on_if_arrived`],
    /// `!has_value(failure)`): the failure is the steps' its value made, read where the test is
    /// bound, below the binding, so it stays bound where it is made. Written back where it is
    /// read (an `if`'s test, an operand bound first, [`Reader::operands_first`]), its steps were
    /// made below the test, which read none of them, and the lines held to it went on.
    failure_tested: HashSet<String>,
    /// Each call bound under a condition, by its binding's name, and what it is tied to if
    /// nothing reads it.
    guarded_calls: Vec<(String, Expr)>,
    /// The bindings another name, a record or a write holds too.
    shared: BTreeSet<String>,
    /// The bindings a method changed in place, read as the list it gave (`xs.sort()`), with
    /// the method: read after, refused, as JavaScript's would be the list changed.
    changed: BTreeMap<String, String>,
    /// The bindings that are a Date (`const d = new Date(x)`), each holding its time value: read
    /// only by a Date's methods, as JavaScript's is an object.
    dates: BTreeSet<String>,
    /// The bindings `Object.freeze`, `seal` or `preventExtensions` was given: a change in place,
    /// which would throw in JavaScript, is refused.
    frozen: BTreeSet<String>,
    /// Whether it is a route's: a route answers and is done, so it doesn't wait.
    route: bool,
    /// Whether it is a websocket block's: it runs and is done, so it doesn't wait.
    socket: bool,
    /// Whether it is a function's: a function computes, so it never waits.
    function: bool,
    /// The `try` blocks being read, innermost last (§8).
    trying: Vec<Trying>,
    /// Each line of a `try` block that may fail, innermost last: what follows it is a branch
    /// taken where what it made arrived, joined as an `if`'s is where its list ends ([`Arrival`]).
    arrivals: Vec<Arrival>,
    /// The bindings of a `throw`'s nothing: an answer of several outputs throws for each.
    throws: BTreeSet<String>,
    /// What the `++` and `--` written as values in the statement being read did, made before it
    /// ([`Self::flush_updates`]).
    updates: Updates,
    /// Why a `++` or `--` written as a value isn't taken where it is, innermost last: a part that
    /// may not run, a function written in place.
    no_updates: Vec<&'static str>,
    /// Whether the statement being read is one an action's body may wait in: `const x = await
    /// event(…)` (or `approval`), at the top of the body, reached on every path ([`Self::run`]).
    wait_here: bool,
    /// Past such a statement: the wait it is after ([`Waited`]). What is written after it is done
    /// once it is answered, as in TypeScript: each write, send, request, call and start is tied to
    /// what it gave, and so is the answer.
    waited: Option<Waited>,
    /// What the handler's run received, by the name the tree reads it: an action's input, which
    /// each wait's hold takes ([`Reader::waited_on`]).
    received: String,
    /// What the handler received that is always there ([`There`]).
    there: There,
    /// An action's body before its first wait: the returns read so far ([`Early`]).
    early: Early,
    /// What a run of this body began with: a handler's run ([`Atom::Entry`], when `None`), or a
    /// function's call ([`Atom::Entered`]) ([`Reader::reached_here`]).
    entry: Option<Atom>,
    /// What else reaches the statement being read beside `guards`, each with how many guards
    /// stood before it: the statements before it, an arm, an item, a wait answered.
    marks: Vec<(usize, Atom)>,
    /// Where this body's sites begin among the Reader's.
    sites: usize,
    /// Where the body is written: its sites are within it.
    body: Span,
}

/// What an action's body answers before its first wait, as read so far. The text writes those
/// returns one way alone, a row of `if (test) return value` (or `return`) right above the wait
/// (print.rs `early_answers`), so that the step view, explain and both editors show them as
/// written: any other shape is refused at the wait, naming that form ([`EARLY_ROW`]).
#[derive(Default)]
struct Early {
    /// The plain returns read so far, in a row.
    row: usize,
    /// The first statement there in a shape the text can't write, and why.
    broken: Option<(Span, &'static str)>,
    /// The state keys written above the first return: written again past the wait, refused, as
    /// the text can't show the value a run that returned keeps.
    written: Option<BTreeSet<String>>,
}

/// The latest wait of an action's body, past it.
#[derive(Clone)]
struct Waited {
    /// What the latest wait gave: its binding's name, as the tree reads it. What follows is tied
    /// to it and to the waits before it ([`Waited::tie`]).
    value: Expr,
    /// Where the statements after the wait begin.
    from: usize,
    /// The action's hold's name ([`Reader::waited_on`]).
    hold: String,
    /// What each wait so far gave, which the hold tests.
    waits: Vec<Expr>,
    /// The returns written before the first wait, which answer without it, and the conditions
    /// (each a return not taken) the first wait was read under: a later wait is read under those
    /// alone, with no return between the waits.
    exits: usize,
    guards: usize,
}

impl Waited {
    /// What follows the waits is tied to ([`Reader::waited`]): what the one wait gave, or the list
    /// of what each gave, in the order written.
    fn tie(&self) -> Expr {
        match self.waits.as_slice() {
            [one] => one.clone(),
            all => Expr { kind: ExprKind::List(all.to_vec()), span: self.value.span },
        }
    }
}

/// What the `++` and `--` written as values in a statement did: the bindings they made (the
/// value each read, a local's new version), and their writes to state and collections.
#[derive(Default)]
struct Updates {
    binds: Vec<Stmt>,
    writes: Vec<(Place, Expr, Span)>,
}

/// A line of a `try` block that may fail, as JavaScript's block goes on past it: the rest of its
/// list is read as the branch of an `if` on what it made arriving, with no else. Where the list
/// ends, each name and state key the rest changed holds the rest's value where it arrived and the
/// value it had at the line where it didn't, so the catch, and what follows the `try`, see the
/// last assignment reached (§6.5a), as JavaScript's do.
struct Arrival {
    /// Where the guard it holds stands among the frame's guards.
    guard: usize,
    /// That what the line made arrived: the guard's test.
    test: Expr,
    /// The names and the state keys as they were at the line.
    scopes: Vec<HashMap<String, Local>>,
    writes: Vec<(String, Expr, Span)>,
}

/// A `try` block being read: what it makes, each line of which the lines below it wait for (§8).
struct Trying {
    /// Each binding made in it.
    made: Vec<String>,
    /// The bindings the lines below wait for ([`Reader::go_on_if_arrived`]), each with its
    /// guard's place and test: an operand bound first holds its own line
    /// ([`Reader::operands_first`]), and is not held again while that guard holds. Where a
    /// branch's guards end, it is held again past the branch, as any binding in it is.
    held: BTreeMap<String, (usize, Expr)>,
    /// The failure of the lines held so far, the first that failed (`coalesce` of the one before
    /// and the latest line's), with the place of the guard on it: the lines below are held to
    /// that one value having none, each line's guard taking the place of the one above it while
    /// nothing else was held since. Why: one guard a line, each joined to the others, wrote a
    /// try of n lines that can fail as n conditions joined at each, n² steps in all and the nth
    /// line's `&&` past the reader's bound at about 40 lines; the running value is a step a line,
    /// and a test of one (stage 3 step 4c).
    so_far: Option<(usize, Expr)>,
}

/// A `return`, under the branches it is in.
#[derive(Clone, Debug)]
struct Exit {
    cond: Option<Expr>,
    kind: ExitKind,
    span: Span,
}

#[derive(Clone, Debug)]
enum ExitKind {
    One(Answer),
    /// A switch's returns: each case's patterns and its answer (`None` where it breaks), and the
    /// default's.
    Switch { subject: Expr, arms: Vec<(Vec<Expr>, Option<Answer>)>, default: Option<Answer> },
}

/// An object's fields, each with its key and where it is written.
type Fields = Vec<(String, Expr, Span)>;

/// A websocket's log levels by block (`message`), each with where it is written.
type SocketLevels = HashMap<String, (String, oxc_span::Span)>;

/// What a `return` answers.
#[derive(Clone, Debug)]
enum Answer {
    /// A route's.
    Response(Box<Response>),
    /// A function's or an action's; for a function, the binding it names (the text's name and
    /// the lowering's) or an object's fields.
    Value { value: Expr, name: Option<(String, String)>, fields: Option<Fields> },
    /// A clock's or a file handler's `return` alone.
    Nothing,
}

/// A route's answer, as one `respond` gives it.
#[derive(Clone, Debug)]
struct Response {
    body: Option<Expr>,
    status: Option<Expr>,
    missing: Option<Expr>,
    headers: Option<Expr>,
    stream: Option<Expr>,
    span: Span,
}

/// Whether a statement returns: never, always, or when its condition holds.
#[derive(Clone, Debug)]
enum Ret {
    Never,
    Always,
    When(Expr),
}

impl Ret {
    /// This statement's, then the next's: absent where this one's is, as the next isn't reached.
    fn or(self, next: Ret) -> Ret {
        match (self, next) {
            (Ret::Always, _) | (_, Ret::Always) => Ret::Always,
            (Ret::Never, r) | (r, Ret::Never) => r,
            (Ret::When(a), Ret::When(b)) => Ret::When(either(a, b)),
        }
    }
}

/// `a`, or else `b`, as two tests of whether a return was taken join: none where `a` has none,
/// as the run stops there and nothing after it runs (§6.4). `!(!a && !b)`, as `&&` and `!` keep a
/// test with no value as none, where `||` counts it as false, as JavaScript's does (stage 3), and
/// would run on past a return whose test had none.
fn either(a: Expr, b: Expr) -> Expr {
    let neither = binary(BinOp::And, no_case(&a), no_case(&b));
    let span = neither.span;
    Expr { kind: ExprKind::Not(Box::new(Expr { kind: ExprKind::Paren(Box::new(neither)), span })), span }
}

/// What picks among branches: an `if`'s condition, or a switch's subject and each case's
/// patterns.
enum Choice {
    If(Expr),
    Match(Expr, Vec<Vec<Expr>>),
}

/// What a branch leaves: its names, its state writes, whether it returned, how many returns it
/// made.
struct Path {
    scopes: Vec<HashMap<String, Local>>,
    writes: Vec<(String, Expr, Span)>,
    ret: Ret,
    exits: usize,
}

/// What an assignment writes.
enum Place {
    /// A `let`'s or a `var`'s name.
    Local(String, Span),
    /// `state.k`.
    State(String, Span),
    /// `notes[k]`: the collection or folder, its name's span, the key.
    Store(String, Span, Expr),
    /// A field or an item of a local: `order.total`, `counts[k]`.
    Member(String, Span, Vec<Seg>),
}

/// A step into a value: a field by name, or an item by key.
#[derive(Clone, Debug)]
enum Seg {
    Field(String, Span),
    Key(Expr),
}

/// How a name is given its value.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Decl {
    Const,
    Let,
    /// An assignment, a `var`'s included.
    Assign,
}

/// A change in place at the end of a path into a value.
enum Edit {
    Set(Expr),
    Remove(Seg),
}

/// An assignment's pattern: `[a, b] = [b, a]`, `({ total } = order)`.
enum TargetPattern {
    Name(String, Span),
    Default(Box<TargetPattern>, Expr),
    Record(Vec<(String, Span, TargetPattern)>, Span),
    List(Vec<Option<TargetPattern>>, Option<Box<TargetPattern>>, Span),
}

/// One case of a switch, the empty ones before it among its patterns.
struct Case<'a, 'b> {
    patterns: Vec<Expr>,
    default: bool,
    body: &'a [js::Statement<'b>],
    broke: bool,
    span: Span,
}

struct Reader<'s, 't> {
    src: &'s str,
    lines: Lines<'s>,
    imports: HashMap<String, Noun>,
    /// [`Self::read_nouns`], gathered once the imports are read.
    nouns_read: HashMap<String, &'static str>,
    headers: Vec<Header>,
    /// The state keys used, in order, each declared once.
    state_keys: BTreeSet<String>,
    defs: HashMap<String, Def>,
    /// Whether each function read so far has a step in it that can fail ([`Self::body_fails`]);
    /// one not read yet may.
    failing: HashMap<String, bool>,
    consts: HashMap<String, String>,
    /// The file's own actions (`export const payment = action(…)`), which a handler starts by
    /// calling one, `payment(x)`.
    actions: BTreeSet<String>,
    /// The top level's `type` aliases, each read as the type it names where it is used, and its
    /// interfaces, each a record.
    aliases: HashMap<String, &'t js::TSType<'t>>,
    interfaces: BTreeSet<String>,
    scopes: Vec<HashMap<String, Local>>,
    /// The body being read: its names, conditions, writes and returns.
    frame: Frame,
    /// Every name the text writes, so a name the reader makes is never one of them.
    taken: BTreeSet<String>,
    kind_seen: bool,
    /// Each doing site read so far, with what reaches it ([`super::reached`]): recorded only.
    sites: Vec<Site>,
    /// Where each `try` block with a catch is written ([`File::tries`]).
    tries: Vec<Span>,
    /// Each `try` without a catch that has a `finally` ([`File::finallies`]).
    finallies: Vec<(Span, Span)>,
}

impl<'s, 't> Reader<'s, 't> {
    fn new(src: &'s str, lines: Lines<'s>) -> Reader<'s, 't> {
        Reader {
            src,
            lines,
            imports: HashMap::new(),
            nouns_read: HashMap::new(),
            headers: Vec::new(),
            state_keys: BTreeSet::new(),
            defs: HashMap::new(),
            failing: HashMap::new(),
            consts: HashMap::new(),
            actions: BTreeSet::new(),
            aliases: HashMap::new(),
            interfaces: BTreeSet::new(),
            scopes: Vec::new(),
            frame: Frame::default(),
            taken: BTreeSet::new(),
            kind_seen: false,
            sites: Vec::new(),
            tries: Vec::new(),
            finallies: Vec::new(),
        }
    }

    fn span(&self, s: oxc_span::Span) -> Span {
        Span { start: self.lines.pos(s.start), end: self.lines.pos(s.end) }
    }

    fn text(&self, s: oxc_span::Span) -> &'s str {
        &self.src[s.start as usize..s.end as usize]
    }

    fn name(&self, text: &str, s: oxc_span::Span) -> Name {
        Name { text: text.to_string(), span: self.span(s) }
    }

    fn header(&mut self, kind: HeaderKind, span: Span) {
        if !self.headers.iter().any(|h| h.kind == kind) {
            self.headers.push(Header { kind, span });
        }
    }

    // ── the file ─────────────────────────────────────────────────────────────────────────────

    fn program(mut self, p: &'t js::Program<'t>) -> R<(File, Vec<Site>)> {
        self.no_key_twice(p)?;
        struct Words(BTreeSet<String>);
        impl<'a> Visit<'a> for Words {
            fn visit_binding_identifier(&mut self, id: &js::BindingIdentifier<'a>) {
                self.0.insert(id.name.to_string());
            }
            fn visit_identifier_reference(&mut self, id: &js::IdentifierReference<'a>) {
                self.0.insert(id.name.to_string());
            }
        }
        let mut words = Words(BTreeSet::new());
        words.visit_program(p);
        self.taken = words.0;
        // Imports first, wherever they are written, as ES hoists them; then the definitions,
        // which a handler may use before they appear; then the rest in order.
        for s in &p.body {
            if let js::Statement::ImportDeclaration(i) = s {
                self.import(i)?;
            }
        }
        self.nouns_read = self.gather_read_nouns();
        for s in &p.body {
            self.declare(s)?;
        }
        let mut items = Vec::new();
        for s in &p.body {
            if let Some(item) = self.item(s)? {
                if let Item::Holon(def) = &item {
                    let fails = self.body_fails(&def.body);
                    self.failing.insert(def.name.text.clone(), fails);
                }
                items.push(item);
            }
        }
        if !self.kind_seen {
            return fail(Span::default(), "a flow says what it is first: flow(\"name\", { deployment: { port: 8080 } }), after its imports");
        }
        let mut headers = self.headers;
        let at = headers.first().map(|h| h.span).unwrap_or_default();
        headers.extend(self.state_keys.iter().map(|k| Header { kind: HeaderKind::State(k.clone()), span: at }));
        Ok((File { headers, items, tries: self.tries, finallies: self.finallies }, self.sites))
    }

    /// A key written twice in one object, wherever an object is written (a flow's settings, a
    /// handler's options, a call's named inputs, a record the code builds, a document call's
    /// record, a websocket's blocks, a `js()` function's body), refused at the second, before
    /// anything else is read, as TypeScript refuses it (its error 1117).
    ///
    /// **Why:** JavaScript keeps the last silently, and a reader that took both ran what no line
    /// says: two `limits` on the flow line were both taken. One check over the whole text, not
    /// one per reader, so no reader can miss it.
    ///
    /// A key is known while reading when it is written: a name, a text, a number in any spelling
    /// (`1`, `"1"` and `0x1` are one key, as JavaScript's), or a computed key that is a literal or
    /// a top-level const's literal (`[K]`, `K` bound nowhere else). A getter and a setter of one
    /// key are a pair, as TypeScript takes them. A computed key from a value and what a spread
    /// brings are known only when the flow runs: the last wins there, as in JavaScript (`insert`,
    /// `merge`). Two cases TypeScript refuses are left to run as JavaScript: a local const as a
    /// computed key, and a field written before a spread that always has it (`{ a: 0, ...o }`),
    /// which needs the spread's type.
    fn no_key_twice(&self, p: &js::Program) -> R<()> {
        /// How a key is written: known, or a const's name to look up once the text is read.
        enum Key {
            Known(String),
            Const(String),
        }
        #[derive(Default)]
        struct Objects {
            /// Each object's keys, as written: the key, its kind, the property's span.
            objects: Vec<Vec<(Key, js::PropertyKind, oxc_span::Span)>>,
            /// How many times each name is bound in the text.
            bound: HashMap<String, usize>,
        }
        fn known(e: &js::Expression) -> Option<Key> {
            match e {
                js::Expression::ParenthesizedExpression(p) => known(&p.expression),
                js::Expression::StringLiteral(s) => Some(Key::Known(s.value.to_string())),
                js::Expression::NumericLiteral(n) => Some(Key::Known(number_text(n))),
                js::Expression::TemplateLiteral(t) if t.expressions.is_empty() => t.quasis.first().and_then(|q| q.value.cooked.as_ref()).map(|c| Key::Known(c.to_string())),
                js::Expression::Identifier(i) => Some(Key::Const(i.name.to_string())),
                _ => None,
            }
        }
        impl<'a> Visit<'a> for Objects {
            fn visit_binding_identifier(&mut self, id: &js::BindingIdentifier<'a>) {
                *self.bound.entry(id.name.to_string()).or_default() += 1;
            }
            fn visit_object_expression(&mut self, o: &js::ObjectExpression<'a>) {
                let mut keys = Vec::new();
                for p in &o.properties {
                    let js::ObjectPropertyKind::ObjectProperty(p) = p else { continue };
                    let key = match &p.key {
                        _ if p.computed => p.key.as_expression().and_then(known),
                        js::PropertyKey::StaticIdentifier(i) => Some(Key::Known(i.name.to_string())),
                        js::PropertyKey::StringLiteral(s) => Some(Key::Known(s.value.to_string())),
                        js::PropertyKey::NumericLiteral(n) => Some(Key::Known(number_text(n))),
                        _ => None,
                    };
                    if let Some(key) = key {
                        keys.push((key, p.kind, p.span));
                    }
                }
                self.objects.push(keys);
                oxc_ast_visit::walk::walk_object_expression(self, o);
            }
        }
        // The top level's consts that are a text or a number, by name.
        let mut consts: HashMap<String, String> = HashMap::new();
        for s in &p.body {
            let v = match s {
                js::Statement::VariableDeclaration(v) => v,
                js::Statement::ExportDeclaration(e) => match &e.declaration {
                    js::Declaration::VariableDeclaration(v) => v,
                    _ => continue,
                },
                _ => continue,
            };
            if v.kind != js::VariableDeclarationKind::Const {
                continue;
            }
            for d in &v.declarations {
                if let (js::BindingPattern::BindingIdentifier(id), Some(Key::Known(k))) = (&d.id, d.init.as_ref().and_then(known)) {
                    consts.insert(id.name.to_string(), k);
                }
            }
        }
        let mut found = Objects::default();
        found.visit_program(p);
        // The second of each key written twice, the first in the text of them all.
        let mut twice: Option<(oxc_span::Span, oxc_span::Span, String)> = None;
        for keys in &found.objects {
            let mut seen: HashMap<&str, Vec<(js::PropertyKind, oxc_span::Span)>> = HashMap::new();
            for (key, kind, span) in keys {
                let key = match key {
                    Key::Known(k) => k.as_str(),
                    Key::Const(name) if found.bound.get(name) == Some(&1) => match consts.get(name) {
                        Some(k) => k.as_str(),
                        None => continue,
                    },
                    Key::Const(_) => continue,
                };
                let before = seen.entry(key).or_default();
                // A getter and a setter of one key are one property's two halves.
                let pair = |a: &js::PropertyKind, b: &js::PropertyKind| matches!((a, b), (js::PropertyKind::Get, js::PropertyKind::Set) | (js::PropertyKind::Set, js::PropertyKind::Get));
                if let Some((_, first)) = before.iter().find(|(k, _)| !pair(k, kind)) {
                    if twice.as_ref().is_none_or(|(at, _, _)| span.start < at.start) {
                        twice = Some((*span, *first, key.to_string()));
                    }
                    break;
                }
                before.push((*kind, *span));
            }
        }
        let Some((at, first, key)) = twice else { return Ok(()) };
        let (here, there) = (self.span(at), self.span(first));
        fail(here, key_twice(&key, there.start.line, here.start.line))
    }

    fn import(&mut self, i: &js::ImportDeclaration) -> R<()> {
        let source = i.source.value.as_str();
        let at = self.span(i.span);
        if i.import_kind.is_type() {
            return Ok(());
        }
        let optional = match &i.with_clause {
            None => false,
            Some(w) => {
                let mut optional = false;
                for a in &w.with_entries {
                    let key = match &a.key {
                        js::ImportAttributeKey::Identifier(k) => k.name.as_str(),
                        js::ImportAttributeKey::StringLiteral(k) => k.value.as_str(),
                    };
                    match (key, a.value.value.as_str()) {
                        ("optional", "true") => optional = true,
                        ("optional", "false") => {}
                        _ => return fail(self.span(a.span), "an import takes one attribute, with { optional: \"true\" }, for what the flow can run without"),
                    }
                }
                optional
            }
        };
        let specifiers = i.specifiers.as_ref().map(|v| v.as_slice()).unwrap_or(&[]);
        let default = || specifiers.iter().find_map(|s| if let js::ImportDeclarationSpecifier::ImportDefaultSpecifier(d) = s { Some(d) } else { None });
        let named = || specifiers.iter().filter_map(|s| if let js::ImportDeclarationSpecifier::ImportSpecifier(n) = s { Some(n) } else { None });
        let imported = |n: &js::ImportSpecifier| match &n.imported {
            js::ModuleExportName::IdentifierName(i) => i.name.to_string(),
            js::ModuleExportName::IdentifierReference(i) => i.name.to_string(),
            js::ModuleExportName::StringLiteral(s) => s.value.to_string(),
        };
        if specifiers.iter().any(|s| matches!(s, js::ImportDeclarationSpecifier::ImportNamespaceSpecifier(_))) {
            return fail(at, "import the names one by one: import { route } from \"holon\"");
        }
        let one = |what: &str, example: &str| -> R<String> {
            match (default(), specifiers.len()) {
                (Some(d), 1) => Ok(d.local.name.to_string()),
                _ => fail(at, format!("{what} is imported by a name of its own: {example}")),
            }
        };
        let (kind, rest) = source.split_once(':').unwrap_or((source, ""));
        if optional && kind != "secret" {
            return fail(at, "only a secret is imported as optional, for now");
        }
        match (kind, rest) {
            ("holon", "") => {
                for n in named() {
                    let what = imported(n);
                    let vocab = match what.as_str() {
                        "flow" => Vocab::Flow,
                        "route" => Vocab::Route,
                        "every" => Vocab::Every,
                        "on" => Vocab::On,
                        "action" => Vocab::Action,
                        "js" => Vocab::Js,
                        "respond" => Vocab::Respond,
                        "status" => Vocab::Status,
                        "stripe" => Vocab::Stripe,
                        "event" => Vocab::Event,
                        "approval" => Vocab::Approval,
                        "start" => return fail(self.span(n.span), START_IS_A_CALL),
                        "tour" | "component" => return fail(self.span(n.span), format!("{what} comes with tours and components, not yet")),
                        leaf if interface_of(alias(leaf)).is_some() || templates::is_template(leaf) => Vocab::Leaf(leaf.to_string()),
                        other => return fail(self.span(n.span), format!("\"holon\" has no \"{other}\": its vocabulary (flow, route, every, on, action, js, respond, status, stripe, event, approval) and its leaves")),
                    };
                    self.bind_import(&n.local, Noun::Vocab(vocab))?;
                }
                if default().is_some() {
                    return fail(at, "import what you use from \"holon\" by name: import { flow, route } from \"holon\"");
                }
            }
            ("secret", name) if is_word(name) => {
                let local = one("a secret", "import key from \"secret:api_key\"")?;
                self.header(if optional { HeaderKind::Optional(Consent::Secret(name.into())) } else { HeaderKind::Secret(name.into()) }, at);
                self.imports.insert(local, Noun::Secret(name.into()));
            }
            ("state", "") => {
                let local = one("the state", "import state from \"state\"")?;
                self.imports.insert(local, Noun::State);
            }
            (k @ ("collection" | "folder" | "database" | "channel" | "mail" | "feed" | "queue"), name) if is_word(name) => {
                let local = one(&format!("a {k}"), &format!("import {name} from \"{k}:{name}\""))?;
                let (word, header): (&'static str, HeaderKind) = match k {
                    "collection" => ("collection", HeaderKind::Collection(name.into())),
                    "folder" => ("folder", HeaderKind::Folder(name.into())),
                    "database" => ("database", HeaderKind::Database(name.into())),
                    "channel" => ("channel", HeaderKind::Channel(name.into())),
                    "mail" => ("mail", HeaderKind::Mail(name.into())),
                    "feed" => ("feed", HeaderKind::Feed(name.into())),
                    _ => ("queue", HeaderKind::Queue(name.into())),
                };
                if local != name {
                    return fail(at, format!("a {k} is imported under its own name, for now: import {name} from \"{k}:{name}\""));
                }
                self.header(header, at);
                self.imports.insert(local, Noun::Declared(word, name.into()));
            }
            ("host", host) if !host.is_empty() => {
                let local = one("a host", "import api from \"host:api.example.com\"")?;
                // Called over HTTPS, written bare or `https://`; over plain HTTP, written
                // `http://`, which the flow then needs (docs/L4s/one-deploy-plan.md §3.1).
                let address = host.strip_prefix("https://").unwrap_or(host);
                self.imports.insert(local, Noun::Host(address.into()));
            }
            ("holon", "clock") | ("holon", "random") => {
                for n in named() {
                    let noun = match (rest, imported(n).as_str()) {
                        ("clock", "now") => Noun::Now,
                        ("random", "random") => Noun::Random,
                        ("random", "random_bytes") => Noun::RandomBytes,
                        (_, other) => return fail(self.span(n.span), format!("\"holon:{rest}\" has no \"{other}\": import {{ {} }} from \"holon:{rest}\"", if rest == "clock" { "now" } else { "random, random_bytes" })),
                    };
                    self.bind_import(&n.local, noun)?;
                }
            }
            ("flow", slug) if !slug.is_empty() => {
                self.header(HeaderKind::Calls(slug.into()), at);
                for n in named() {
                    self.bind_import(&n.local, Noun::Action { flow: slug.into(), action: imported(n) })?;
                }
            }
            _ => {
                return fail(
                    self.span(i.source.span),
                    format!("\"{source}\" isn't something a flow imports: \"holon\", \"secret:NAME\", \"state\", \"collection:NAME\", \"folder:NAME\", \"database:NAME\", \"channel:NAME\", \"mail:NAME\", \"feed:NAME\", \"queue:NAME\", \"host:HOST\", \"holon:clock\", \"holon:random\" or \"flow:SLUG\""),
                );
            }
        }
        Ok(())
    }

    fn bind_import(&mut self, local: &js::BindingIdentifier, noun: Noun) -> R<()> {
        if self.imports.insert(local.name.to_string(), noun).is_some() {
            return fail(self.span(local.span), format!("\"{}\" is imported twice", local.name));
        }
        Ok(())
    }

    /// The names the top level defines, before any is read: functions, js holons, literal consts
    /// and types.
    fn declare(&mut self, s: &'t js::Statement<'t>) -> R<()> {
        match s {
            js::Statement::FunctionDeclaration(f) => {
                if let Some(id) = &f.id {
                    self.define(id.name.as_str(), Def::Holon { r#async: f.r#async }, id.span)?;
                }
            }
            js::Statement::VariableDeclaration(v) => {
                for d in &v.declarations {
                    let (js::BindingPattern::BindingIdentifier(id), Some(init)) = (&d.id, &d.init) else { continue };
                    match self.unwrap(init) {
                        js::Expression::ArrowFunctionExpression(a) => self.define(id.name.as_str(), Def::Holon { r#async: a.r#async }, id.span)?,
                        js::Expression::FunctionExpression(f) => self.define(id.name.as_str(), Def::Holon { r#async: f.r#async }, id.span)?,
                        js::Expression::CallExpression(c) if self.vocab_of(&c.callee) == Some(Vocab::Js) => self.define(id.name.as_str(), Def::Js, id.span)?,
                        _ => {}
                    }
                }
            }
            // An action, which a handler may start before it is written.
            js::Statement::ExportDeclaration(e) => {
                if let js::Declaration::VariableDeclaration(v) = &e.declaration {
                    for d in &v.declarations {
                        if let (js::BindingPattern::BindingIdentifier(id), Some(init)) = (&d.id, &d.init)
                            && let js::Expression::CallExpression(c) = self.unwrap(init)
                            && self.vocab_of(&c.callee) == Some(Vocab::Action)
                        {
                            self.actions.insert(id.name.to_string());
                        }
                    }
                }
            }
            js::Statement::TSTypeAliasDeclaration(t) => {
                if t.type_parameters.is_some() {
                    return fail(self.span(t.span), "a type parameter is refused for now (the note's fork 19): name the type it stands for");
                }
                if self.aliases.insert(t.id.name.to_string(), &t.type_annotation).is_some() || self.interfaces.contains(t.id.name.as_str()) {
                    return fail(self.span(t.id.span), format!("the type {} is declared twice", t.id.name));
                }
            }
            js::Statement::TSInterfaceDeclaration(t) => {
                let fresh = self.interfaces.insert(t.id.name.to_string()) && !self.aliases.contains_key(t.id.name.as_str());
                if !fresh {
                    return fail(self.span(t.id.span), format!("the type {} is declared twice", t.id.name));
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn define(&mut self, name: &str, def: Def, s: oxc_span::Span) -> R<()> {
        if self.imports.contains_key(name) || self.defs.insert(name.to_string(), def).is_some() {
            return fail(self.span(s), format!("\"{name}\" is defined twice"));
        }
        Ok(())
    }

    fn item(&mut self, s: &js::Statement) -> R<Option<Item>> {
        let at = self.span(s.span());
        match s {
            js::Statement::ImportDeclaration(_) | js::Statement::TSTypeAliasDeclaration(_) | js::Statement::TSInterfaceDeclaration(_) | js::Statement::EmptyStatement(_) => Ok(None),
            js::Statement::ExpressionStatement(e) => self.top_call(&e.expression),
            js::Statement::FunctionDeclaration(f) => {
                let id = f.id.as_ref().expect("a declared function has a name");
                Ok(Some(Item::Holon(self.function(id.name.as_str(), id.span, f)?)))
            }
            js::Statement::VariableDeclaration(v) => {
                if v.kind != js::VariableDeclarationKind::Const || v.declarations.len() != 1 {
                    return fail(at, "the top level holds one const per line: const limit = 50");
                }
                let d = &v.declarations[0];
                let js::BindingPattern::BindingIdentifier(id) = &d.id else {
                    return fail(at, "the top level binds a name: const limit = 50");
                };
                let Some(init) = &d.init else { return fail(at, "a const needs a value") };
                let name = id.name.as_str();
                match self.unwrap(init) {
                    js::Expression::ArrowFunctionExpression(a) => Ok(Some(Item::Holon(self.arrow_holon(name, id.span, a)?))),
                    js::Expression::FunctionExpression(f) => Ok(Some(Item::Holon(self.function(name, id.span, f)?))),
                    js::Expression::CallExpression(c) if self.vocab_of(&c.callee) == Some(Vocab::Js) => Ok(Some(Item::Js(self.js_holon(name, id.span, c)?))),
                    other => {
                        let value = self.literal(other).ok_or(()).or_else(|_| fail(self.span(other.span()), "the top level binds only literals (const limit = 50): put the rest in a handler, or in a function"))?;
                        let text = self.text(other.span()).to_string();
                        self.consts.insert(name.to_string(), text);
                        let stmt = Stmt { kind: StmtKind::Bind { name: self.name(name, id.span), value }, span: at, after: None };
                        Ok(Some(Item::Stmt(stmt)))
                    }
                }
            }
            js::Statement::ExportNamedDeclaration(_) | js::Statement::ExportDeclaration(_) => self.export(s).map(Some),
            _ => fail(at, "the top level holds imports, the flow(…) line, handlers, functions and consts of literals: move this into a handler"),
        }
    }

    /// `export const approve = action((input) => …, { log })`.
    fn export(&mut self, s: &js::Statement) -> R<Item> {
        let at = self.span(s.span());
        let js::Statement::ExportDeclaration(e) = s else {
            return fail(at, "an export is an action: export const approve = action((input) => …)");
        };
        let js::Declaration::VariableDeclaration(v) = &e.declaration else {
            return fail(at, "an action is a const: export const approve = action((input) => …), not an exported function");
        };
        let [d] = v.declarations.as_slice() else { return fail(at, "one action per export") };
        let (js::BindingPattern::BindingIdentifier(id), Some(init)) = (&d.id, &d.init) else {
            return fail(at, "an action is named by its const: export const approve = action(…)");
        };
        let js::Expression::CallExpression(c) = self.unwrap(init) else {
            return fail(at, "only actions are exported: export const approve = action((input) => …)");
        };
        if self.vocab_of(&c.callee) != Some(Vocab::Action) || v.kind != js::VariableDeclarationKind::Const {
            return fail(at, "only actions are exported: export const approve = action((input) => …)");
        }
        let (handler, options) = self.handler_args(c, 0, "action((input) => …, { log })")?;
        let log = self.options(options, &["log"])?.remove("log").map(|(v, s)| self.name(&v, s));
        let input = self.handler_param(handler, Block::Action, "input")?;
        let body = self.handler_body(handler, Block::Action, &input)?;
        let head = self.span(c.span);
        Ok(Item::Action(ActionDef { name: self.name(id.name.as_str(), id.span), input: self.name(&input, handler.span()), head, log, body, span: at }))
    }

    /// A call at the top level: the kind statement, or a handler.
    fn top_call(&mut self, e: &js::Expression) -> R<Option<Item>> {
        let at = self.span(e.span());
        let js::Expression::CallExpression(c) = self.unwrap(e) else {
            return fail(at, "the top level holds imports, the flow(…) line, handlers, functions and consts of literals: move this into a handler");
        };
        match &c.callee {
            js::Expression::Identifier(i) if self.vocab(i.name.as_str()) == Some(Vocab::Flow) => {
                // The kind statement is headers, not an item.
                self.kind(c)?;
                Ok(None)
            }
            js::Expression::Identifier(i) if self.vocab(i.name.as_str()) == Some(Vocab::Every) => self.every(c).map(|e| Some(Item::Every(e))),
            js::Expression::StaticMemberExpression(m) => match (&m.object, m.property.name.as_str()) {
                (js::Expression::Identifier(r), "websocket") if self.vocab(r.name.as_str()) == Some(Vocab::Route) => self.websocket(c).map(|w| Some(Item::WebSocket(w))),
                (js::Expression::Identifier(r), method) if self.vocab(r.name.as_str()) == Some(Vocab::Route) => self.route(c, method, m.property.span).map(|r| Some(Item::Route(r))),
                (js::Expression::StaticMemberExpression(f), on) if f.property.name == "file" && matches!(&f.object, js::Expression::Identifier(o) if self.vocab(o.name.as_str()) == Some(Vocab::On)) => {
                    self.on_file(c, on, m.property.span).map(|o| Some(Item::OnFile(o)))
                }
                (js::Expression::Identifier(o), "mail") if self.vocab(o.name.as_str()) == Some(Vocab::On) => self.on_mail(c).map(|o| Some(Item::OnMail(o))),
                (js::Expression::Identifier(o), "feed") if self.vocab(o.name.as_str()) == Some(Vocab::On) => self.on_feed(c).map(|o| Some(Item::OnFeed(o))),
                (js::Expression::Identifier(o), "queue") if self.vocab(o.name.as_str()) == Some(Vocab::On) => self.on_queue(c).map(|o| Some(Item::OnQueue(o))),
                _ => fail(at, "a handler is route.get(…), route.websocket(…), every(…), on.file.created(…), on.mail(…), on.feed(…), on.queue(…) or an exported action(…)"),
            },
            js::Expression::Identifier(i) if self.vocab(i.name.as_str()) == Some(Vocab::Action) => fail(at, "an action is exported, as nothing else could reach it: export const approve = action(…)"),
            _ => fail(at, "the top level holds imports, the flow(…) line, handlers, functions and consts of literals: move this into a handler"),
        }
    }

    /// `flow("chess", { deployment, taint, never_keep, tags })`: the flow's name and settings; `port`,
    /// `keep`, `browsers` and `limits` are taken beside them until the samples are rewritten into
    /// `deployment`, never with it.
    fn kind(&mut self, c: &js::CallExpression) -> R<()> {
        let at = self.span(c.span);
        if std::mem::replace(&mut self.kind_seen, true) {
            return fail(at, "flow(…) is written once");
        }
        let args: Vec<&js::Expression> = c.arguments.iter().filter_map(|a| a.as_expression()).collect();
        if args.len() != c.arguments.len() || args.is_empty() || args.len() > 2 {
            return fail(at, "flow takes its name, then its settings: flow(\"name\", { deployment: { port: 8080 } })");
        }
        let js::Expression::StringLiteral(name) = self.unwrap(args[0]) else {
            return fail(self.span(args[0].span()), "the flow's name is written in quotes: flow(\"name\")");
        };
        self.header(HeaderKind::Flow(name.value.to_string()), at);
        let Some(settings) = args.get(1) else { return Ok(()) };
        let js::Expression::ObjectExpression(o) = self.unwrap(settings) else {
            return fail(self.span(settings.span()), "a flow's settings are an object: { deployment: { port: 8080 } }");
        };
        // The keys it taints and those it never keeps, each with its place: one in both is said there.
        let mut tainted: Vec<(String, Span)> = Vec::new();
        let mut never_kept: Vec<(String, Span)> = Vec::new();
        let fields = self.fields(o)?;
        for (key, value, span) in fields.iter().cloned() {
            match key.as_str() {
                // Refused after the rest is checked (below): the line it gives keeps the rest.
                k if OLD_FLOW_KEYS.contains(&k) => {}
                "deployment" => {
                    let d = self.deployment(value)?;
                    self.header(HeaderKind::Deployment(Box::new(d)), span);
                }
                "taint" | "never_keep" => {
                    let never = key == "never_keep";
                    let shape = if never { "never_keep lists keys in quotes: never_keep: [\"cvc\", \"pin\"]" } else { "taint lists keys in quotes: taint: [\"x-api-key\", \"number\"]" };
                    let js::Expression::ArrayExpression(a) = self.unwrap(value) else {
                        return fail(self.span(value.span()), shape);
                    };
                    let mut keys: Vec<(String, Span)> = Vec::new();
                    for item in &a.elements {
                        match item.as_expression().map(|e| self.unwrap(e)) {
                            Some(js::Expression::StringLiteral(k)) if keys.iter().any(|(seen, _)| *seen == k.value.as_str()) => {
                                return fail(self.span(k.span), format!("\"{}\" is {} once", k.value, if never { "listed" } else { "tainted" }));
                            }
                            Some(js::Expression::StringLiteral(k)) if is_taint_key(&k.value) => keys.push((k.value.to_string(), self.span(k.span))),
                            Some(js::Expression::StringLiteral(k)) => return fail(self.span(k.span), format!("\"{}\" isn't a key: a name of up to 128 characters, no spaces", k.value)),
                            _ => return fail(self.span(item.span()), shape),
                        }
                    }
                    let named = keys.iter().map(|(k, _)| k.clone()).collect();
                    if never {
                        self.header(HeaderKind::NeverKeep(named), span);
                        never_kept = keys;
                    } else {
                        self.header(HeaderKind::Taint(named), span);
                        tainted = keys;
                    }
                }
                "tags" => {
                    let shape = "tags are in quotes: tags: [\"payments\"]";
                    let js::Expression::ArrayExpression(a) = self.unwrap(value) else {
                        return fail(self.span(value.span()), shape);
                    };
                    let mut tags: Vec<String> = Vec::new();
                    for item in &a.elements {
                        match item.as_expression().map(|e| self.unwrap(e)) {
                            Some(js::Expression::StringLiteral(t)) if tags.iter().any(|seen| *seen == t.value.as_str()) => return fail(self.span(t.span), format!("\"{}\" is tagged once", t.value)),
                            Some(js::Expression::StringLiteral(t)) if is_tag(&t.value) => tags.push(t.value.to_string()),
                            Some(js::Expression::StringLiteral(t)) => return fail(self.span(t.span), format!("\"{}\" isn't a tag: lowercase letters, digits and -, up to 40 of them", t.value)),
                            _ => return fail(self.span(item.span()), shape),
                        }
                    }
                    tags.sort();
                    self.header(HeaderKind::Tags(tags), span);
                }
                other => return fail(span, format!("a flow's settings are deployment, taint, never_keep and tags, not \"{other}\"")),
            }
        }
        // A key it never keeps is kept out of its records already, and more strictly: said where
        // it is tainted, the one to take out.
        if let Some((key, at)) = tainted.iter().find(|(k, _)| never_kept.iter().any(|(n, _)| n == k)) {
            return fail(*at, format!("\"{key}\" is never kept, so it needn't be tainted too"));
        }
        // The deployment's values are said in its block (docs/L4s/one-deploy-plan.md §3.2): the keys
        // written beside it before are refused, at the first, with the settings to write instead,
        // once every other setting of the line is taken, so the line it gives is taken as it is.
        if let Some((_, _, span)) = fields.iter().find(|(k, _, _)| OLD_FLOW_KEYS.contains(&k.as_str())) {
            return fail(*span, self.old_keys_moved(&fields)?);
        }
        Ok(())
    }

    /// Why a flow line's old keys (`OLD_FLOW_KEYS`) are refused, in one sentence for them all: the
    /// cause, then its settings as they are written now, the person's own values moved into the
    /// deployment block (one it already has, if it has one) as `holon fmt` writes it, and every
    /// other setting of the line kept, so the line given is taken as it is and reads as the same
    /// settings.
    fn old_keys_moved(&self, fields: &[(String, &js::Expression, Span)]) -> R<String> {
        use crate::deployment::{self as dep, Origins};
        let old: Vec<&str> = fields.iter().map(|(k, _, _)| k.as_str()).filter(|k| OLD_FLOW_KEYS.contains(k)).collect();
        let block = fields.iter().find(|(k, _, _)| k == "deployment");
        let mut d = match block {
            Some((_, value, _)) => self.deployment(value)?,
            None => dep::Deployment::default(),
        };
        // The old keys, read as the block reads its own; a limit then in the largest unit its values
        // are whole in, as `holon fmt` writes a block of defaults.
        let moved: Vec<(String, &js::Expression, Span)> = fields.iter().filter(|(k, _, _)| OLD_FLOW_KEYS.contains(&k.as_str()) && k != "browsers").cloned().collect();
        let mut m = self.deployment_fields(moved)?;
        for (limit, s) in m.limits.iter_mut() {
            if s.unit.is_none()
                && let Some(n) = s.default.or(s.min)
                && let Some(unit) = dep::fitting_unit(limit, n)
                && [s.default, s.min].into_iter().flatten().all(|v| dep::from_server(limit, Some(unit), v).is_some())
            {
                s.unit = Some(unit.to_string());
            }
        }
        // A value both inside the block and beside it can't be moved without losing one: the
        // person keeps the one they mean, as with any key written twice.
        let at = |key: &str| fields.iter().find(|(k, _, _)| k == key).map(|f| f.2).unwrap_or_default();
        // The settings an object beside the block holds (keep's, limits'), each with its place.
        let beside = |key: &str| {
            fields
                .iter()
                .find(|(k, _, _)| k == key)
                .and_then(|(_, v, _)| match self.unwrap(v) {
                    js::Expression::ObjectExpression(o) => self.fields(o).ok(),
                    _ => None,
                })
                .unwrap_or_default()
        };
        if let Some(p) = m.port {
            if d.port.is_some() {
                return fail(at("port"), "key \"port\" is written twice, inside deployment and beside it: keep the one you mean");
            }
            d.port = Some(p);
        }
        // keep's runs and days are two settings, as two limits are: each is moved on its own, and
        // only one written on both sides is refused, at the one beside.
        if let Some(k) = m.keep {
            let inside = d.keep.get_or_insert_with(Default::default);
            for (name, moved, slot) in [("runs", k.runs, &mut inside.runs), ("days", k.days, &mut inside.days)] {
                let Some(moved) = moved else { continue };
                if slot.is_some() {
                    let span = beside("keep").into_iter().find(|(n, _, _)| n == name).map(|f| f.2).unwrap_or_else(|| at("keep"));
                    return fail(span, format!("keep's {name} inside deployment and beside it are one setting: keep the one you mean"));
                }
                *slot = Some(moved);
            }
        }
        for (limit, s) in m.limits {
            if let Some(inside) = d.limits.get(&limit) {
                // Named as the person wrote each, at the one beside it.
                let inside = dep::written_name(&limit, inside.unit.as_deref());
                let (name, span) = beside("limits")
                    .into_iter()
                    .find(|(name, _, _)| dep::read_name(name).is_some_and(|(l, _)| l == limit))
                    .map(|(name, _, span)| (name, span))
                    .unwrap_or_else(|| (limit.clone(), at("limits")));
                return fail(span, format!("{inside} inside deployment and {name} beside it are one limit: keep the one you mean"));
            }
            d.limits.insert(limit, s);
        }
        if let Some((_, value, span)) = fields.iter().find(|(k, _, _)| k == "browsers") {
            if d.allowed_origins.is_some() {
                return fail(*span, "browsers is allowed_origins now, and the deployment block has allowed_origins already: keep the one you mean");
            }
            let origins = match self.unwrap(value) {
                js::Expression::StringLiteral(l) => l.value.split(|c: char| c == ',' || c.is_whitespace()).filter(|o| !o.is_empty()).map(str::to_string).collect(),
                js::Expression::ArrayExpression(a) => a
                    .elements
                    .iter()
                    .map(|item| match item.as_expression().map(|e| self.unwrap(e)) {
                        Some(js::Expression::StringLiteral(o)) => Ok(o.value.to_string()),
                        _ => fail(self.span(item.span()), "an origin is written in quotes: \"https://app.example\""),
                    })
                    .collect::<R<Vec<String>>>()?,
                _ => return fail(*span, "browsers are origins in quotes: browsers: [\"https://app.example\"]"),
            };
            d.allowed_origins = Some(Origins { default: origins, reason: None });
        }
        // The line's other settings as written, in the order `holon fmt` writes them.
        let mut kept = vec![format!("deployment: {}", d.text())];
        let rank = |k: &str| ["tags", "taint", "never_keep"].iter().position(|x| *x == k).unwrap_or(3);
        let mut rest: Vec<&(String, &js::Expression, Span)> = fields.iter().filter(|(k, _, _)| k != "deployment" && !OLD_FLOW_KEYS.contains(&k.as_str())).collect();
        rest.sort_by_key(|(k, _, _)| rank(k));
        kept.extend(rest.iter().map(|(k, v, _)| format!("{k}: {}", self.text(v.span()))));
        let settings = format!("{{ {} }}", kept.join(", "));
        let named: Vec<&str> = old.iter().copied().filter(|k| *k != "browsers").collect();
        let browsers = old.contains(&"browsers");
        let names = match named.as_slice() {
            [] => String::new(),
            [one] => one.to_string(),
            [init @ .., last] => format!("{} and {last}", init.join(", ")),
        };
        let go = if named == ["port"] || named == ["keep"] { "goes" } else { "go" };
        Ok(match (named.is_empty(), browsers, block.is_some()) {
            (true, _, false) => format!("browsers is now allowed_origins, inside deployment: write {settings}"),
            (true, _, true) => format!("browsers is now allowed_origins, inside the deployment block this line already has: write {settings}"),
            (false, false, false) => format!("{names} now {go} inside deployment: write {settings}"),
            (false, false, true) => format!("{names} {go} inside the deployment block this line already has: write {settings}"),
            (false, true, false) => format!("{names} now {go} inside deployment, and browsers is now allowed_origins there: write {settings}"),
            (false, true, true) => format!("{names} {go} inside the deployment block this line already has, and browsers is now allowed_origins there: write {settings}"),
        })
    }

    /// `deployment: { port, keep, limits, allowed_origins }` (deployment.rs): each value a default,
    /// or `{ default, min, reason }`, a limit under a name that ends in its unit.
    fn deployment(&self, value: &js::Expression) -> R<crate::deployment::Deployment> {
        let js::Expression::ObjectExpression(o) = self.unwrap(value) else {
            return fail(self.span(value.span()), "deployment is an object: deployment: { port: 8080 }");
        };
        self.deployment_fields(self.fields(o)?)
    }

    /// A deployment block from its fields (`deployment`), or the old keys of a flow line read as one.
    fn deployment_fields(&self, fields: Vec<(String, &js::Expression, Span)>) -> R<crate::deployment::Deployment> {
        use crate::deployment::{self as dep, Deployment, Keep, Origins};
        let mut d = Deployment::default();
        for (key, value, span) in fields {
            match key.as_str() {
                "port" => {
                    let s = self.setting(value, "port", false, None)?;
                    if s.default.is_some_and(|p| !(1..=65535).contains(&p)) {
                        return fail(self.span(value.span()), "a port is from 1 to 65535");
                    }
                    d.port = Some(s);
                }
                "keep" => {
                    let js::Expression::ObjectExpression(k) = self.unwrap(value) else {
                        return fail(self.span(value.span()), "keep says how many runs and for how many days: keep: { runs: 500, days: 30 }");
                    };
                    let mut keep = Keep::default();
                    for (key, value, span) in self.fields(k)? {
                        let what = format!("keep's {key}");
                        let slot = match key.as_str() {
                            "runs" => &mut keep.runs,
                            "days" => &mut keep.days,
                            other => return fail(span, format!("keep has runs and days, not \"{other}\"")),
                        };
                        let s = self.setting(value, &what, true, None)?;
                        if s.default == Some(0) || s.min == Some(0) {
                            return fail(self.span(value.span()), format!("{what} is a whole number, 1 or more"));
                        }
                        *slot = Some(s);
                    }
                    if keep == Keep::default() {
                        return fail(self.span(value.span()), "keep says how many runs, or for how many days: keep: { runs: 500 }");
                    }
                    d.keep = Some(keep);
                }
                "limits" => {
                    let js::Expression::ObjectExpression(l) = self.unwrap(value) else {
                        return fail(self.span(value.span()), "limits are an object: limits: { run_budget_seconds: 60 }");
                    };
                    for (name, value, span) in self.fields(l)? {
                        let Some((limit, unit)) = dep::read_name(&name) else {
                            return fail(span, unknown_limit(&name));
                        };
                        if let Some(s) = d.limits.get(limit) {
                            return fail(span, format!("{name} is said once: it is {} too", dep::written_name(limit, s.unit.as_deref())));
                        }
                        let s = self.setting(value, &name, true, Some((limit, unit)))?;
                        d.limits.insert(limit.to_string(), s);
                    }
                }
                "allowed_origins" => {
                    let list = |e: &js::Expression| -> R<Vec<String>> {
                        match self.unwrap(e) {
                            js::Expression::StringLiteral(s) => Ok(vec![s.value.to_string()]),
                            js::Expression::ArrayExpression(a) => a
                                .elements
                                .iter()
                                .map(|item| match item.as_expression().map(|e| self.unwrap(e)) {
                                    Some(js::Expression::StringLiteral(s)) => Ok(s.value.to_string()),
                                    _ => fail(self.span(item.span()), "an origin is written in quotes: \"https://app.example\""),
                                })
                                .collect(),
                            _ => fail(self.span(e.span()), "allowed_origins are origins in quotes: allowed_origins: [\"https://app.example\"], or \"*\""),
                        }
                    };
                    let origins = match self.unwrap(value) {
                        js::Expression::ObjectExpression(o) => {
                            let mut origins = Origins::default();
                            let mut given = false;
                            for (key, value, span) in self.fields(o)? {
                                match key.as_str() {
                                    "default" => (origins.default, given) = (list(value)?, true),
                                    "reason" => origins.reason = Some(self.reason(value)?),
                                    "min" | "max" => return fail(span, "allowed_origins takes no floor: floors are on limits and keep"),
                                    other => return fail(span, format!("allowed_origins says default and reason, not \"{other}\"")),
                                }
                            }
                            if !given {
                                return fail(self.span(value.span()), "allowed_origins gives its origins: { default: [\"https://app.example\"], reason: \"…\" }");
                            }
                            origins
                        }
                        _ => Origins { default: list(value)?, reason: None },
                    };
                    d.allowed_origins = Some(origins);
                }
                "browsers" => return fail(span, "the web pages that may call it are allowed_origins: allowed_origins: [\"https://app.example\"]"),
                other => return fail(span, format!("a deployment says port, keep, limits and allowed_origins, not \"{other}\"")),
            }
        }
        Ok(d)
    }

    /// One value of the deployment block: a number, its default, or `{ default, min, reason }`,
    /// `min` only where `floors`. `limit` is the server's limit and the unit it is written in: the
    /// value is kept in the server's unit.
    fn setting(&self, value: &js::Expression, what: &str, floors: bool, limit: Option<(&str, Option<&str>)>) -> R<crate::deployment::Setting> {
        use crate::deployment as dep;
        let number = |e: &js::Expression| -> R<(u64, u64)> {
            let at = self.span(e.span());
            let n = match self.unwrap(e) {
                js::Expression::NumericLiteral(n) if n.value >= 0.0 && n.value.fract() == 0.0 && n.value <= 9_007_199_254_740_991.0 => n.value as u64,
                js::Expression::StringLiteral(s) => {
                    return fail(at, format!("{what} is a number in the unit its name says, not text: {:?} could be read more than one way", s.value.as_str()));
                }
                _ => return fail(at, format!("{what} is a whole number")),
            };
            let Some((limit, unit)) = limit else { return Ok((n, n)) };
            match dep::to_server(limit, unit, n) {
                Some(server) => Ok((n, server)),
                None => fail(at, format!("{what}: {n} isn't a whole number of what the server counts it in; write it as {}", dep::written_name(limit, None))),
            }
        };
        let mut s = dep::Setting { unit: limit.and_then(|(_, u)| u).map(str::to_string), ..Default::default() };
        let js::Expression::ObjectExpression(o) = self.unwrap(value) else {
            s.default = Some(number(value)?.1);
            return Ok(s);
        };
        let (mut default, mut min) = (None, None);
        for (key, value, span) in self.fields(o)? {
            match key.as_str() {
                "default" => default = Some(number(value)?),
                "min" if floors => min = Some(number(value)?),
                "min" => return fail(span, format!("{what} takes no floor: floors are on limits and keep")),
                "max" => return fail(span, "a flow sets floors only, with min: max isn't taken"),
                "reason" => s.reason = Some(self.reason(value)?),
                other => return fail(span, format!("a value says default, min and reason, not \"{other}\"")),
            }
        }
        if default.is_none() && min.is_none() {
            let shape = if floors { "{ default: 45, min: 30, reason: \"…\" }" } else { "{ default: 8080, reason: \"…\" }" };
            return fail(self.span(value.span()), format!("{what} gives a default{}: {shape}", if floors { " or a min" } else { "" }));
        }
        if let (Some((d, ds)), Some((m, ms))) = (default, min)
            && ds < ms
        {
            return fail(self.span(value.span()), format!("{what}'s default, {d}, is below its min, {m}"));
        }
        (s.default, s.min) = (default.map(|(_, n)| n), min.map(|(_, n)| n));
        Ok(s)
    }

    /// A value's reason: one line in quotes, shown to the person approving.
    fn reason(&self, value: &js::Expression) -> R<String> {
        let at = self.span(value.span());
        let js::Expression::StringLiteral(s) = self.unwrap(value) else {
            return fail(at, "a reason is one line in quotes: reason: \"the bank answers in up to 25 s\"");
        };
        let text = s.value.trim();
        if text.is_empty() || text.contains(['\n', '\r']) || text.chars().count() > crate::deployment::REASON_MAX {
            return fail(at, format!("a reason is one line of 1 to {} characters", crate::deployment::REASON_MAX));
        }
        Ok(text.to_string())
    }

    // ── handlers ─────────────────────────────────────────────────────────────────────────────

    /// A handler's function and its options object, after `skip` arguments.
    fn handler_args<'a>(&self, c: &'a js::CallExpression<'a>, skip: usize, shape: &str) -> R<(&'a js::Expression<'a>, Option<&'a js::Expression<'a>>)> {
        let at = self.span(c.span);
        let args: Vec<&js::Expression> = c.arguments.iter().filter_map(|a| a.as_expression()).collect();
        if args.len() != c.arguments.len() || args.len() < skip + 1 || args.len() > skip + 2 {
            return fail(at, format!("a handler is a call: {shape}"));
        }
        let handler = args[skip];
        if !matches!(self.unwrap(handler), js::Expression::ArrowFunctionExpression(_) | js::Expression::FunctionExpression(_)) {
            return fail(self.span(handler.span()), format!("a handler takes a function: {shape}"));
        }
        Ok((handler, args.get(skip + 1).copied()))
    }

    /// A handler's options, each a literal, by name: `{ resumes: "paid", log: "lazy" }`.
    fn options(&self, options: Option<&js::Expression>, allowed: &[&str]) -> R<HashMap<String, (String, oxc_span::Span)>> {
        let mut out = HashMap::new();
        let Some(o) = options else { return Ok(out) };
        let js::Expression::ObjectExpression(o) = self.unwrap(o) else {
            return fail(self.span(o.span()), format!("a handler's options are an object: {{ {}: … }}", allowed.join(": …, ")));
        };
        for (key, value, span) in self.fields(o)? {
            if !allowed.contains(&key.as_str()) {
                return fail(span, format!("this handler's options are {}, not \"{key}\"", allowed.join(" and ")));
            }
            let js::Expression::StringLiteral(s) = self.unwrap(value) else {
                return fail(self.span(value.span()), format!("{key} is written in quotes"));
            };
            if key == "log" && !matches!(s.value.as_str(), "strict" | "lazy" | "unrecorded") {
                return fail(self.span(value.span()), "log is \"strict\", \"lazy\" or \"unrecorded\"");
            }
            if key == "log" && s.value == "strict" {
                // Strict is the default, and never written into the unit.
                continue;
            }
            out.insert(key, (s.value.to_string(), s.span));
        }
        Ok(out)
    }

    /// `route.post("/pay/:t", (req) => …, { resumes: "paid", log: "lazy" })`.
    fn route(&mut self, c: &js::CallExpression, method: &str, method_span: oxc_span::Span) -> R<RouteDef> {
        let m = method.to_ascii_uppercase();
        if !declares_method(&m) {
            return fail(self.span(method_span), format!("route has no \"{method}\": get, post, put, patch, delete or websocket"));
        }
        let shape = format!("route.{method}(\"/path\", (req) => …)");
        let Some(js::Expression::StringLiteral(path)) = c.arguments.first().and_then(|a| a.as_expression()).map(|e| self.unwrap(e)) else {
            return fail(self.span(c.span), format!("a route's path is written in quotes: {shape}"));
        };
        let (handler, options) = self.handler_args(c, 1, &shape)?;
        let mut options = self.options(options, &["resumes", "log"])?;
        let resumes = options.remove("resumes").map(|(v, s)| self.name(&v, s));
        let log = options.remove("log").map(|(v, s)| self.name(&v, s));
        let request = self.handler_param(handler, Block::Route, "req")?;
        let body = self.handler_body(handler, Block::Route, &request)?;
        Ok(RouteDef {
            method: self.name(&m, method_span),
            path: self.name(path.value.as_str(), path.span),
            request: self.name(&request, handler.span()),
            resumes,
            log,
            body,
            span: self.span(c.span),
        })
    }

    /// `route.websocket("/room/:name", { open: (req) => …, message: (m) => …, close: (c) => … },
    /// { log })`: each block an arrow or a method, one of each at most, one at least.
    fn websocket(&mut self, c: &js::CallExpression) -> R<WebSocketDef> {
        let shape = "route.websocket(\"/path\", { open: (req) => …, message: (m) => …, close: (c) => … })";
        let at = self.span(c.span);
        let args: Vec<&js::Expression> = c.arguments.iter().filter_map(|a| a.as_expression()).collect();
        if args.len() != c.arguments.len() || args.len() < 2 || args.len() > 3 {
            return fail(at, format!("a websocket is a call: {shape}"));
        }
        let js::Expression::StringLiteral(path) = self.unwrap(args[0]) else {
            return fail(self.span(args[0].span()), format!("a websocket's path is written in quotes: {shape}"));
        };
        let js::Expression::ObjectExpression(o) = self.unwrap(args[1]) else {
            return fail(self.span(args[1].span()), format!("a websocket's blocks are an object: {shape}"));
        };
        let (levels, by_block) = self.socket_levels(args.get(2).copied())?;
        let mut blocks: Vec<SocketBlockDef> = Vec::new();
        for p in &o.properties {
            let js::ObjectPropertyKind::ObjectProperty(p) = p else {
                return fail(self.span(p.span()), "a websocket's blocks are named one by one: open, message, close");
            };
            let on = self.property_key(&p.key, p.computed)?;
            let key_at = p.key.span();
            let (block, fallback) = match on.as_str() {
                "open" => (Block::Open, "req"),
                "message" => (Block::Message, "m"),
                "close" => (Block::Close, "c"),
                _ => return fail(self.span(key_at), format!("a websocket's blocks are open, message and close, not \"{on}\"")),
            };
            // A block written twice is a key written twice, refused before this is read
            // (`no_key_twice`).
            if p.kind != js::PropertyKind::Init || !matches!(self.unwrap(&p.value), js::Expression::ArrowFunctionExpression(_) | js::Expression::FunctionExpression(_)) {
                return fail(self.span(p.span), format!("a websocket's {on} is a function: {on}: ({fallback}) => …"));
            }
            let param = self.handler_param(&p.value, block, fallback)?;
            let body = self.handler_body(&p.value, block, &param)?;
            let log = levels.get(&on).map(|(v, s)| self.name(v, *s));
            blocks.push(SocketBlockDef { on: self.name(&on, key_at), param: self.name(&param, p.value.span()), log, body, span: self.span(p.span) });
        }
        if blocks.is_empty() {
            return fail(self.span(o.span), "a websocket has one block at least: open, message or close");
        }
        if by_block
            && let Some((on, (_, s))) = holon_core::SOCKET_BLOCKS.iter().filter_map(|on| levels.get(*on).map(|l| (on, l))).find(|(on, _)| !blocks.iter().any(|b| b.on.text == **on))
        {
            return fail(self.span(*s), format!("log names {on}, which this websocket doesn't have"));
        }
        Ok(WebSocketDef { path: self.name(path.value.as_str(), path.span), blocks, span: at })
    }

    /// A websocket's `{ log }`, by block: one level for every block, `{ log: "lazy" }`, or each
    /// its own, `{ log: { message: "unrecorded" } }`; and whether it was given by block. Strict is
    /// the default, and never kept.
    fn socket_levels(&self, options: Option<&js::Expression>) -> R<(SocketLevels, bool)> {
        let mut out = HashMap::new();
        let Some(o) = options else { return Ok((out, false)) };
        let js::Expression::ObjectExpression(o) = self.unwrap(o) else {
            return fail(self.span(o.span()), "a websocket's options are an object: { log: \"lazy\" }");
        };
        let mut by_block = false;
        for (key, value, span) in self.fields(o)? {
            if key != "log" {
                return fail(span, format!("a websocket's option is log, not \"{key}\""));
            }
            let levels: Vec<(String, &js::Expression)> = match self.unwrap(value) {
                js::Expression::ObjectExpression(r) => {
                    by_block = true;
                    let mut each = Vec::new();
                    for (on, v, at) in self.fields(r)? {
                        if !holon_core::SOCKET_BLOCKS.contains(&on.as_str()) {
                            return fail(at, format!("log is given by block, open, message or close, not \"{on}\""));
                        }
                        each.push((on, v));
                    }
                    each
                }
                _ => holon_core::SOCKET_BLOCKS.iter().map(|on| (on.to_string(), value)).collect(),
            };
            for (on, v) in levels {
                let js::Expression::StringLiteral(s) = self.unwrap(v) else {
                    return fail(self.span(v.span()), "log is written in quotes, { log: \"lazy\" }, or by block, { log: { message: \"unrecorded\" } }");
                };
                if !matches!(s.value.as_str(), "strict" | "lazy" | "unrecorded") {
                    return fail(self.span(v.span()), "log is \"strict\", \"lazy\" or \"unrecorded\"");
                }
                if s.value != "strict" {
                    out.insert(on, (s.value.to_string(), s.span));
                }
            }
        }
        Ok((out, by_block))
    }

    /// `every("1h", (now) => …, { log })`.
    fn every(&mut self, c: &js::CallExpression) -> R<EveryDef> {
        let shape = "every(\"1h\", () => …)";
        let Some(js::Expression::StringLiteral(period)) = c.arguments.first().and_then(|a| a.as_expression()).map(|e| self.unwrap(e)) else {
            return fail(self.span(c.span), format!("every takes its period in quotes: {shape}"));
        };
        let Some(seconds) = duration(period.value.as_str()) else {
            return fail(self.span(period.span), format!("{:?} isn't a period: \"10s\", \"5m\", \"1h\", \"1d\"", period.value.as_str()));
        };
        let (handler, options) = self.handler_args(c, 1, shape)?;
        let log = self.options(options, &["log"])?.remove("log").map(|(v, s)| self.name(&v, s));
        let tick = self.handler_param(handler, Block::Every, "")?;
        let body = self.handler_body(handler, Block::Every, &tick)?;
        let head = self.span(oxc_span::Span::new(c.span.start, period.span.end));
        Ok(EveryDef { seconds, text: period.value.to_string(), head, log, body, span: self.span(c.span) })
    }

    /// `on.file.created(inbox, (f) => …, { matching: "*.csv", log })`, and `deleted`.
    fn on_file(&mut self, c: &js::CallExpression, on: &str, on_span: oxc_span::Span) -> R<OnFileDef> {
        let deleted = match on {
            "created" => false,
            "deleted" => true,
            other => return fail(self.span(on_span), format!("on.file has no \"{other}\": created (a new or changed file) or deleted")),
        };
        let shape = format!("on.file.{on}(folder, (f) => …)");
        let folder = match c.arguments.first().and_then(|a| a.as_expression()).map(|e| self.unwrap(e)) {
            Some(js::Expression::Identifier(i)) => match self.imports.get(i.name.as_str()) {
                Some(Noun::Declared("folder", name)) => name.clone(),
                _ => return fail(self.span(i.span), format!("\"{}\" isn't an imported folder: import {} from \"folder:{}\"", i.name, i.name, i.name)),
            },
            _ => return fail(self.span(c.span), format!("a file handler takes its folder first: {shape}")),
        };
        let (handler, options) = self.handler_args(c, 1, &shape)?;
        let mut options = self.options(options, &["matching", "log"])?;
        let matching = options.remove("matching").map(|(v, _)| v);
        let log = options.remove("log").map(|(v, s)| self.name(&v, s));
        let file = self.handler_param(handler, Block::File, "f")?;
        let body = self.handler_body(handler, Block::File, &file)?;
        Ok(OnFileDef { on: FileOn { folder, deleted, matching }, file: self.name(&file, handler.span()), head: self.span(c.span), log, body, span: self.span(c.span) })
    }

    /// `on.mail(remit, (m) => …, { log })`: a run for each message that comes to the mailbox of the
    /// mail `remit`, imported from `"mail:remit"`.
    fn on_mail(&mut self, c: &js::CallExpression) -> R<OnMailDef> {
        let shape = "on.mail(mail, (m) => …)";
        let mail = match c.arguments.first().and_then(|a| a.as_expression()).map(|e| self.unwrap(e)) {
            Some(js::Expression::Identifier(i)) => match self.imports.get(i.name.as_str()) {
                Some(Noun::Declared("mail", name)) => name.clone(),
                _ => return fail(self.span(i.span), format!("\"{}\" isn't an imported mail: import {} from \"mail:{}\"", i.name, i.name, i.name)),
            },
            _ => return fail(self.span(c.span), format!("a mail handler takes its mail first: {shape}")),
        };
        let (handler, options) = self.handler_args(c, 1, shape)?;
        let log = self.options(options, &["log"])?.remove("log").map(|(v, s)| self.name(&v, s));
        let message = self.handler_param(handler, Block::Mail, "m")?;
        let body = self.handler_body(handler, Block::Mail, &message)?;
        Ok(OnMailDef { mail, message: self.name(&message, handler.span()), head: self.span(c.span), log, body, span: self.span(c.span) })
    }

    /// `on.feed(prices, (e) => …, { log })`: a run for each event the feed `prices` sends,
    /// imported from `"feed:prices"`.
    fn on_feed(&mut self, c: &js::CallExpression) -> R<OnFeedDef> {
        let shape = "on.feed(feed, (e) => …)";
        let feed = match c.arguments.first().and_then(|a| a.as_expression()).map(|e| self.unwrap(e)) {
            Some(js::Expression::Identifier(i)) => match self.imports.get(i.name.as_str()) {
                Some(Noun::Declared("feed", name)) => name.clone(),
                _ => return fail(self.span(i.span), format!("\"{}\" isn't an imported feed: import {} from \"feed:{}\"", i.name, i.name, i.name)),
            },
            _ => return fail(self.span(c.span), format!("a feed handler takes its feed first: {shape}")),
        };
        let (handler, options) = self.handler_args(c, 1, shape)?;
        let log = self.options(options, &["log"])?.remove("log").map(|(v, s)| self.name(&v, s));
        let event = self.handler_param(handler, Block::Feed, "e")?;
        let body = self.handler_body(handler, Block::Feed, &event)?;
        Ok(OnFeedDef { feed, event: self.name(&event, handler.span()), head: self.span(c.span), log, body, span: self.span(c.span) })
    }

    /// `on.queue(payouts, (m) => …, { log })`: a run for each message from the queue `payouts`,
    /// imported from `"queue:payouts"`.
    fn on_queue(&mut self, c: &js::CallExpression) -> R<OnQueueDef> {
        let shape = "on.queue(queue, (m) => …)";
        let queue = match c.arguments.first().and_then(|a| a.as_expression()).map(|e| self.unwrap(e)) {
            Some(js::Expression::Identifier(i)) => match self.imports.get(i.name.as_str()) {
                Some(Noun::Declared("queue", name)) => name.clone(),
                _ => return fail(self.span(i.span), format!("\"{}\" isn't an imported queue: import {} from \"queue:{}\"", i.name, i.name, i.name)),
            },
            _ => return fail(self.span(c.span), format!("a queue handler takes its queue first: {shape}")),
        };
        let (handler, options) = self.handler_args(c, 1, shape)?;
        let log = self.options(options, &["log"])?.remove("log").map(|(v, s)| self.name(&v, s));
        let message = self.handler_param(handler, Block::Queue, "m")?;
        let body = self.handler_body(handler, Block::Queue, &message)?;
        Ok(OnQueueDef { queue, message: self.name(&message, handler.span()), head: self.span(c.span), log, body, span: self.span(c.span) })
    }

    /// The name a handler's run knows what it received by: its parameter's, `fallback` when it has
    /// none or destructures it. A clock's tick has no name (`now` is it).
    fn handler_param(&mut self, handler: &js::Expression, block: Block, fallback: &str) -> R<String> {
        let params = function_params(self.unwrap(handler));
        if params.items.len() > 1 || params.rest.is_some() {
            return fail(self.span(params.span), "a handler takes one parameter: what it received");
        }
        Ok(match params.items.first().map(|p| &p.pattern) {
            Some(js::BindingPattern::BindingIdentifier(id)) if block != Block::Every => self.local_name(id.name.as_str()),
            _ => fallback.to_string(),
        })
    }

    /// A handler's statements, its parameter in scope as `received`: a route's request, an
    /// action's input, a file's handle, a clock's tick. Its returns fold into its one answer.
    fn handler_body(&mut self, handler: &js::Expression, block: Block, received: &str) -> R<Vec<Stmt>> {
        let f = self.unwrap(handler);
        if let js::Expression::FunctionExpression(f) = f
            && f.generator
        {
            return fail(self.span(f.span), "a handler isn't a generator");
        }
        let saved = std::mem::take(&mut self.frame);
        self.frame.sites = self.sites.len();
        self.frame.body = self.span(f.span());
        self.frame.used.insert(received.to_string());
        self.frame.received = received.to_string();
        self.frame.there = There {
            received: matches!(block, Block::Route | Block::Open | Block::Message | Block::Close | Block::File | Block::Mail | Block::Feed | Block::Queue).then(|| received.to_string()),
            request: matches!(block, Block::Route | Block::Open | Block::Message | Block::Close),
            route: block == Block::Route,
            flows: self.call_nouns().into_iter().collect(),
        };
        self.frame.route = block == Block::Route;
        self.frame.socket = matches!(block, Block::Open | Block::Message | Block::Close);
        self.scopes.push(HashMap::new());
        let mut stmts = Vec::new();
        let result = self.handler_statements(f, block, received, &mut stmts);
        self.scopes.pop();
        self.frame = saved;
        result.map(|()| stmts)
    }

    fn handler_statements(&mut self, f: &js::Expression, block: Block, received: &str, stmts: &mut Vec<Stmt>) -> R<()> {
        let params = function_params(f);
        if let Some(p) = params.items.first() {
            match (&p.pattern, block) {
                (js::BindingPattern::BindingIdentifier(id), Block::Every) => {
                    let now = Expr { kind: ExprKind::Noun(Noun::Now.into()), span: self.span(id.span) };
                    self.bind_local(id.name.as_str(), Local::Alias(now));
                }
                (js::BindingPattern::BindingIdentifier(id), _) => {
                    self.frame.params.insert(id.name.to_string());
                    self.bind_local(id.name.as_str(), Local::Bound(received.to_string()));
                }
                (js::BindingPattern::ObjectPattern(o), Block::Route | Block::Open | Block::Message | Block::Close) => {
                    // The request's parts are its outputs: each is the request node itself, so a
                    // name for one is no node, read where it is used. A websocket block's record
                    // is read the same way.
                    let req = Expr { kind: ExprKind::Name(received.to_string()), span: self.span(o.span) };
                    for prop in &o.properties {
                        let key = self.property_key(&prop.key, prop.computed)?;
                        let part = Expr { kind: ExprKind::Field { base: Box::new(req.clone()), name: self.name(&key, prop.key.span()), optional: false }, span: self.span(prop.span) };
                        match &prop.value {
                            js::BindingPattern::BindingIdentifier(id) if REQUEST_PARTS.contains(&key.as_str()) => self.bind_local(id.name.as_str(), Local::Alias(part)),
                            pattern => self.destructure(pattern, part, Decl::Const, stmts)?,
                        }
                    }
                    if let Some(rest) = &o.rest {
                        let parts = match block {
                            Block::Message => "the message's parts are named one by one: conn, text, json, params, query, path",
                            Block::Close => "the close's parts are named one by one: conn, code, reason, params, query, path",
                            Block::Open => "the request's parts are named one by one: conn, params, query, headers, body, method, path",
                            _ => "the request's parts are named one by one: params, query, headers, body, json, method, path",
                        };
                        return fail(self.span(rest.span), parts);
                    }
                }
                (pattern, Block::Action | Block::File | Block::Mail | Block::Feed | Block::Queue | Block::Open | Block::Message | Block::Close) => {
                    let whole = Expr { kind: ExprKind::Name(received.to_string()), span: self.span(pattern.span()) };
                    self.destructure(pattern, whole, Decl::Const, stmts)?;
                }
                (pattern, _) => return fail(self.span(pattern.span()), "a clock's tick is a name: every(\"1h\", (now) => …)"),
            }
        }
        let ret = self.body(f, block, stmts)?;
        let at = self.span(f.span());
        self.finish(block, ret, stmts, at)
    }

    /// A function's or handler's body: its statements, or an arrow's expression, which answers as
    /// `return` does.
    fn body(&mut self, f: &js::Expression, block: Block, stmts: &mut Vec<Stmt>) -> R<Ret> {
        match f {
            js::Expression::ArrowFunctionExpression(a) => match &a.body {
                js::ArrowFunctionBody::FunctionBody(b) => self.top(&b.statements, block, stmts),
                body => {
                    let e = body.as_expression().expect("an arrow's body is a block or an expression");
                    self.arrow_answer(e, block, stmts)
                }
            },
            js::Expression::FunctionExpression(f) => match &f.body {
                Some(b) => self.top(&b.statements, block, stmts),
                None => fail(self.span(f.span), "a function needs a body"),
            },
            _ => unreachable!("checked to be a function"),
        }
    }

    /// A body's statements, each `var` in it declared first, as JavaScript does.
    fn top(&mut self, body: &[js::Statement], block: Block, stmts: &mut Vec<Stmt>) -> R<Ret> {
        let mut vars = Vec::new();
        hoisted(body, &mut vars);
        for name in vars {
            if self.scopes.last().is_some_and(|s| !s.contains_key(&name)) {
                self.bind_local(&name, Local::Var(None));
            }
        }
        self.list(body, block, stmts)
    }

    /// An arrow's expression as its body: a route's or an action's answer, a function's output,
    /// or what a clock's or a file's run does.
    fn arrow_answer(&mut self, e: &js::Expression, block: Block, stmts: &mut Vec<Stmt>) -> R<Ret> {
        let mark = stmts.len();
        if matches!(block, Block::Every | Block::File | Block::Mail | Block::Feed | Block::Queue | Block::Close) {
            if matches!(self.unwrap(e), js::Expression::AssignmentExpression(_) | js::Expression::UnaryExpression(_) | js::Expression::CallExpression(_) | js::Expression::UpdateExpression(_)) {
                self.effect(e, stmts, 0)?;
                self.flush_updates(stmts, mark, 0)?;
                return Ok(Ret::Never);
            }
            return fail(self.span(e.span()), format!("a {}'s run answers nobody: it writes, sends or calls", block_word(block)));
        }
        self.exit(e, block)?;
        self.flush_updates(stmts, mark, 0)?;
        Ok(Ret::Always)
    }

    /// The end of a handler's body: its returns, folded, as its one `respond`.
    fn finish(&mut self, block: Block, ret: Ret, stmts: &mut Vec<Stmt>, at: Span) -> R<()> {
        let exits = std::mem::take(&mut self.frame.exits);
        let span = exits.last().map_or(at, |e| e.span);
        // An action that waits answers once it is done: each return after its first wait is after
        // its last (`waits_here` refuses a return between two), so what they answer is there once
        // every wait is answered (`Reader::waited`), and not before; a run parked at one has
        // answered nothing yet. A return before the first wait answers as it is: where it is
        // taken, the wait isn't asked. What tests the waits is the answer's, where it is written.
        let tie = match block {
            Block::Action => self.frame.waited.as_ref().map(|w| (w.exits, Expr { span, ..w.tie() })),
            _ => None,
        };
        match self.fold(exits, matches!(ret, Ret::Always), tie)? {
            Some(Answer::Response(r)) => stmts.push(Stmt { span: r.span, kind: StmtKind::Respond(respond_args(*r)), after: None }),
            Some(Answer::Value { value, .. }) if matches!(block, Block::Action | Block::Message) => stmts.push(Stmt { kind: StmtKind::Respond(vec![Arg { name: None, value }]), span, after: None }),
            _ => {}
        }
        self.settle(stmts);
        Ok(())
    }

    /// What a body still owes once read. A call bound under a condition is tied to the condition
    /// (`after`), read or not: a call is made where its statement is, whatever reads it, so one in
    /// a branch not taken, or after a return that answered, would be made all the same. A hidden
    /// condition read once is written back where it is read.
    fn settle(&mut self, stmts: &mut Vec<Stmt>) {
        for (name, trigger) in std::mem::take(&mut self.frame.guarded_calls) {
            if let Some(s) = stmts.iter_mut().find(|s| matches!(&s.kind, StmtKind::Bind { name: n, .. } if n.text == name)) {
                s.after = Some(trigger);
            }
        }
        self.place_in_arms(stmts);
        for h in std::mem::take(&mut self.frame.hidden) {
            // A value a `try` tests stays bound where it is made: written back into its test, a
            // call in it would move into the test's `&&`, a branch, and be made only where the
            // tests before it held. (`same_value(h, h)`, the test before `has_value`, read it
            // twice, so it never was written back.)
            let used = uses(stmts, &h);
            if used > 1 || tested(stmts, &h) || self.frame.failure_tested.contains(&h) {
                continue;
            }
            let Some(i) = stmts.iter().position(|s| matches!(&s.kind, StmtKind::Bind { name, .. } if name.text == h)) else { continue };
            // A test nothing goes on to read (`if (notes[k] === "v") return` last in a clock,
            // whose return answers nobody) is still evaluated where its line is reached, as
            // JavaScript evaluates it: where it reads or can fail, it stays bound, so the read is
            // asked and its failure is the handler's (S2 4). Dropped, the read was never asked.
            // So with a call of a function that does something, or a request, alone on its line
            // in a try (`effect`): dropped, what it does was never done (stage 3 step 4c, where
            // the try's test stopped reading it).
            if used == 0 && matches!(&stmts[i].kind, StmtKind::Bind { value, .. } if self.holds_read(value) || can_fail(value, &self.frame.there) || self.calls_function(value) || self.contains_sink(value)) {
                continue;
            }
            // A test with a step that can fail in it, tied where its line is reached past a wait
            // (`note_call`), read by what ties a call (`if (c) updates.send(…)`, the send's
            // `after`), stays bound with that tie: written back into that `after`, it was made
            // with it and tied to the block's start, so `if (order.loud ?? false)` past a wait
            // read `order.loud` before the wait, where JavaScript reads it after (stage 3 step 4).
            // Not one tied to conditions alone (`when(true, c)`, an `if` in an `if`): written back,
            // it is an operand of the `&&` that joins them, tied where those before it hold
            // (lower.rs `binary`). Nor one written back into a value (a write's, `state.k = c ? v
            // : undefined`), read where that line is reached, as it is.
            let conditions_alone = matches!(&stmts[i].after, Some(Expr { kind: ExprKind::Binary { op: BinOp::When, lhs, .. }, .. }) if matches!(lhs.kind, ExprKind::Bool(true)));
            if stmts[i].after.is_some() && !conditions_alone && in_after(stmts, &h) && matches!(&stmts[i].kind, StmtKind::Bind { value, .. } if self.holds_read(value) || can_fail(value, &self.frame.there)) {
                continue;
            }
            // A `switch`'s subject that reads or can fail stays bound where the switch is, as
            // JavaScript reads it there, once. Written back into the one case choice that reads it,
            // under a return before the switch (the answer's `when`), it was read in that answer's
            // branch, and the text written back for it read it outside the return's `if`: another
            // flow (stage 3 step 4: calc's `if (…) return status(400)` before `switch
            // (req.json.op)`). Bound, it is read where its line is reached, as a subject read twice
            // is.
            if self.frame.subjects.contains(&h) && matches!(&stmts[i].kind, StmtKind::Bind { value, .. } if self.holds_read(value) || can_fail(value, &self.frame.there)) {
                continue;
            }
            // An `if`'s test tied to conditions alone, written back into a value whose line isn't
            // tied (an `else if`'s test, read by what its `if` joins: `fee = c2 ? 2 : fee`, made
            // beside the outer `if`), keeps its hold there: `when(test, C)`, the test read where
            // `C` holds, as JavaScript reads an `else if`'s test only where the `if` before it
            // wasn't taken. Written back bare, `else if (req.json.details.level > 2)` was read
            // whatever came before it, and failed for a body with no `details` that the `if` had
            // answered (stage 3 step 4). (A throw's failure is answered by its `return`'s join
            // under the conditions already: `c ? fail(…) : …`.)
            let held = match &stmts[i].after {
                Some(Expr { kind: ExprKind::Binary { op: BinOp::When, lhs, rhs }, .. })
                    if matches!(lhs.kind, ExprKind::Bool(true))
                        && self.frame.tests.contains(&h)
                        && matches!(&stmts[i].kind, StmtKind::Bind { value, .. } if self.holds_read(value) || can_fail(value, &self.frame.there))
                        && stmts.iter().enumerate().any(|(j, s)| j != i && s.after.is_none() && uses(&mut [s.clone()], &h) > 0) =>
                {
                    Some((**rhs).clone())
                }
                _ => None,
            };
            let StmtKind::Bind { value, .. } = stmts.remove(i).kind else { unreachable!("found as a binding") };
            let value = match held {
                Some(c) => Expr { span: value.span, ..when(value, c) },
                None => value,
            };
            let mut inline = |e: &mut Expr| {
                if matches!(&e.kind, ExprKind::Name(n) if *n == h) {
                    *e = value.clone();
                }
                true
            };
            each_expr(stmts, &mut inline);
            // The paths read it where the body does.
            for site in &mut self.sites[self.frame.sites..] {
                for t in site.path.iter_mut().filter_map(|a| if let Atom::Holds { test, .. } = a { Some(test) } else { None }).chain(site.needs.iter_mut()) {
                    walk(t, &mut inline);
                }
            }
        }
    }

    // ── statements ───────────────────────────────────────────────────────────────────────────

    /// A list of statements, a body's or a branch's: what follows a `return` that may have
    /// answered runs only when it didn't, until the list ends.
    fn list(&mut self, body: &[js::Statement], block: Block, stmts: &mut Vec<Stmt>) -> R<Ret> {
        let start = self.frame.guards.len();
        let marks = self.frame.marks.len();
        let ret = self.run(body, block, stmts, start).and_then(|r| self.join_arrivals(start, stmts, start).map(|()| r));
        self.frame.guards.truncate(start);
        self.frame.marks.truncate(marks);
        ret
    }

    /// Where a list ends, each line in it that may fail (an [`Arrival`]) joined as an `if` with no
    /// else is ([`Self::join`]), innermost first: a name or a state key the statements after it
    /// changed holds their value where what it made arrived, and the value it had at the line
    /// where it didn't. One mechanism for every value the try block changes, as JavaScript keeps
    /// the last assignment reached before a throw.
    fn join_arrivals(&mut self, from: usize, stmts: &mut Vec<Stmt>, start: usize) -> R<()> {
        while self.frame.arrivals.last().is_some_and(|a| a.guard >= from) {
            let a = self.frame.arrivals.pop().expect("checked");
            self.frame.guards.truncate(a.guard);
            let at = a.test.span;
            let depth = self.scopes.len();
            // The rest: what the statements after the line left.
            let rest = Path { scopes: self.scopes.clone(), writes: self.frame.writes.clone(), ret: Ret::Never, exits: 0 };
            // At the line: each name as it was then; one declared after it stays as it is.
            let mut there = self.scopes.clone();
            for (d, scope) in a.scopes.iter().take(depth).enumerate() {
                for (ts, local) in scope {
                    if there[d].contains_key(ts) {
                        there[d].insert(ts.clone(), local.clone());
                    }
                }
            }
            self.scopes = there.clone();
            self.frame.writes = a.writes.clone();
            let line = Path { scopes: there, writes: a.writes, ret: Ret::Never, exits: 0 };
            self.join(&Choice::If(a.test), vec![rest], line, stmts, start, at)?;
        }
        Ok(())
    }

    /// `body`'s statements, a block inside the list whose conditions begin at guard `start` (a
    /// `try`'s block without a catch, a `finally`): what it writes is held to the returns above
    /// it not taken, as the list's own statements are; the conditions it adds end with it.
    fn within(&mut self, body: &[js::Statement], block: Block, stmts: &mut Vec<Stmt>, start: usize) -> R<Ret> {
        let guards = self.frame.guards.len();
        let marks = self.frame.marks.len();
        let ret = self.run(body, block, stmts, start).and_then(|r| self.join_arrivals(guards, stmts, start).map(|()| r));
        self.frame.guards.truncate(guards);
        self.frame.marks.truncate(marks);
        ret
    }

    /// `body`'s statements in order, in the list whose conditions begin at guard `start`.
    fn run(&mut self, body: &[js::Statement], block: Block, stmts: &mut Vec<Stmt>, start: usize) -> R<Ret> {
        let mut ret = Ret::Never;
        for s in body {
            if matches!(s, js::Statement::EmptyStatement(_)) {
                continue;
            }
            if matches!(ret, Ret::Always) {
                return fail(self.span(s.span()), "nothing after a return runs: remove it");
            }
            // Before an action's first wait, what may answer there is read as a row ([`Early`]).
            let early = matches!(block, Block::Action) && self.frame.depth == 0 && self.frame.trying.is_empty() && self.frame.waited.is_none();
            let exits = self.frame.exits.len();
            let r = match s {
                js::Statement::BlockStatement(b) => {
                    self.scopes.push(HashMap::new());
                    let r = self.run(&b.body, block, stmts, start);
                    self.scopes.pop();
                    let r = r?;
                    if early && (!matches!(r, Ret::Never) || self.frame.exits.len() > exits) {
                        self.early_shape(self.span(s.span()), EARLY_FORM);
                    }
                    r
                }
                _ => {
                    // A statement's `++` and `--` are its own: a block's head (an `if`'s
                    // condition) keeps its own while the statements inside are read.
                    let outer = std::mem::take(&mut self.frame.updates);
                    let mark = stmts.len();
                    let made: Option<BTreeSet<String>> = self.frame.trying.last().map(|t| t.made.iter().cloned().collect());
                    let waits = self.waits_here(s, block);
                    if waits.is_some()
                        && early
                        && let Some((at, why)) = self.frame.early.broken
                    {
                        return fail(at, format!("{why}. {EARLY_ROW}"));
                    }
                    self.frame.wait_here = waits.is_some();
                    let r = self.statement(s, block, stmts, start).and_then(|r| self.flush_updates(stmts, mark, start).map(|()| r));
                    self.frame.wait_here = false;
                    self.frame.updates = outer;
                    let r = r?;
                    if early && waits.is_none() {
                        self.early_row(s, &r, &stmts[mark..], exits);
                    }
                    // In a `try` block, what follows is reached where what this statement made
                    // arrived (the guard `go_on_if_arrived` holds below). Outside one it always
                    // is, as today: a line that gave nothing is a value missing, not a failure,
                    // where JavaScript would have thrown and run nothing below (reached.rs; owed
                    // or Holon's own is the owner's open question). The statement is marked so a
                    // run past it can be labelled.
                    if self.frame.trying.is_empty() {
                        self.mark(Atom::Completed(self.span(s.span())));
                    }
                    if let Some(ts) = waits {
                        self.reach_wait(&ts, &mut stmts[mark..], self.span(s.span()));
                        self.waited_on(&ts, stmts, self.span(s.span()));
                        if let Some(w) = &self.frame.waited {
                            let test = has_value(w.value.clone());
                            self.mark(Atom::Holds { why: Why::Answered, test });
                        }
                    }
                    // What follows runs where the statement didn't return: not where whether it
                    // did has no value, as an `if` on an absent condition (§6.4).
                    if let Ret::When(e) = &r {
                        self.hold(Guard::Live(no_case(e)), self.span(s.span()))?;
                    }
                    if let Some(made) = made {
                        self.go_on_if_arrived(&made, stmts)?;
                    }
                    r
                }
            };
            ret = ret.or(r);
        }
        Ok(ret)
    }

    /// The name `s` binds when it is a statement an action's body waits in: `const x = await
    /// event(…)` or `await approval(…)`, at the top of the body, where no `try` holds it and no
    /// branch is open. A return before the first wait may have answered: the wait is then not
    /// asked for (all that reads it, the action's hold among them, reads it under the returns not
    /// taken), and that return answers without it ([`Self::finish`]). A return between two waits is refused: the later
    /// wait would hold to the earlier, a chain the run can't park at yet. Anywhere else a wait is
    /// refused ([`WAIT_ALONE`]).
    fn waits_here(&self, s: &js::Statement, block: Block) -> Option<String> {
        let js::Statement::VariableDeclaration(v) = s else { return None };
        let [d] = v.declarations.as_slice() else { return None };
        let js::BindingPattern::BindingIdentifier(id) = &d.id else { return None };
        let js::Expression::AwaitExpression(a) = self.unwrap(d.init.as_ref()?) else { return None };
        let js::Expression::CallExpression(c) = self.unwrap(&a.argument) else { return None };
        let waits = matches!(self.vocab_of(&c.callee), Some(Vocab::Event | Vocab::Approval));
        let returns_before = self.frame.guards.iter().all(|g| matches!(g, Guard::Live(_))) && self.frame.waited.as_ref().is_none_or(|w| w.guards == self.frame.guards.len());
        let top = matches!(block, Block::Action) && v.kind == js::VariableDeclarationKind::Const && self.frame.depth == 0 && self.frame.trying.is_empty() && returns_before;
        (waits && top).then(|| id.name.to_string())
    }

    /// `s`, read at the top of an action's body before its first wait, as it stands to the row
    /// of returns there ([`Early`]): a plain `if (test) return value` whose test and value use
    /// only what the run has adds to the row; a statement that may return in any other shape, or
    /// one that doesn't return past the row, is a shape the text can't write, refused at the wait.
    /// `made` is what `s` bound, `exits` the returns before it.
    fn early_row(&mut self, s: &js::Statement, r: &Ret, made: &[Stmt], exits: usize) {
        let returned = !matches!(r, Ret::Never) || self.frame.exits.len() > exits;
        if returned && self.frame.early.written.is_none() {
            self.frame.early.written = Some(self.frame.writes.iter().map(|(k, ..)| k.clone()).chain(self.frame.tied.iter().cloned()).collect());
        }
        let why = if throws(s) {
            Some(EARLY_THROW)
        } else if !returned {
            (self.frame.early.row > 0).then_some(EARLY_BETWEEN)
        } else if !matches!(r, Ret::When(_)) || !plain_return(s) {
            Some(EARLY_FORM)
        } else if self.asks(made, &self.frame.exits[exits..]) {
            Some(EARLY_ASKS)
        } else {
            self.frame.early.row += 1;
            None
        };
        if let Some(why) = why {
            self.early_shape(self.span(s.span()), why);
        }
    }

    /// The first shape before the wait the text can't write, refused there.
    fn early_shape(&mut self, at: Span, why: &'static str) {
        self.frame.early.broken.get_or_insert((at, why));
    }

    /// Whether what a statement bound (`made`) or answers (`exits`) asks something of the host or
    /// of the flow: a function of the flow's called, a request, a send, a write, a start, a log
    /// line, or a read of state, a collection, a folder or a database.
    fn asks(&self, made: &[Stmt], exits: &[Exit]) -> bool {
        let mut found = false;
        let mut look = |x: &mut Expr| {
            found |= match &x.kind {
                ExprKind::State(_) => true,
                ExprKind::Call { callee, .. } => callee.text == "start" || matches!(self.defs.get(&callee.text), Some(Def::Holon { .. })),
                ExprKind::Method { receiver, .. } => {
                    receiver.text == "http"
                        || receiver.text == "@log"
                        || self.imports.values().any(|n| match n {
                            Noun::Declared(_, name) | Noun::Host(name) => *name == receiver.text,
                            Noun::Action { flow, .. } => super::lower::call_noun(flow) == receiver.text,
                            _ => false,
                        })
                }
                _ => false,
            };
            true
        };
        each_expr(&mut made.to_vec(), &mut look);
        for e in exits {
            let mut xs: Vec<Expr> = e.cond.iter().cloned().collect();
            if let ExitKind::One(Answer::Value { value, .. }) = &e.kind {
                xs.push(value.clone());
            }
            for x in &mut xs {
                walk(x, &mut look);
            }
        }
        found
    }

    /// The wait `ts` was just bound to, among `made` (its line's statements), tied to where its
    /// line is reached: under the returns above it not taken (`when(true, !t1 && …)`). A wait is a
    /// step that does something and takes a trigger (core `WAITS`); tied to the action's start
    /// alone it was asked in a run that had answered above it, or whose test above it had no
    /// value, and the run parked there. With no return above, it is tied to the action's start
    /// with the block's other steps. Never to an earlier wait: every wait is asked as the run
    /// begins, so a later one answered first is taken (the run parks at them all at once).
    fn reach_wait(&self, ts: &str, made: &mut [Stmt], at: Span) {
        let Some(Local::Bound(name) | Local::Var(Some(name))) = self.lookup(ts) else { return };
        let Some(live) = conj(self.frame.guards.iter().filter_map(|g| if let Guard::Live(c) = g { Some(c.clone()) } else { None })) else { return };
        if let Some(s) = made.iter_mut().rev().find(|s| matches!(&s.kind, StmtKind::Bind { name: n, .. } if n.text == name)) {
            s.after = Some(when(Expr { kind: ExprKind::Bool(true), span: at }, live));
        }
    }

    /// `ts`, just bound to what a wait gave (the statement at `at`): what follows waits for it.
    ///
    /// A wait takes no trigger, so what follows it, tied to it, is part of the action only through
    /// what it uses of what was sent: a step that uses nothing of it (`mark({ by: "job" })`) would
    /// be cut off from the action, and refused. The action's hold, read by nothing, holds it
    /// there: `when(<what the action received>, has_value(ts))` past the first wait, and past each
    /// later one, bound again in its place, `when(<what it received>, has_value([a, b, …]))` over
    /// every wait so far. One hold, not one per wait: two read by nothing would be the same steps
    /// twice, which a unit can't hash (`EncodeError::UnusedTwins`); and a list reads all it holds,
    /// so the run reaches every wait at once, where a hold reading the hold before would reach the
    /// first only once the second was answered (a guard reads its value once its test holds). It
    /// is bound at the end of the latest wait's line, so the wait's line keeps the wait's name;
    /// print.rs `without_block_ties` leaves it out of the text, which writes it by order alone.
    /// After a return before the first wait it is itself held to the returns not taken, so where
    /// one answered, no wait is asked for.
    ///
    /// The hold stands in until a wait takes a trigger (stage 1 of the wait-and-resume design):
    /// it reads the action's input, which a run parked at a wait would then keep sealed, so stage 1
    /// takes it out, the wait's trigger holding what follows in the action instead.
    fn waited_on(&mut self, ts: &str, stmts: &mut Vec<Stmt>, at: Span) {
        let Some(Local::Bound(name) | Local::Var(Some(name))) = self.lookup(ts) else { return };
        // The hold's nodes are the wait's statement's, whose span is its name's.
        let here = stmts.iter().rev().find(|s| matches!(&s.kind, StmtKind::Bind { name: n, .. } if n.text == name)).map_or(at, |s| s.span);
        let value = Expr { kind: ExprKind::Name(name), span: here };
        let received = Expr { kind: ExprKind::Name(self.frame.received.clone()), span: here };
        let (hold, mut waits, exits, guards) = match self.frame.waited.take() {
            Some(w) => {
                stmts.retain(|s| !matches!(&s.kind, StmtKind::Bind { name, .. } if name.text == w.hold));
                (w.hold, w.waits, w.exits, w.guards)
            }
            None => (self.hidden_name("waited"), vec![], self.frame.exits.len(), self.frame.guards.len()),
        };
        waits.push(value.clone());
        let mut waited = Waited { value, from: 0, hold: hold.clone(), waits, exits, guards };
        let end = Span { start: at.end, end: at.end };
        // Where a return before the first wait may have answered, the hold tests the waits only
        // where none did: a guard reads its test first, so where one did, no wait is asked for.
        let held = when(received, has_value(waited.tie()));
        let held = match self.live() {
            Some(c) => when(held, c),
            None => held,
        };
        stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: hold, span: end }, value: held }, span: end, after: None });
        waited.from = stmts.len();
        self.frame.waited = Some(waited);
    }

    /// What the statement being read waits for, past a wait in its action's body: what the wait
    /// gave, or past several the list of what each gave, in the order written. Every wait so far,
    /// not the latest alone: each has its own token or its own people, so they are answered in
    /// any order, and what follows the second, tied to it alone, was made while the run still
    /// waited at the first. And a list reads its items in order, so whatever a run starts from
    /// (a store keeps a unit's children in their hash's order, holon-core
    /// `canonical_child_order`), it asks for the waits as they are written, which is how a parked
    /// run lists them. print.rs `without_block_ties` writes such a list as the last wait: the text
    /// says it by order alone.
    fn waited(&self) -> Option<Expr> {
        self.frame.waited.as_ref().map(Waited::tie)
    }

    /// Whether `e` is made after the wait that gave `w`, and so waits for it: it reads `w`, or a
    /// write, a send, a request or a start (each tied to the wait), or a name one of `after` (the
    /// statements since the wait) binds to such a value. A read, `now`, `random` and a secret
    /// aren't: they are made as the run begins, wherever they are written. Nor is a function's
    /// call, which may only compute.
    fn made_after_wait(&self, e: &Expr, w: &Expr, after: &[Stmt]) -> bool {
        let ExprKind::Name(w) = &w.kind else { return false };
        let mut seen = BTreeSet::new();
        self.reaches_wait(e, w, after, &mut seen)
    }

    fn reaches_wait(&self, e: &Expr, w: &str, after: &[Stmt], seen: &mut BTreeSet<String>) -> bool {
        let mut names = Vec::new();
        walk(&mut e.clone(), &mut |x| {
            if let ExprKind::Name(n) = &x.kind {
                names.push(n.clone());
            }
            true
        });
        if self.contains_sink(e) {
            return true;
        }
        names.iter().any(|n| {
            n == w || (seen.insert(n.clone()) && after.iter().any(|s| matches!(&s.kind, StmtKind::Bind { name, value } if name.text == *n && self.reaches_wait(value, w, after, seen))))
        })
    }

    fn statement(&mut self, s: &js::Statement, block: Block, stmts: &mut Vec<Stmt>, start: usize) -> R<Ret> {
        let at = self.span(s.span());
        match s {
            js::Statement::ReturnStatement(r) => {
                match &r.argument {
                    Some(e) => {
                        self.exit(e, block)?;
                        self.bind_answer_steps(stmts);
                    }
                    None => self.bare_exit(block, at)?,
                }
                Ok(Ret::Always)
            }
            js::Statement::VariableDeclaration(v) => {
                self.declaration(v, stmts)?;
                Ok(Ret::Never)
            }
            js::Statement::ExpressionStatement(e) => {
                self.effect(&e.expression, stmts, start)?;
                Ok(Ret::Never)
            }
            js::Statement::IfStatement(f) => self.if_statement(f, block, stmts, start),
            js::Statement::SwitchStatement(w) => self.switch(w, block, stmts, start),
            js::Statement::TryStatement(t) => self.try_statement(t, block, stmts, start),
            js::Statement::ThrowStatement(t) => self.throw_statement(t, block, stmts),
            js::Statement::BreakStatement(_) => fail(at, "break ends a case, last in it"),
            js::Statement::FunctionDeclaration(_) => fail(at, "a function is defined at the top level, where every handler can use it"),
            _ => fail(at, format!("{} isn't something a {} holds yet", statement_kind(s), block_word(block))),
        }
    }

    /// `const`, `let` or `var`: a binding per name, and for `let` and `var` a new one at each
    /// assignment (§5).
    fn declaration(&mut self, v: &js::VariableDeclaration, stmts: &mut Vec<Stmt>) -> R<()> {
        let decl = match v.kind {
            js::VariableDeclarationKind::Const => Decl::Const,
            js::VariableDeclarationKind::Let => Decl::Let,
            // Declared where the body begins (`top`): here it is given its value.
            js::VariableDeclarationKind::Var => Decl::Assign,
            _ => return fail(self.span(v.span), "using isn't something a flow has: a const holds a value"),
        };
        for d in &v.declarations {
            let Some(init) = &d.init else {
                match decl {
                    Decl::Const => return fail(self.span(d.span), "a const needs a value"),
                    Decl::Let => {
                        let mut names = Vec::new();
                        pattern_names(&d.id, &mut names);
                        for n in names {
                            self.bind_local(&n, Local::Var(None));
                        }
                    }
                    Decl::Assign => {}
                }
                continue;
            };
            // `const t = d.setUTCHours(h)`: `d` is the new date, and `t` its time value.
            if let js::Expression::CallExpression(c) = self.unwrap(init)
                && let Some((ts, name, method)) = self.date_mutation(c)
            {
                self.set_date(c, &ts, name, &method, stmts)?;
                let Some(Local::Bound(n) | Local::Var(Some(n))) = self.lookup(&ts) else { unreachable!("a Date just given its value") };
                let value = Expr { kind: ExprKind::Name(n), span: self.span(c.span) };
                self.destructure(&d.id, value, decl, stmts)?;
                continue;
            }
            // `const d = new Date(x)`: a Date, held as its time value, read by its methods.
            if let js::BindingPattern::BindingIdentifier(id) = &d.id
                && let Some(n) = self.new_date(init)
            {
                let value = self.date_value(n)?;
                let span = self.span(id.span);
                self.bind_name(id.name.as_str(), span, value, decl, stmts)?;
                self.mark_date(id.name.as_str());
                continue;
            }
            let value = self.expr(init)?;
            let from_local = self.share(init);
            let frozen = self.frozen_call(init).is_some();
            self.destructure(&d.id, value, decl, stmts)?;
            if frozen && let js::BindingPattern::BindingIdentifier(id) = &d.id {
                self.mark_frozen(id.name.as_str());
            }
            if from_local {
                // `const b = a`, `const { items } = order`: what they bind holds what `a` does.
                let mut names = Vec::new();
                pattern_names(&d.id, &mut names);
                for n in names {
                    self.share_name(&n);
                }
            }
        }
        Ok(())
    }

    /// `pattern = value`: one binding per name, a `field`, `get`, `head` or `tail` for each part
    /// read (§5's table).
    fn destructure(&mut self, pattern: &js::BindingPattern, value: Expr, decl: Decl, stmts: &mut Vec<Stmt>) -> R<()> {
        let at = self.span(pattern.span());
        match pattern {
            js::BindingPattern::BindingIdentifier(id) => {
                let span = self.span(id.span);
                self.bind_name(id.name.as_str(), span, value, decl, stmts)
            }
            js::BindingPattern::AssignmentPattern(a) => {
                let fallback = self.expr(&a.right)?;
                let span = value.span;
                let value = Expr { kind: ExprKind::Binary { op: BinOp::Fallback, lhs: Box::new(value), rhs: Box::new(fallback) }, span };
                self.destructure(&a.left, value, decl, stmts)
            }
            js::BindingPattern::ObjectPattern(o) => {
                let base = self.once(value, at, stmts);
                let mut read = Vec::new();
                for prop in &o.properties {
                    let span = self.span(prop.span);
                    let part = if prop.computed {
                        let key = self.expr(prop.key.as_expression().expect("a computed key is an expression"))?;
                        read.push(Seg::Key(key.clone()));
                        Expr { kind: ExprKind::Index { base: Box::new(base.clone()), key: Box::new(key), optional: false }, span }
                    } else {
                        let key = self.property_key(&prop.key, false)?;
                        let key_span = self.span(prop.key.span());
                        read.push(Seg::Field(key.clone(), key_span));
                        Expr { kind: ExprKind::Field { base: Box::new(base.clone()), name: Name { text: key, span: key_span }, optional: false }, span }
                    };
                    self.destructure(&prop.value, part, decl, stmts)?;
                }
                if let Some(rest) = &o.rest {
                    // The record without each key read.
                    let mut without = base;
                    for seg in read {
                        without = match seg {
                            Seg::Field(name, span) => call("without_field", vec![arg(without), named("name", Expr { kind: ExprKind::Text(name), span })], span),
                            Seg::Key(k) => call("remove", vec![arg(without), arg(k)], at),
                        };
                    }
                    self.destructure(&rest.argument, without, decl, stmts)?;
                }
                Ok(())
            }
            js::BindingPattern::ArrayPattern(a) => {
                // `[a, b] = [b, a]`: each item bound as it is, and no list made.
                if a.rest.is_none()
                    && let ExprKind::List(items) = &value.kind
                {
                    let items = items.clone();
                    for (i, el) in a.elements.iter().enumerate() {
                        if let Some(el) = el {
                            let item = items.get(i).cloned().unwrap_or_else(|| absent(at));
                            self.destructure(el, item, decl, stmts)?;
                        }
                    }
                    return Ok(());
                }
                let base = self.once(value, at, stmts);
                match &a.rest {
                    None => {
                        for (i, el) in a.elements.iter().enumerate() {
                            if let Some(el) = el {
                                let index = Expr { kind: ExprKind::Number { value: i as f64, text: i.to_string() }, span: self.span(el.span()) };
                                self.destructure(el, call("get", vec![arg(base.clone()), arg(index)], self.span(el.span())), decl, stmts)?;
                            }
                        }
                    }
                    Some(rest) => {
                        // `[first, ...rest]` is `head` and `tail`; `[a, b, ...rest]` is `tail` twice.
                        let mut list = base;
                        let n = a.elements.len();
                        for (i, el) in a.elements.iter().enumerate() {
                            if let Some(el) = el {
                                self.destructure(el, call("head", vec![arg(list.clone())], self.span(el.span())), decl, stmts)?;
                            }
                            let tail = call("tail", vec![arg(list)], at);
                            list = if i + 1 < n { self.once(tail, at, stmts) } else { tail };
                        }
                        self.destructure(&rest.argument, list, decl, stmts)?;
                    }
                }
                Ok(())
            }
        }
    }

    /// `ts` bound to `value`: a `const`'s one name, a `let`'s first, or an assignment's new one.
    fn bind_name(&mut self, ts: &str, span: Span, value: Expr, decl: Decl, stmts: &mut Vec<Stmt>) -> R<()> {
        if decl == Decl::Assign {
            return self.new_version(ts, span, value, stmts, false);
        }
        let value = self.operands_first(value, stmts)?;
        let name = self.fresh(ts);
        self.note_call(&name, &value, span);
        stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: name.clone(), span }, value }, span, after: None });
        self.bind_local(ts, if decl == Decl::Let { Local::Var(Some(name)) } else { Local::Bound(name) });
        Ok(())
    }

    /// `ts` given a new value: a `let`'s or `var`'s assignment, or a local changed in place
    /// (`mutation`, which a `const` may be too). Either is a new name for the new value (§5).
    fn new_version(&mut self, ts: &str, span: Span, value: Expr, stmts: &mut Vec<Stmt>, mutation: bool) -> R<()> {
        let Some(depth) = self.scopes.iter().rposition(|s| s.contains_key(ts)) else {
            return fail(
                span,
                if self.imports.contains_key(ts) {
                    format!("\"{ts}\" is imported, and stays what it is: give a value of its own a name of its own")
                } else if self.defs.contains_key(ts) || self.consts.contains_key(ts) {
                    format!("\"{ts}\" is defined at the top level, and stays what it is")
                } else {
                    format!("unknown name \"{ts}\": declare it with let first")
                },
            );
        };
        let kept = match &self.scopes[depth][ts] {
            Local::Var(None) if mutation => return fail(span, format!("\"{ts}\" has no value to change yet")),
            Local::Var(_) => false,
            Local::Bound(_) if mutation => true,
            Local::Bound(_) if self.frame.params.contains(ts) => return fail(span, format!("\"{ts}\" is a parameter, which stays what it was passed: give the new value a name of its own")),
            Local::Bound(_) => return fail(span, format!("\"{ts}\" is a const: declare it with let to give it a new value")),
            Local::Alias(_) => return fail(span, format!("\"{ts}\" is a part of what the handler received, which stays what it is: give the new value a name of its own")),
        };
        let value = self.operands_first(value, stmts)?;
        let name = self.fresh(ts);
        self.note_call(&name, &value, span);
        stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: name.clone(), span }, value }, span, after: None });
        self.scopes[depth].insert(ts.to_string(), if kept { Local::Bound(name) } else { Local::Var(Some(name)) });
        Ok(())
    }

    /// A `switch` case's value of a local made of steps that can fail and of nothing that does
    /// something (`r = 1 / v`, a calculation since stage 3 step 6; a comparison, a read of a
    /// part), tied to its case alone and read once, by the value the `switch` joins (`join`):
    /// written back into that case, where lower.rs ties its steps to the case being taken
    /// (`taken_when`), as it ties a ternary's arm's. Bound on a line of its own, tied to
    /// the case, the printer wrote what the lowering made of it so: `const guard = op === "inv" ?
    /// true : undefined` and an `if` of its own above the `switch`, not the `switch` as written.
    /// One tied to more than its case (an outer `if`'s condition, the returns above it, a wait)
    /// stays bound: the join's case holds its own condition alone.
    fn place_in_arms(&self, stmts: &mut Vec<Stmt>) {
        'again: loop {
            for i in 0..stmts.len() {
                let StmtKind::Bind { name, value } = &stmts[i].kind else { continue };
                let Some(Expr { kind: ExprKind::Binary { op: BinOp::When, lhs, rhs: cond }, .. }) = &stmts[i].after else { continue };
                if !matches!(lhs.kind, ExprKind::Bool(true)) || !can_fail(value, &self.frame.there) || self.contains_sink(value) || self.calls_function(value) || self.holds_read(value) {
                    continue;
                }
                let (name, value, cond) = (name.text.clone(), value.clone(), (**cond).clone());
                if uses(stmts, &name) != 1 {
                    continue;
                }
                for j in i + 1..stmts.len() {
                    let StmtKind::Bind { value: joined, .. } = &mut stmts[j].kind else { continue };
                    if into_arm(joined, &name, &cond, &value) {
                        stmts.remove(i);
                        continue 'again;
                    }
                }
            }
            return;
        }
    }

    /// A binding of a call that does something, made under a condition: tied to it if nothing
    /// reads the binding ([`Self::settle`]).
    /// So is a step that can fail (a parse, S2), in every handler and function, in a `try` too:
    /// under an `if` not taken JavaScript doesn't run it, so it doesn't fail there, outside a
    /// `try` where one ends the lines (lower.rs `chain_past`) and in one, whose catch runs where
    /// a step in it failed (`caught`, stage 3 step 4c). A read of the host's is tied in every
    /// handler, in a `try` too: it is asked where its line is reached, as JavaScript asks it (S2
    /// 4), so under an `if` not taken in a websocket's `try` it isn't asked.
    fn note_call(&mut self, name: &str, value: &Expr, span: Span) {
        if (self.contains_sink(value) || self.calls_function(value) || self.holds_read(value) || can_fail(value, &self.frame.there))
            && let Some(trigger) = self.trigger(span)
        {
            self.frame.guarded_calls.push((name.to_string(), trigger));
        }
    }

    /// Whether `e` calls a function of the flow's. One whose body writes or calls is a node with
    /// a trigger, like a leaf that does; which it is the lowering knows, where the function's body
    /// is lowered (lower.rs `stmt`), so under a condition a call of any function is tied to the
    /// condition, and the tie holds whatever in its body there is to hold.
    ///
    /// A list method's function is one too (`xs.map((x) => keep(x))`, `xs.map(keep)`): the list
    /// method's call takes its trigger and passes it to each item's application (lower.rs
    /// `hands_out`), so it is tied as a call of the function is.
    ///
    /// A `js()` function's call is one too (R199): it takes a trigger and fails where its body
    /// throws, so bound under an `if` or below a `return` that answered it is made only there, as
    /// JavaScript calls it; tied to the handler alone, it threw on the path the text skips.
    fn calls_function(&self, e: &Expr) -> bool {
        let mut found = false;
        walk(&mut e.clone(), &mut |x| {
            found |= match &x.kind {
                ExprKind::Call { callee, .. } => self.defs.contains_key(&callee.text),
                ExprKind::Name(n) => self.defs.contains_key(n),
                _ => false,
            };
            true
        });
        found
    }

    /// Whether `e` makes a call the host answers: a request, an action called or started, a
    /// send, a write.
    fn contains_sink(&self, e: &Expr) -> bool {
        let mut found = false;
        walk(&mut e.clone(), &mut |x| {
            // An action started (`payout(x)`, read as `start`): done when the run reaches it, like
            // a request.
            found |= matches!(&x.kind, ExprKind::Call { callee, .. } if callee.text == "start");
            if let ExprKind::Method { receiver, method, .. } = &x.kind {
                let m = method.text.as_str();
                // A log line (`console.warn(…)`, read as `@log`) is a call the host answers: written only
                // when the run reaches it, so under a condition it is tied to it.
                found |= receiver.text == "http"
                    || receiver.text == "@log"
                    || self.imports.values().any(|n| match n {
                        Noun::Action { flow, .. } => super::lower::call_noun(flow) == receiver.text,
                        Noun::Declared(kind, name) if *name == receiver.text => match *kind {
                            "channel" => matches!(m, "send" | "pipe"),
                            "mail" | "queue" => m == "send",
                            "collection" => matches!(m, "put" | "delete"),
                            "folder" => matches!(m, "put" | "delete" | "copy" | "create" | "create_copy"),
                            "database" => matches!(m, "exec" | "insert" | "update" | "delete"),
                            _ => false,
                        },
                        _ => false,
                    });
            }
            // A list method's function makes what it makes once per item: the call makes it.
            true
        });
        found
    }

    /// A statement for its effect: a write, a delete, a change to a local, or a call that does
    /// something. Under a condition, a write's value, a deleted key or a call's trigger is
    /// guarded by it, so nothing is done when it doesn't hold.
    fn effect(&mut self, e: &js::Expression, stmts: &mut Vec<Stmt>, start: usize) -> R<()> {
        let at = self.span(e.span());
        match self.unwrap(e) {
            js::Expression::AssignmentExpression(a) => self.assignment(a, stmts, start),
            js::Expression::UpdateExpression(u) => {
                let place = self.place(&u.argument)?;
                let old = self.held_or_zero(&place, at)?;
                self.write_place(place, stepped(u.operator, old, at), at, stmts, start)
            }
            js::Expression::UnaryExpression(u) if u.operator == js::UnaryOperator::Delete => self.delete(u, stmts),
            js::Expression::CallExpression(c) if let Some((ts, method)) = self.local_method(c) => self.mutate(c, &ts, &method, stmts),
            js::Expression::CallExpression(c) if let Some((ts, name, method)) = self.date_mutation(c) => self.set_date(c, &ts, name, &method, stmts),
            js::Expression::CallExpression(c) if let Some(ts) = self.assigned_local(c) => self.assign_into(c, &ts, stmts),
            js::Expression::CallExpression(_) if let Some(js::Expression::Identifier(t)) = self.frozen_call(e).and_then(|a| a.as_expression()).map(|x| self.unwrap(x)) && self.lookup(t.name.as_str()).is_some() => {
                self.mark_frozen(t.name.as_str());
                Ok(())
            }
            other => {
                let value = self.expr(other)?;
                // `fin(req.json.k ?? "none")`: its operands first, in a try block, a call of a
                // function as a step's.
                let value = self.operands_first(value, stmts)?;
                if !self.frame.trying.is_empty() && (!self.contains_sink(&value) || self.fallible(&value)) {
                    // `parse(x)` alone, in a try block: bound, so the lines below wait for it not
                    // failing, as JavaScript's would throw there; so a request alone, whose
                    // failure runs the catch (stage 3 step 4c), and the lines below skip it, as
                    // past a `fetch` that rejected. A call of a function that does something, or
                    // a request, is kept where it is reached, as any binding of one nothing reads
                    // (`note_call`): the try's test was once what it gave, and kept it so; since
                    // stage 3 step 4c it is what failed, and nothing else reads the binding.
                    let named = self.tried(value.clone(), stmts);
                    if let ExprKind::Name(n) = &named.kind {
                        let n = n.clone();
                        self.note_call(&n, &value, at);
                    }
                    return Ok(());
                }
                let after = if self.contains_sink(&value) || self.calls_function(&value) { self.trigger(at) } else { None };
                stmts.push(Stmt { kind: StmtKind::Expr(value), span: at, after });
                Ok(())
            }
        }
    }

    /// `target = value`, or `target op= value`.
    fn assignment(&mut self, a: &js::AssignmentExpression, stmts: &mut Vec<Stmt>, start: usize) -> R<()> {
        use js::AssignmentOperator as A;
        let at = self.span(a.span);
        // `%=`, `**=` and the bitwise ones: their operator's leaf.
        let number = a.operator.to_binary_operator().and_then(number_operator);
        let op = match a.operator {
            A::Assign => None,
            A::Addition => Some(BinOp::Add),
            A::Subtraction => Some(BinOp::Sub),
            A::Multiplication => Some(BinOp::Mul),
            A::Division => Some(BinOp::Div),
            A::LogicalNullish => Some(BinOp::Coalesce),
            A::LogicalOr => Some(BinOp::Or),
            A::LogicalAnd => Some(BinOp::And),
            _ if number.is_some() => None,
            op => return fail(at, format!("{} isn't an operator Holon has", op.as_str())),
        };
        let Some(target) = a.left.as_simple_assignment_target() else {
            return self.assign_pattern(&a.left, &a.right, stmts);
        };
        let place = self.place(target)?;
        // `d = new Date(x)`: `d` is a Date again.
        if op.is_none()
            && number.is_none()
            && let Place::Local(ts, _) = &place
            && let Some(n) = self.new_date(&a.right)
        {
            let ts = ts.clone();
            let value = self.date_value(n)?;
            self.flush_updates(stmts, stmts.len(), start)?;
            self.write_place(place, value, at, stmts, start)?;
            self.mark_date(&ts);
            return Ok(());
        }
        // `x += …` reads x before what it adds, as JavaScript does: a `++` in it counts after.
        let old = if op.is_some() || number.is_some() { Some(self.read_place(&place, at)?) } else { None };
        let rhs = self.expr(&a.right)?;
        // What a `++` in the target's key or in the value did is done before the write.
        self.flush_updates(stmts, stmts.len(), start)?;
        let value = match (op, old) {
            (Some(op), Some(old)) => binary(op, old, rhs),
            (None, Some(old)) => {
                let (name, params) = number.expect("an operator's leaf");
                leaf(name, params, vec![old, rhs], at)
            }
            _ => {
                if self.share(&a.right)
                    && let Place::Local(ts, _) = &place
                {
                    let ts = ts.clone();
                    self.write_place(place, rhs, at, stmts, start)?;
                    self.share_name(&ts);
                    return Ok(());
                }
                rhs
            }
        };
        self.write_place(place, value, at, stmts, start)
    }

    /// `[a, b] = [b, a]`, `({ total } = order)`: each name given its part, as a `let`'s new value.
    fn assign_pattern(&mut self, target: &js::AssignmentTarget, value: &js::Expression, stmts: &mut Vec<Stmt>) -> R<()> {
        let pattern = self.target_pattern(target)?;
        let v = self.expr(value)?;
        self.destructure_target(&pattern, v, stmts)
    }

    /// An assignment's pattern, its targets each a name: one that writes is refused (§12).
    fn target_pattern(&mut self, t: &js::AssignmentTarget) -> R<TargetPattern> {
        let at = self.span(t.span());
        let writes = || fail(at, "a pattern that writes is refused: bind the name, then write it");
        Ok(match t {
            js::AssignmentTarget::AssignmentTargetIdentifier(i) => TargetPattern::Name(i.name.to_string(), self.span(i.span)),
            js::AssignmentTarget::ArrayAssignmentTarget(a) => {
                let mut items = Vec::new();
                for el in &a.elements {
                    items.push(match el {
                        None => None,
                        Some(el) => Some(self.target_default(el)?),
                    });
                }
                let rest = match &a.rest {
                    Some(r) => Some(Box::new(self.target_pattern(&r.target)?)),
                    None => None,
                };
                TargetPattern::List(items, rest, at)
            }
            js::AssignmentTarget::ObjectAssignmentTarget(o) => {
                let mut fields = Vec::new();
                for p in &o.properties {
                    match p {
                        js::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(i) => {
                            let name = i.binding.name.to_string();
                            let span = self.span(i.binding.span);
                            let mut pattern = TargetPattern::Name(name.clone(), span);
                            if let Some(init) = &i.init {
                                pattern = TargetPattern::Default(Box::new(pattern), self.expr(init)?);
                            }
                            fields.push((name, span, pattern));
                        }
                        js::AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                            let key = self.property_key(&p.name, p.computed)?;
                            fields.push((key, self.span(p.name.span()), self.target_default(&p.binding)?));
                        }
                    }
                }
                if let Some(r) = &o.rest {
                    return fail(self.span(r.span), "a rest in an assignment's pattern comes in a later slice: declare it, const { a, ...rest } = r");
                }
                TargetPattern::Record(fields, at)
            }
            _ => return writes(),
        })
    }

    fn target_default(&mut self, t: &js::AssignmentTargetMaybeDefault) -> R<TargetPattern> {
        match t {
            js::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(d) => {
                let inner = self.target_pattern(&d.binding)?;
                Ok(TargetPattern::Default(Box::new(inner), self.expr(&d.init)?))
            }
            other => match other.as_assignment_target() {
                Some(t) => self.target_pattern(t),
                None => fail(self.span(other.span()), "a pattern that writes is refused: bind the name, then write it"),
            },
        }
    }

    fn destructure_target(&mut self, p: &TargetPattern, value: Expr, stmts: &mut Vec<Stmt>) -> R<()> {
        match p {
            TargetPattern::Name(ts, span) => self.new_version(ts, *span, value, stmts, false),
            TargetPattern::Default(inner, fallback) => {
                let span = value.span;
                self.destructure_target(inner, binary_at(BinOp::Fallback, value, fallback.clone(), span), stmts)
            }
            TargetPattern::Record(fields, at) => {
                let base = self.once(value, *at, stmts);
                for (key, span, pattern) in fields {
                    let part = Expr { kind: ExprKind::Field { base: Box::new(base.clone()), name: Name { text: key.clone(), span: *span }, optional: false }, span: *span };
                    self.destructure_target(pattern, part, stmts)?;
                }
                Ok(())
            }
            TargetPattern::List(items, rest, at) => {
                if rest.is_none()
                    && let ExprKind::List(values) = &value.kind
                {
                    // `[a, b] = [b, a]`: no node, two new names, each value read before either is set.
                    let values = values.clone();
                    for (i, item) in items.iter().enumerate() {
                        if let Some(item) = item {
                            self.destructure_target(item, values.get(i).cloned().unwrap_or_else(|| absent(*at)), stmts)?;
                        }
                    }
                    return Ok(());
                }
                let base = self.once(value, *at, stmts);
                match rest {
                    None => {
                        for (i, item) in items.iter().enumerate() {
                            if let Some(item) = item {
                                let index = Expr { kind: ExprKind::Number { value: i as f64, text: i.to_string() }, span: *at };
                                self.destructure_target(item, call("get", vec![arg(base.clone()), arg(index)], *at), stmts)?;
                            }
                        }
                    }
                    Some(rest) => {
                        let mut list = base;
                        let n = items.len();
                        for (i, item) in items.iter().enumerate() {
                            if let Some(item) = item {
                                self.destructure_target(item, call("head", vec![arg(list.clone())], *at), stmts)?;
                            }
                            let tail = call("tail", vec![arg(list)], *at);
                            list = if i + 1 < n { self.once(tail, *at, stmts) } else { tail };
                        }
                        self.destructure_target(rest, list, stmts)?;
                    }
                }
                Ok(())
            }
        }
    }

    /// What an assignment's target is.
    fn place(&mut self, t: &js::SimpleAssignmentTarget) -> R<Place> {
        let at = self.span(t.span());
        match t {
            js::SimpleAssignmentTarget::AssignmentTargetIdentifier(i) => Ok(Place::Local(i.name.to_string(), self.span(i.span))),
            js::SimpleAssignmentTarget::StaticMemberExpression(m) if self.is_state(&m.object) => Ok(Place::State(m.property.name.to_string(), self.span(m.property.span))),
            js::SimpleAssignmentTarget::ComputedMemberExpression(m) if self.is_state(&m.object) => fail(at, "a state key is a name: state.hits = …; a key computed is a collection's, notes[k] = …"),
            js::SimpleAssignmentTarget::ComputedMemberExpression(m) if let Some(collection) = self.store_name(&m.object) => {
                let key = self.expr(&m.expression)?;
                Ok(Place::Store(collection, self.span(m.object.span()), key))
            }
            js::SimpleAssignmentTarget::StaticMemberExpression(_) | js::SimpleAssignmentTarget::ComputedMemberExpression(_) => {
                let m = t.as_member_expression().expect("a member");
                self.member_place(m)
            }
            _ => fail(at, "only state, a collection, a folder or a local is written: state.k = v, notes[k] = v, x = v"),
        }
    }

    /// A field or an item of a local, as the target of a change in place: `order.total`,
    /// `counts[k]`, `a.b.c`.
    fn member_place(&mut self, m: &js::MemberExpression) -> R<Place> {
        let mut path = Vec::new();
        let mut m = m;
        loop {
            let object = match m {
                js::MemberExpression::StaticMemberExpression(s) => {
                    path.push(Seg::Field(s.property.name.to_string(), self.span(s.property.span)));
                    &s.object
                }
                js::MemberExpression::ComputedMemberExpression(c) => {
                    path.push(Seg::Key(self.expr(&c.expression)?));
                    &c.object
                }
                js::MemberExpression::PrivateFieldExpression(p) => return fail(self.span(p.span), "a class's private field: a flow has no classes"),
            };
            match self.unwrap(object) {
                js::Expression::Identifier(i) => {
                    return match self.lookup(i.name.as_str()) {
                        Some(Local::Bound(_) | Local::Var(Some(_))) => {
                            path.reverse();
                            Ok(Place::Member(i.name.to_string(), self.span(i.span), path))
                        }
                        Some(Local::Var(None)) => fail(self.span(i.span), format!("\"{}\" has no value to change yet", i.name)),
                        _ => fail(self.span(i.span), format!("\"{}\" isn't a local of this handler: only state, a collection, a folder or a local is written", i.name)),
                    };
                }
                other => match other.as_member_expression() {
                    Some(inner) => m = inner,
                    None => return fail(self.span(other.span()), "only a local's fields are changed in place: give the value a name first"),
                },
            }
        }
    }

    /// What `place` holds now, for `+=` and `++`. A state key this run already writes is refused:
    /// it reads as the run began, so a second change would count from there, not from the first.
    fn read_place(&mut self, place: &Place, at: Span) -> R<Expr> {
        match place {
            Place::Local(ts, span) => self.identifier(ts, *span),
            Place::State(key, _) => {
                let pending = self.frame.updates.writes.iter().any(|(p, ..)| matches!(p, Place::State(k, _) if k == key));
                if pending || self.frame.tied.contains(key) || self.frame.writes.iter().any(|(k, ..)| k == key) {
                    return fail(at, format!("state.{key} is changed again in this run, and a state key reads as the run began, so this change would count from there: change it once"));
                }
                self.state_read(key, at)
            }
            Place::Store(collection, span, key) => {
                self.check_unwritten(collection, at)?;
                Ok(Expr { kind: ExprKind::Index { base: Box::new(Expr { kind: ExprKind::Name(collection.clone()), span: *span }), key: Box::new(key.clone()), optional: false }, span: at })
            }
            Place::Member(root, span, path) => {
                let mut e = self.identifier(root, *span)?;
                for seg in path {
                    e = read_seg(e, seg, at);
                }
                Ok(e)
            }
        }
    }

    /// What `place` holds as `++` and `--` read it: an absent value is 0, a counter's start,
    /// where JavaScript's would be NaN; a null is 0 too, as JavaScript reads it (`??`).
    fn held_or_zero(&mut self, place: &Place, at: Span) -> R<Expr> {
        let held = self.read_place(place, at)?;
        let zero = Expr { kind: ExprKind::Number { value: 0.0, text: "0".into() }, span: at };
        Ok(binary_at(BinOp::Coalesce, held, zero, at))
    }

    /// `n++` or `++n` where a value goes: the value it read, or the one it made. Its change comes
    /// before the statement it is in, in the order the statement reads ([`Self::flush_updates`]):
    /// a local read after it in the statement is the new one; state and a collection are read
    /// as the run began, wherever they are read.
    fn update_value(&mut self, u: &js::UpdateExpression, span: Span) -> R<Expr> {
        if let Some(why) = self.frame.no_updates.last() {
            return fail(span, why.replace("OP", if u.operator == js::UpdateOperator::Increment { "++" } else { "--" }));
        }
        let place = self.place(&u.argument)?;
        let base = match &place {
            Place::Local(name, _) | Place::State(name, _) | Place::Store(name, ..) | Place::Member(name, ..) => self.local_name(name),
        };
        let mut binds = Vec::new();
        let old = self.held_or_zero(&place, span)?;
        let old = self.hide(old, &format!("{base}_was"), &mut binds);
        let new = stepped(u.operator, old.clone(), span);
        let new = if u.prefix { self.once(new, span, &mut binds) } else { new };
        match place {
            Place::Local(..) | Place::Member(..) => self.write_place(place, new.clone(), span, &mut binds, 0)?,
            // Made where the statement begins, as each of them is when the run ends: written,
            // a collection is no longer read in this run (§12).
            Place::State(..) | Place::Store(..) => {
                if let Place::Store(collection, ..) = &place {
                    self.frame.written.insert(collection.clone());
                }
                self.frame.updates.writes.push((place, new.clone(), span));
            }
        }
        self.frame.updates.binds.extend(binds);
        Ok(if u.prefix { new } else { old })
    }

    /// What the `++` and `--` in a statement's values did, before what the statement does: the
    /// bindings, where it begins (`at`), then the writes, in the order they were read.
    fn flush_updates(&mut self, stmts: &mut Vec<Stmt>, at: usize, start: usize) -> R<()> {
        let Updates { binds, writes } = std::mem::take(&mut self.frame.updates);
        stmts.splice(at..at, binds);
        for (place, value, span) in writes {
            self.write_place(place, value, span, stmts, start)?;
        }
        Ok(())
    }

    fn write_place(&mut self, place: Place, value: Expr, at: Span, stmts: &mut Vec<Stmt>, start: usize) -> R<()> {
        match place {
            Place::Local(ts, span) => self.new_version(&ts, span, value, stmts, false),
            Place::State(key, key_span) => self.state_write(key, value, at, key_span, stmts, start),
            Place::Store(collection, span, key) => {
                self.site(at, "writes", vec![key.clone(), value.clone()]);
                self.frame.written.insert(collection.clone());
                // A read in the key or the value is asked where the write is reached, as
                // JavaScript reads them: bound first, its binding tied to the write's conditions
                // (`note_call`). Left in place, the read was tied to the block and asked under an
                // `if` not taken (S2 4, the grids' "pk" route). Before a `try` tests it, which
                // binds it to a name of its own.
                let key = self.read_under_conditions(key, at, stmts);
                let value = self.read_under_conditions(value, at, stmts);
                // A read of a part in the key fails where JavaScript throws, which it does only
                // where the write is reached (stage 3 step 4): `if (c) notes[b.id] = v` reads no
                // `b.id` where `c` doesn't hold. Held to the conditions as the value is, the key
                // is `notes[c ? b.id : undefined]`, its read in the branch (lower.rs `branch`). So
                // is any other step in it that can fail: a comparison (step 5), a calculation
                // (step 6: tidewheel's `inputs[`…${Math.floor(random * 1000000000)}`]` in an `if`
                // below a `return`, made and failed on every path, where JavaScript makes it only
                // where the write is reached).
                let key = if reads_a_part(&key) || can_fail(&key, &self.frame.there) { self.guarded(key) } else { key };
                // Held to its key and value not failing, as a call is to its operands
                // (`operands_first`): `notes[c ?? "k"] = v` writes nothing where `c`'s read failed.
                let before = self.made_now();
                let key = self.tried(key, stmts);
                let value = self.tried(value, stmts);
                self.go_on_if_arrived(&before, stmts)?;
                let value = self.guarded(value);
                stmts.push(Stmt { kind: StmtKind::CollectionWrite { collection: Name { text: collection, span }, key, value }, span: at, after: self.held(self.after_value()) });
                Ok(())
            }
            Place::Member(root, span, path) => {
                self.check_unshared(&root, at)?;
                let base = self.identifier(&root, span)?;
                let changed = rebuilt(base, &path, Edit::Set(value), at);
                self.new_version(&root, span, changed, stmts, true)
            }
        }
    }

    /// `delete notes[k]`, or `delete order.note` on a local.
    fn delete(&mut self, u: &js::UnaryExpression, stmts: &mut Vec<Stmt>) -> R<()> {
        let at = self.span(u.span);
        let Some(m) = self.unwrap(&u.argument).as_member_expression() else {
            return fail(at, "delete takes an item of a collection or folder, or a field of a local: delete notes[k]");
        };
        if let js::MemberExpression::ComputedMemberExpression(c) = m
            && let Some(collection) = self.store_name(&c.object)
        {
            let key = self.expr(&c.expression)?;
            self.site(at, "deletes", vec![key.clone()]);
            let key = self.read_under_conditions(key, at, stmts);
            let before = self.made_now();
            let key = self.tried(key, stmts);
            self.go_on_if_arrived(&before, stmts)?;
            let key = self.guarded(key);
            self.frame.written.insert(collection.clone());
            let collection = self.name(&collection, c.object.span());
            stmts.push(Stmt { kind: StmtKind::Delete { collection, key }, span: at, after: self.held(self.after_value()) });
            return Ok(());
        }
        let Place::Member(root, span, mut path) = self.member_place(m)? else { unreachable!("a member's place") };
        self.check_unshared(&root, at)?;
        let base = self.identifier(&root, span)?;
        let last = path.pop().expect("a member has a field");
        let changed = rebuilt(base, &path, Edit::Remove(last), at);
        self.new_version(&root, span, changed, stmts, true)
    }

    /// `xs.push(…)` and the like, on a local: its name and the method's.
    fn local_method(&self, c: &js::CallExpression) -> Option<(String, String)> {
        let js::Expression::StaticMemberExpression(m) = self.unwrap(&c.callee) else { return None };
        let js::Expression::Identifier(i) = self.unwrap(&m.object) else { return None };
        let method = m.property.name.as_str();
        (MUTATORS.contains(&method) && matches!(self.lookup(i.name.as_str()), Some(Local::Bound(_) | Local::Var(_)))).then(|| (i.name.to_string(), method.to_string()))
    }

    /// `xs.push(a, b)`: `xs` is now `append(append(xs, a), b)` (§5). The other methods that
    /// change a list in place are refused as a statement, naming the list they would make.
    fn mutate(&mut self, c: &js::CallExpression, ts: &str, method: &str, stmts: &mut Vec<Stmt>) -> R<()> {
        let at = self.span(c.span);
        if IN_PLACE.contains(&method) {
            return fail(at, format!("{method} changes the list in place, which a flow's list doesn't: write the new list, {ts} = {}", value_form(ts, method)));
        }
        if method != "push" {
            return fail(at, moved(method, ts));
        }
        self.check_unshared(ts, at)?;
        let mut list = self.identifier(ts, at)?;
        for item in self.positional(&c.arguments)? {
            list = call("append", vec![arg(list), item], at);
        }
        self.new_version(ts, at, list, stmts, true)
    }

    /// A state key's value read: what it held when the run began, as a write is made when the
    /// run ends (§6).
    fn state_read(&mut self, key: &str, at: Span) -> R<Expr> {
        self.state_keys.insert(key.to_string());
        Ok(Expr { kind: ExprKind::State(key.to_string()), span: at })
    }

    fn check_unwritten(&self, collection: &str, at: Span) -> R<()> {
        if self.frame.written.contains(collection) {
            return fail(at, format!("{collection} is read after this run writes to it, and a write is made when the run ends: use the value written"));
        }
        Ok(())
    }

    /// A local changed in place must be its own: one another name, a record or a write holds
    /// too would change behind them (§12).
    fn check_unshared(&self, ts: &str, at: Span) -> R<()> {
        if self.frame.params.contains(ts) {
            return fail(at, format!("\"{ts}\" is a parameter, which a change in place would change for whoever passed it too: copy it first, const copy = {{ ...{ts} }}"));
        }
        if matches!(self.lookup(ts), Some(Local::Bound(n) | Local::Var(Some(n))) if self.frame.frozen.contains(&n)) {
            return fail(at, format!("\"{ts}\" is frozen, and a change in place would throw in JavaScript: write a new record, const copy = {{ ...{ts}, k: v }}"));
        }
        let held = match self.lookup(ts) {
            Some(Local::Bound(n) | Local::Var(Some(n))) => self.frame.shared.contains(&n),
            _ => false,
        };
        if held {
            return fail(at, format!("\"{ts}\" is held elsewhere too (by another name, a record or a write), which a change in place would change behind it: copy it first, const copy = [...{ts}] or {{ ...{ts} }}"));
        }
        Ok(())
    }

    /// Whether `e` is a local named as it is (`b = a`, `{ items }`, `state.k = xs`), which then
    /// holds what another does: it is marked so, and `true` returned.
    fn share(&mut self, e: &js::Expression) -> bool {
        match self.unwrap(e) {
            js::Expression::Identifier(i) => self.share_name(i.name.as_str()),
            _ => false,
        }
    }

    fn share_name(&mut self, ts: &str) -> bool {
        match self.lookup(ts) {
            Some(Local::Bound(n) | Local::Var(Some(n))) => {
                self.frame.shared.insert(n);
                true
            }
            _ => false,
        }
    }

    /// `state.k = v`: what the key holds is `v` where this point is reached and what it held
    /// otherwise, written once, where its value is last settled (§5).
    fn state_write(&mut self, key: String, value: Expr, at: Span, key_span: Span, stmts: &mut Vec<Stmt>, start: usize) -> R<()> {
        self.site(at, "writes", vec![value.clone()]);
        if let Some(s) = self.sites[self.frame.sites..].iter_mut().rev().find(|s| s.at == at && s.does == "writes") {
            s.key = Some(key.clone());
        }
        self.state_keys.insert(key.clone());
        // Above the returns before the first wait, and again past the wait: a run that returned
        // keeps the first value, which the text, writing the key's value once, can't show.
        if self.frame.waited.is_some() && self.frame.early.written.as_ref().is_some_and(|ks| ks.contains(&key)) {
            return fail(at, format!("state.{key} is written above the returns before the action's first wait and again after the wait, so a run that returned there keeps the first value: the text can't show that as written. Write it once, above the returns or after the wait"));
        }
        let before = self.made_now();
        let value = self.tried(value, stmts);
        self.go_on_if_arrived(&before, stmts)?;
        let twice = || fail(at, format!("state.{key} is written twice, in an if (… !== undefined) and elsewhere: a run writes a key once"));
        if let Some(after) = self.after_guard() {
            if self.frame.writes.iter().any(|(k, ..)| *k == key) || self.frame.tied.contains(&key) {
                return twice();
            }
            let value = self.guarded(value);
            self.frame.tied.insert(key.clone());
            stmts.push(Stmt { kind: StmtKind::StateWrite { key: Name { text: key, span: key_span }, value }, span: at, after: self.held(Some(after)) });
            return Ok(());
        }
        if self.frame.tied.contains(&key) {
            return twice();
        }
        self.update_write(key, value, at, key_span, stmts, start)
    }

    /// What `key` holds now, `value` where this point is reached and what it held before
    /// otherwise: each write under a condition chooses inside the one before it, so a key written
    /// under conditions again and again holds a value nested as deep as it is written, refused past
    /// [`WRITTEN_DEPTH`].
    fn update_write(&mut self, key: String, value: Expr, at: Span, key_span: Span, stmts: &mut Vec<Stmt>, start: usize) -> R<()> {
        let i = self.frame.writes.iter().position(|(k, ..)| *k == key);
        let old = i.map(|i| self.frame.writes[i].1.clone());
        let value = match conj(self.frame.guards[start..].iter().filter_map(|g| if let Guard::Live(c) = g { Some(c.clone()) } else { None })) {
            Some(live) => {
                // Written before under the same returns not taken, `when(v1, live)`: where they
                // hold, `v`, and elsewhere absent as before, `when(v, live)`. The text writes a
                // key's value once (print.rs `early_answers`), so two writes past the returns
                // before a wait are the same flow as the last alone.
                let old = old.filter(|o| !matches!(&o.kind, ExprKind::Binary { op: BinOp::When, rhs, .. } if same(rhs, &live)));
                choose(&Choice::If(live), vec![Some(value)], old.clone(), old, at).expect("a value")
            }
            None => value,
        };
        if nests_past(&value, WRITTEN_DEPTH) {
            return fail(at, format!("state.{key}'s value, each write under a condition chosen inside the one before, nests more than {WRITTEN_DEPTH} levels deep: work it out first, and write it once"));
        }
        match i {
            Some(i) => self.frame.writes[i] = (key.clone(), value.clone(), key_span),
            None => self.frame.writes.push((key.clone(), value.clone(), key_span)),
        }
        if self.frame.depth == 0 {
            stmts.retain(|s| !matches!(&s.kind, StmtKind::StateWrite { key: k, .. } if k.text == key));
            // Past a wait, written once it is answered.
            stmts.push(Stmt { kind: StmtKind::StateWrite { key: Name { text: key, span: key_span }, value }, span: at, after: self.held(self.waited()) });
        }
        Ok(())
    }

    /// What reaches the statement being read, in the order the run meets it
    /// ([`super::reached`]): how the body's run began, then each condition and each statement
    /// before it, as read. Today's ways of holding a step back each read a part of this (`live`,
    /// `trigger`, `held`); this reads it all, and is only recorded.
    fn reached_here(&self) -> Vec<Atom> {
        let mut path = vec![self.frame.entry.clone().unwrap_or(Atom::Entry)];
        let mut marks = self.frame.marks.iter().peekable();
        for (i, g) in self.frame.guards.iter().enumerate() {
            // A mark made with `i` guards standing was met before the guard at `i`.
            while let Some((_, m)) = marks.next_if(|(at, _)| *at <= i) {
                path.push(m.clone());
            }
            path.push(match g {
                Guard::Branch(c) => Atom::Holds { why: Why::Branch, test: c.clone() },
                Guard::Live(c) => Atom::Holds { why: Why::NotReturned, test: c.clone() },
                Guard::Arrived(c) => Atom::Holds { why: Why::Arrived, test: c.clone() },
                Guard::After(x) => Atom::Holds { why: Why::Present, test: has_value(x.clone()) },
            });
        }
        path.extend(marks.map(|(_, m)| m.clone()));
        path
    }

    /// A doing site at `at`, reached as the statement being read is. A part read twice is
    /// recorded once, as last read.
    fn site(&mut self, at: Span, does: &'static str, needs: Vec<Expr>) {
        let site = Site { at, does, within: self.frame.body, path: self.reached_here(), needs, key: None };
        match self.sites[self.frame.sites..].iter_mut().rev().find(|s| s.at == at && s.does == does) {
            Some(s) => *s = site,
            None => self.sites.push(site),
        }
    }

    /// Something the statements read after this point are reached through, beside the guards.
    fn mark(&mut self, atom: Atom) {
        let at = self.frame.guards.len();
        self.frame.marks.push((at, atom));
    }

    /// `read`, a part that runs where `runs` holds: an arm of `?:`, `&&`, `||` or `??`.
    fn arm<T>(&mut self, runs: Expr, read: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        self.mark(Atom::Holds { why: Why::Arm, test: runs });
        let r = read(self);
        self.frame.marks.pop();
        r
    }

    /// What `e` does, if it does something the run asks for or makes: a function of the flow's
    /// entered, an action started or another flow's called, a request, a log line, a send, a
    /// write, a read of state or of what the flow declares, a wait.
    fn doing(&self, e: &Expr) -> Option<&'static str> {
        match &e.kind {
            ExprKind::Call { callee, .. } if callee.text == "start" => Some("starts"),
            ExprKind::Call { callee, .. } if matches!(self.defs.get(&callee.text), Some(Def::Holon { .. })) => Some("enters"),
            ExprKind::Await { .. } => Some("waits"),
            ExprKind::State(_) => Some("reads state"),
            // Only an index or a method reads (`reads_here`): the nouns are gathered for those
            // alone, not for every expression read.
            ExprKind::Index { .. } | ExprKind::Method { .. } if reads_here(e, &self.read_nouns()) => Some("reads"),
            ExprKind::Index { .. } => None,
            ExprKind::Method { receiver, method, .. } => {
                let m = method.text.as_str();
                match receiver.text.as_str() {
                    "http" => return Some("requests"),
                    "@log" => return Some("logs"),
                    _ => {}
                }
                self.imports.values().find_map(|n| match n {
                    Noun::Action { flow, .. } if super::lower::call_noun(flow) == receiver.text => Some("calls"),
                    Noun::Declared(kind, name) if *name == receiver.text => match (*kind, m) {
                        ("channel", "send" | "pipe") | ("mail" | "queue", "send") => Some("sends"),
                        _ if writes_method(kind, m) => Some("writes"),
                        _ => None,
                    },
                    _ => None,
                })
            }
            _ => None,
        }
    }

    /// Every branch's condition and every `return` not taken, that the statement being read
    /// runs under.
    fn live(&self) -> Option<Expr> {
        conj(self.frame.guards.iter().filter_map(|g| match g {
            Guard::Branch(c) | Guard::Live(c) | Guard::Arrived(c) => Some(c.clone()),
            Guard::After(_) => None,
        }))
    }

    /// What an `if (x !== undefined)` around the statement waits for.
    fn after_guard(&self) -> Option<Expr> {
        self.frame.guards.iter().find_map(|g| if let Guard::After(x) = g { Some(x.clone()) } else { None })
    }

    /// What the statement's writes and calls wait for: what an `if (x !== undefined)` around it
    /// waits for, else, past a wait, what the wait gave. Inside such an `if` past a wait, `x` is
    /// made after the wait ([`Self::after_block`]), so it waits for it too.
    fn after_value(&self) -> Option<Expr> {
        self.after_guard().or_else(|| self.waited())
    }

    /// Past an action's first wait, that none of the returns before it was taken (`!t1 && …`):
    /// none where there is no wait, or no return before it.
    fn not_returned(&self) -> Option<Expr> {
        let w = self.frame.waited.as_ref()?;
        conj(self.frame.guards.iter().take(w.guards).filter_map(|g| if let Guard::Live(c) = g { Some(c.clone()) } else { None }))
    }

    /// What a write waits for (`after`), held to the returns before the first wait not taken
    /// ([`Self::not_returned`]). Tied to the wait alone, a write asked for the wait in a run that
    /// had answered before it (a guard reads its test first, and an `after` was read whatever the
    /// returns did), and the server parked that run there, its answer given.
    fn held(&self, after: Option<Expr>) -> Option<Expr> {
        let after = after?;
        Some(match self.not_returned() {
            Some(l) => when(after, l),
            None => after,
        })
    }

    /// A write's value under the conditions it runs under: absent, so not written, when they
    /// don't hold.
    fn guarded(&self, value: Expr) -> Expr {
        match self.live() {
            // Where the text says it: the value's own place, not a span from it to the
            // conditions, which may be written before it (a `try`'s).
            Some(c) => Expr { span: value.span, ..when(value, c) },
            None => value,
        }
    }

    /// What a call's trigger is tied to: what it waits for, guarded by the conditions it runs
    /// under, so it isn't made when they don't hold.
    fn trigger(&self, at: Span) -> Option<Expr> {
        // Past a wait, its value where the statement is: what is made of it is the statement's.
        let after = self.after_guard().or_else(|| self.waited().map(|w| Expr { span: at, ..w }));
        // The returns before the first wait not taken hold the rest from outside, as they hold a
        // write ([`Self::held`]), not joined with the branch's conditions: `if (c) send(…)` past
        // the wait is then the flow `const g = c ? go : undefined` and `if (g !== undefined)
        // send(…)` is, the form the printer writes it in. Joined (`when(go, L && c)` against
        // `when(when(go, c), L)`), the text read back as another flow (found by print.rs's
        // `same_actions`, 2026-11-20).
        let first = self.frame.waited.as_ref().map_or(0, |w| w.guards);
        let inner = conj(self.frame.guards.iter().enumerate().filter_map(|(i, g)| match g {
            Guard::Live(_) if i < first => None,
            Guard::Branch(c) | Guard::Live(c) | Guard::Arrived(c) => Some(c.clone()),
            Guard::After(_) => None,
        }));
        let made = match (after, inner) {
            (Some(x), Some(c)) => Some(when(x, c)),
            (Some(x), None) => Some(x),
            (None, Some(c)) => Some(when(Expr { kind: ExprKind::Bool(true), span: at }, c)),
            (None, None) => None,
        };
        match self.not_returned() {
            Some(l) => Some(when(made.unwrap_or(Expr { kind: ExprKind::Bool(true), span: at }), l)),
            None => made,
        }
    }

    /// `if (c) … else …`: each branch read under its condition, then each name and state key
    /// they change holds `if c then a else b` (§5).
    fn if_statement(&mut self, f: &js::IfStatement, block: Block, stmts: &mut Vec<Stmt>, start: usize) -> R<Ret> {
        let at = self.span(f.span);
        if self.ties(f)
            && let Some(x) = self.present(&f.test)?
        {
            return self.after_block(f, x, block, stmts, at);
        }
        let cond = self.cond(&f.test)?;
        // A `++` in the condition counts before either branch, which reads what it made.
        self.flush_updates(stmts, stmts.len(), start)?;
        let cond = self.hide(cond, "cond", stmts);
        if let ExprKind::Name(n) = &cond.kind {
            self.frame.tests.insert(n.clone());
        }
        // A condition with no value runs neither branch (§6.4).
        let branches = vec![(Guard::Branch(cond.clone()), Some(statements_of(&f.consequent))), (Guard::Branch(no_case(&cond)), f.alternate.as_ref().map(statements_of))];
        let mut paths = self.branches(branches, block, stmts)?;
        let b = paths.pop().expect("an else");
        let a = paths.pop().expect("a then");
        let ret = ret_if(&cond, &a.ret, &b.ret);
        self.join(&Choice::If(cond), vec![a], b, stmts, start, at)?;
        Ok(ret)
    }

    /// `try { A } catch { B } finally { C }` (§8). A's values arriving is the block succeeding,
    /// `ok`. As JavaScript's, each line of A runs where every line above it that may fail didn't
    /// (`go_on_if_arrived`), so what A did above the line that failed is done and kept, and each
    /// name and state key holds the last assignment reached in A ([`Self::join_arrivals`]). B is
    /// read where `ok` doesn't hold, seeing what A left; each name and state key either changes
    /// holds `if ok then A's else B's`, as after an `if`. A's returns answer where `ok` holds. C is
    /// tied to neither. Without a catch, A is a block, and nothing is caught.
    fn try_statement(&mut self, t: &js::TryStatement, block: Block, stmts: &mut Vec<Stmt>, start: usize) -> R<Ret> {
        let at = self.span(t.span);
        let ret = match &t.handler {
            Some(h) => {
                // `catch (e)`: `e` the failure of the line that failed, `{name, message}` (S2 2e).
                let param = match &h.param {
                    None => None,
                    Some(p) => match &p.pattern {
                        js::BindingPattern::BindingIdentifier(id) => Some(Name { text: id.name.to_string(), span: self.span(id.span) }),
                        _ => return fail(self.span(p.span), "catch takes a name, catch (e): e.name and e.message are what failed"),
                    },
                };
                let tried = self.span(t.block.span);
                self.tries.push(tried);
                self.caught(&t.block.body, &h.body.body, block, stmts, start, at, param, tried)?
            }
            None => {
                if let Some(f) = &t.finalizer {
                    self.finallies.push((self.span(t.block.span), self.span(f.span)));
                }
                self.scopes.push(HashMap::new());
                let r = self.within(&t.block.body, block, stmts, start);
                self.scopes.pop();
                r?
            }
        };
        // C runs where the try is reached, whatever A or B returned: under the returns above the
        // try not taken, as the statement itself is (`within`), and none of A's or B's.
        if let Some(f) = &t.finalizer {
            let exits = self.frame.exits.len();
            self.scopes.push(HashMap::new());
            let r = self.within(&f.body, block, stmts, start);
            self.scopes.pop();
            if !matches!(r?, Ret::Never) || self.frame.exits.len() > exits {
                return fail(self.span(f.span), "a finally holds writes and calls: a return or a throw in it comes in a later slice");
            }
        }
        Ok(ret)
    }

    /// `try { A } catch { B }`: A read as a branch is, then `ok`, then B under its negation.
    /// `param`: `catch (e)`'s name, the failure of the block written at `block_at`.
    #[allow(clippy::too_many_arguments)]
    fn caught(&mut self, tried: &[js::Statement], catch: &[js::Statement], block: Block, stmts: &mut Vec<Stmt>, start: usize, at: Span, param: Option<Name>, block_at: Span) -> R<Ret> {
        let from = stmts.len();
        let exits = self.frame.exits.len();
        let writes = self.frame.writes.clone();
        self.frame.depth += 1;
        self.frame.trying.push(Trying { made: Vec::new(), held: BTreeMap::new(), so_far: None });
        self.scopes.push(HashMap::new());
        let ret = self.list(tried, block, stmts);
        self.scopes.pop();
        self.frame.trying.pop().expect("pushed above");
        self.frame.depth -= 1;
        let ret = ret?;
        if let Some(e) = self.frame.exits[exits..].iter().find(|e| matches!(e.kind, ExitKind::Switch { .. })) {
            return fail(e.span, "a switch that returns, inside try, comes in a later slice: set a let in it, and return after the try");
        }
        // The block succeeds where none of its steps failed, and its catch runs where one did, as
        // JavaScript's runs on whatever threw and on nothing else (stage 3 step 4c): `ok` is
        // `!has_value(failure)`, the failure of the block's steps (lower.rs `caught`, the first
        // that failed; a step not reached gives none). A value that is merely missing (a field
        // the body lacks, a function that returned nothing) is no failure, as JavaScript's
        // `undefined` throws nothing; before 4c the block tested that its values arrived, and its
        // catch ran on a missing one with `e` nothing. A return's steps are the block's
        // (`bind_answer_steps`). A function's steps (a lambda's) are its own, not the block's
        // (lower.rs `caught` reads the block's alone).
        let calls = self.call_nouns();
        let reads = self.read_nouns();
        let mut can = false;
        each_expr(&mut stmts[from..], &mut |x| {
            if matches!(x.kind, ExprKind::Lambda { .. }) {
                return false;
            }
            can |= can_fail_here(x, &self.defs, &self.failing, &calls, &reads, &self.frame.there);
            !can
        });
        if !can {
            return fail(at, "nothing in this try can fail, so its catch never runs: write its statements without it");
        }
        // What failed: read by the test, and by `catch (e)`.
        let failure = self.hide(Expr { kind: ExprKind::Caught { tried: block_at }, span: at }, "failure", stmts);
        // Not a value a `try` around this one tests: nothing where nothing failed.
        if let ExprKind::Name(n) = &failure.kind {
            let n = n.clone();
            self.unmade(&n);
        }
        let ok = Expr { kind: ExprKind::Not(Box::new(has_value(failure.clone()))), span: at };
        // Bound where the try is, and kept bound where it is read once (by the catch alone): the
        // try's own row, which the editor draws its outcome on.
        let mut ok_name = None;
        let ok = match ok.kind {
            ExprKind::Name(_) => ok,
            _ => {
                let name = self.hidden_name("ok");
                ok_name = Some(name.clone());
                self.note_call(&name, &ok, at);
                stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: name.clone(), span: at }, value: ok }, span: at, after: None });
                Expr { kind: ExprKind::Name(name), span: at }
            }
        };
        if let ExprKind::Name(n) = &ok.kind {
            let n = n.clone();
            self.unmade(&n);
        }
        // What A did where it was reached is done, as JavaScript's is: a write, a send, a start
        // or a request on a line above the one that failed is made, and one below it isn't (the
        // lines after a line that may fail are held to what it made arriving, `go_on_if_arrived`).
        // A return answers where it is reached and what it answers arrived: its conditions name
        // its branches alone, so `ok`, which tests both, says so. `ok` first, as JavaScript reads
        // the block: a return below a line that threw isn't reached, so its condition isn't read,
        // and core's `and` stops at the first false (eval.rs `choose`). Last, a condition whose
        // steps were held back by the failure (`if (!c.scope.includes(w))` below a `c.iss` that
        // failed, S2) has no value, which an `and` stops at too, and the route answered nothing
        // where JavaScript runs the catch (stage 3 step 8).
        for e in &mut self.frame.exits[exits..] {
            e.cond = conj([ok.clone()].into_iter().chain(e.cond.take()));
        }
        // B sees what A left: each name and state key as the last assignment reached in A gave
        // it ([`Self::join_arrivals`]).
        let mut a = Path { scopes: self.scopes.clone(), writes: self.frame.writes.clone(), exits: self.frame.exits.len() - exits, ret };
        // `e` in the catch alone: the failure, where one is caught.
        let shadowed = param.as_ref().map(|p| (p.text.clone(), self.scopes.last().and_then(|s| s.get(&p.text)).cloned()));
        if let Some(p) = &param {
            self.bind_local(&p.text, Local::Alias(failure.clone()));
        }
        let b = self.branches(vec![(Guard::Branch(otherwise(&ok)), Some(catch))], block, stmts);
        if let Some((name, was)) = shadowed {
            let restore = |scope: &mut HashMap<String, Local>| match &was {
                Some(l) => {
                    scope.insert(name.clone(), l.clone());
                }
                None => {
                    scope.remove(&name);
                }
            };
            if let Some(s) = self.scopes.last_mut() {
                restore(s);
            }
        }
        // And as A left it in what B left, so that the join sees no name changed.
        let mut b = b?.pop().expect("a catch");
        if let Some(p) = &param
            && let Some(s) = b.scopes.last_mut()
        {
            match a.scopes.last().and_then(|s| s.get(&p.text)).cloned() {
                Some(l) => {
                    s.insert(p.text.clone(), l);
                }
                None => {
                    s.remove(&p.text);
                }
            }
        }
        // A returns only where a return in it answers: a throw in it is caught.
        let returns = if a.exits == 0 { Ret::Never } else { a.ret.clone() };
        let ret = ret_if(&ok, &returns, &b.ret);
        // A state key is written once, where the try's list and the catch are joined: each key
        // either changed holds what it chose against its value before the try.
        self.frame.writes = writes;
        // `ok` is true or false, never nothing (`?? false` says so where it is a name): a key the
        // catch left as the block did holds that value, whichever ran.
        // A `let` given no value before the try and the failure in the catch (`let f; try { … }
        // catch (e) { f = e }`) holds the failure: where the block succeeded nothing failed, so
        // the failure is nothing there, as the `let` is (2e: how the printer names a failure).
        if let ExprKind::Name(failed) = &failure.kind {
            for d in 0..a.scopes.len().min(b.scopes.len()) {
                let set: Vec<(String, Local)> = b.scopes[d]
                    .iter()
                    .filter(|(ts, l)| {
                        matches!(a.scopes[d].get(*ts), Some(Local::Var(None)))
                            && matches!(l, Local::Var(Some(v)) if v == failed || stmts.iter().any(|s| matches!(&s.kind, StmtKind::Bind { name, value } if name.text == *v && matches!(&value.kind, ExprKind::Name(n) if n == failed))))
                    })
                    .map(|(ts, l)| (ts.clone(), l.clone()))
                    .collect();
                for (ts, l) in set {
                    a.scopes[d].insert(ts, l);
                }
            }
        }
        let sure_ok = if sure(&ok) { ok } else { binary(BinOp::Fallback, ok, Expr { kind: ExprKind::Bool(false), span: at }) };
        self.join(&Choice::If(sure_ok), vec![a], b, stmts, start, at)?;
        // `try { p = JSON.parse(t) } catch {}` tests nothing: what failed is left out, as
        // JavaScript's is, and `ok` read by nothing isn't made. It is how the printer writes a
        // step that can fail whose failure nothing answers (print.rs `caught`, S2), and, with
        // `catch (e) { failure = e }`, one whose failure is read (2e).
        if self.frame.exits.len() == exits
            && let Some(name) = ok_name
            && uses(stmts, &name) == 0
            && let Some(i) = stmts[from..].iter().position(|s| matches!(&s.kind, StmtKind::Bind { name: n, .. } if n.text == name))
        {
            stmts.remove(from + i);
        }
        // What failed, read by nothing (`catch (e)` with `e` unread, its test not needed): not
        // made. A return reads it from the frame's exits, not from `stmts`: kept while the catch
        // names `e` at all.
        if let ExprKind::Name(name) = failure.kind
            && !param.as_ref().is_some_and(|p| catch.iter().any(|s| word_in(&self.src[s.span().start as usize..s.span().end as usize], &p.text)))
            && uses(stmts, &name) == 0
            && let Some(i) = stmts[from..].iter().position(|s| matches!(&s.kind, StmtKind::Bind { name: n, .. } if n.text == name))
        {
            stmts.remove(from + i);
        }
        Ok(ret)
    }

    /// In a `try` block, a line's doing (a call, a write, a send) is made only where what can
    /// fail to its left didn't, as JavaScript reads a line left to right and throws at the part
    /// that fails: `fin(req.json.k ?? "none")` calls no `fin` where `req.json` is nothing, though
    /// `??` gives `"none"` there. Each operand of a step that does something (a function of the
    /// flow's too) that can fail and does nothing itself is bound first ([`Self::tried`]), and the
    /// line is held to it as the lines below it are ([`Self::go_on_if_arrived`]). Outside a `try`
    /// the chain holds it (lower.rs `stmt_tied`, the line's own steps to its left).
    fn operands_first(&mut self, value: Expr, stmts: &mut Vec<Stmt>) -> R<Expr> {
        if self.frame.trying.is_empty() || !(self.contains_sink(&value) || self.calls_function(&value)) {
            return Ok(value);
        }
        let before = self.made_now();
        let mut value = value;
        self.lift_operands(&mut value, stmts, &mut false);
        self.go_on_if_arrived(&before, stmts)?;
        Ok(value)
    }

    /// The names the innermost `try` block has made so far; none outside one.
    fn made_now(&self) -> BTreeSet<String> {
        self.frame.trying.last().map(|t| t.made.iter().cloned().collect()).unwrap_or_default()
    }

    /// [`Self::operands_first`]'s binding: in `e`, each operand of a step that does something
    /// that can fail and does nothing itself, bound in place, left to right; one that does
    /// something is looked into in turn. Only while nothing to its left does or reads anything
    /// (`passed`): bound above the line, it is read first, and JavaScript reads a line's parts in
    /// order, so `f(notes[k] ?? g(), req.json.line)` keeps its read of `req.json.line` where it
    /// is (its call held by nothing of it, as before). Not in a branch (`c ? f(x) : …`, the right
    /// of `&&`, `||` or `??`), where JavaScript reads it only where the branch is taken, nor in a
    /// function written in place, which is its own.
    fn lift_operands(&mut self, e: &mut Expr, stmts: &mut Vec<Stmt>, passed: &mut bool) {
        if !(self.contains_sink(e) || self.calls_function(e)) {
            *passed |= self.holds_read(e);
            return;
        }
        match &mut e.kind {
            ExprKind::Call { args, .. } | ExprKind::Method { args, .. } | ExprKind::Leaf { args, .. } | ExprKind::TextOrList { args, .. } => {
                for a in args.iter_mut() {
                    self.lift_operand(&mut a.value, stmts, passed);
                }
                // The step itself does something: what is right of it comes after.
                *passed = true;
            }
            // What a method is called on is read first, an operand as a step's first one is; then
            // the method, its other arguments with it (stage 3 step 8).
            ExprKind::Called { base, call, .. } => {
                self.lift_operand(base, stmts, passed);
                self.lift_operands(call, stmts, passed);
            }
            ExprKind::Paren(x) | ExprKind::Not(x) | ExprKind::Truthy(x) | ExprKind::Field { base: x, .. } => self.lift_operands(x, stmts, passed),
            ExprKind::Index { base, key, .. } => {
                self.lift_operands(base, stmts, passed);
                self.lift_operands(key, stmts, passed);
            }
            ExprKind::Binary { op: BinOp::And | BinOp::Or | BinOp::Coalesce | BinOp::Fallback | BinOp::When, lhs, .. } => {
                self.lift_operands(lhs, stmts, passed);
                *passed = true;
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.lift_operands(lhs, stmts, passed);
                self.lift_operands(rhs, stmts, passed);
            }
            ExprKind::Record { spread, fields } => {
                if let Some(x) = spread {
                    self.lift_operands(x, stmts, passed);
                }
                for (_, v) in fields.iter_mut() {
                    self.lift_operands(v, stmts, passed);
                }
            }
            ExprKind::List(xs) => {
                for x in xs.iter_mut() {
                    self.lift_operands(x, stmts, passed);
                }
            }
            _ => *passed = true,
        }
    }

    /// [`Self::lift_operands`] for one operand `x`: looked into where it does something, bound in
    /// place where it can fail and nothing left of it did or read anything, else passed. One that
    /// reads what its method is called on (`ExprKind::Receiver`) stays in that method's call.
    fn lift_operand(&mut self, x: &mut Expr, stmts: &mut Vec<Stmt>, passed: &mut bool) {
        if self.contains_sink(x) || self.calls_function(x) {
            self.lift_operands(x, stmts, passed);
        } else if !*passed && self.fallible(x) && !reads_its_receiver(x) {
            let span = x.span;
            let v = std::mem::replace(x, Expr { kind: ExprKind::Bool(false), span });
            *x = self.tried(v, stmts);
        } else {
            *passed |= self.holds_read(x);
        }
    }

    /// Whether a step in `e` can fail, a function written in place aside.
    fn fallible(&self, e: &Expr) -> bool {
        if never_fails(e) {
            return false;
        }
        let (reads, calls) = (self.read_nouns(), self.call_nouns());
        let mut found = false;
        walk(&mut e.clone(), &mut |x| {
            if matches!(x.kind, ExprKind::Lambda { .. }) {
                return false;
            }
            found |= can_fail_here(x, &self.defs, &self.failing, &calls, &reads, &self.frame.there);
            !found
        });
        found
    }

    /// A value a `try` block writes, bound so that its arriving is tested (§8); outside one,
    /// the value.
    fn tried(&mut self, value: Expr, stmts: &mut Vec<Stmt>) -> Expr {
        if self.frame.trying.is_empty() || never_fails(&value) {
            return value;
        }
        self.hide(value, "tried", stmts)
    }

    /// A binding just named: in a `try` block, kept, as the lines below it wait for its steps
    /// not failing ([`Self::go_on_if_arrived`], §8).
    fn made(&mut self, name: &str) {
        if let Some(t) = self.frame.trying.last_mut() {
            t.made.push(name.to_string());
        }
    }

    /// After a statement in a `try` block, the rest of it runs only where no step the statement
    /// made failed, as the rest of JavaScript's is skipped once a statement throws: a call bound
    /// after a failure isn't made, a function after it isn't entered (§8). `before`: the names the
    /// block had made before the statement; a value with no step that can fail holds nothing
    /// back, nor one that is merely missing (a field the body lacks, a function that returned
    /// nothing, a read that finds nothing), as JavaScript goes on past an `undefined` (stage 3
    /// step 4c; before it, a value's arriving was its test, and a missing one stopped the lines
    /// below and ran the catch).
    fn go_on_if_arrived(&mut self, before: &BTreeSet<String>, stmts: &mut Vec<Stmt>) -> R<()> {
        let Some(t) = self.frame.trying.last() else { return Ok(()) };
        let holding = |n: &String| t.held.get(n).is_some_and(|(i, test)| matches!(self.frame.guards.get(*i), Some(Guard::Arrived(c)) if c == test));
        let new: Vec<String> = t.made.iter().filter(|n| !before.contains(*n) && !holding(n)).cloned().collect();
        for name in new {
            let Some((value, span)) = stmts.iter().rev().find_map(|s| match &s.kind {
                StmtKind::Bind { name: n, value } if n.text == name => Some((value.clone(), s.span)),
                _ => None,
            }) else {
                continue;
            };
            if !self.fallible(&value) {
                continue;
            }
            // Nothing where the steps weren't reached (a step that can fail is tied to its reach),
            // so no condition is needed beside it.
            let named = Expr { kind: ExprKind::Name(name.clone()), span };
            let failure = self.failure_at(&named, value.span, span, stmts);
            // The first failure of the lines so far: where a line wasn't reached, its own is
            // nothing, and the one above it's is still there.
            let so_far = self.frame.trying.last().and_then(|t| t.so_far.clone());
            let failure = match &so_far {
                Some((_, before)) => self.hide(leaf("coalesce", &[], vec![before.clone(), failure], span), "failure", stmts),
                None => failure,
            };
            if let ExprKind::Name(n) = &failure.kind {
                let n = n.clone();
                self.unmade(&n);
            }
            let test = Expr { kind: ExprKind::Not(Box::new(has_value(failure.clone()))), span };
            // In the place of the guard on the lines so far where it is the last held (its test
            // the weaker: a line fails where one above it did), else beside the others.
            let replaced = so_far.and_then(|(at, _)| {
                let last = self.frame.guards.len().checked_sub(1)?;
                let t = self.frame.trying.last()?;
                let ours = t.held.values().any(|(i, c)| *i == at && matches!(self.frame.guards.get(at), Some(Guard::Arrived(g)) if g == c));
                (at == last && ours).then_some(at)
            });
            let guard = match replaced {
                Some(at) => {
                    self.frame.guards[at] = Guard::Arrived(test.clone());
                    if let Some(t) = self.frame.trying.last_mut() {
                        for (i, c) in t.held.values_mut() {
                            if *i == at {
                                *c = test.clone();
                            }
                        }
                    }
                    at
                }
                None => {
                    let at = self.frame.guards.len();
                    self.hold(Guard::Arrived(test.clone()), span)?;
                    at
                }
            };
            if let Some(t) = self.frame.trying.last_mut() {
                t.held.insert(name, (guard, test.clone()));
                t.so_far = Some((guard, failure));
            }
            self.frame.arrivals.push(Arrival { guard, test, scopes: self.scopes.clone(), writes: self.frame.writes.clone() });
        }
        Ok(())
    }

    /// The failure (`Caught`) of the block's steps in `tried`, written at `at`, for the value
    /// `named` was bound to there, kept bound where it was made (`failure_tested`), as its
    /// failure is read where the steps were.
    fn failure_at(&mut self, named: &Expr, tried: Span, at: Span, stmts: &mut Vec<Stmt>) -> Expr {
        let failure = self.hide(Expr { kind: ExprKind::Caught { tried }, span: at }, "failure", stmts);
        if let ExprKind::Name(n) = &failure.kind {
            let n = n.clone();
            self.unmade(&n);
        }
        if let ExprKind::Name(n) = &named.kind {
            self.frame.failure_tested.insert(n.clone());
        }
        failure
    }

    /// A condition the statements after this one run under, beside those they had: a `return`
    /// before them not taken, a value a `try` block made arriving. Each is joined to the others,
    /// one `&&` inside the next, wherever a statement after it is read, so they are refused past
    /// [`nesting::MAX_NESTING`].
    fn hold(&mut self, guard: Guard, at: Span) -> R<()> {
        if self.frame.guards.len() >= nesting::MAX_NESTING {
            return fail(at, format!("more than {} conditions hold here (returns before it not taken, values a try block made): split this into functions", nesting::MAX_NESTING));
        }
        self.frame.guards.push(guard);
        Ok(())
    }

    /// Whether a function's `body` holds a step that can fail anywhere ([`can_fail_here`]), its
    /// failure maybe the function's (lower.rs gives such a function its `failed` output): a call
    /// of one is a step that can fail.
    /// The nouns another flow's imported actions are called by (`await charge(x)` is a method of
    /// `billing`'s, lower.rs `call_noun`).
    fn call_nouns(&self) -> HashSet<String> {
        self.imports.values().filter_map(|n| if let Noun::Action { flow, .. } = n { Some(super::lower::call_noun(flow)) } else { None }).collect()
    }

    /// The names the flow declares collections, folders and databases by, each with its kind:
    /// what a read of the host's is made on ([`reads_here`]). Gathered once, when the imports are
    /// read (`program`), which nothing adds to after: gathered from every import each time it was
    /// asked, it took a walk of the imports per expression read.
    fn read_nouns(&self) -> HashMap<String, &'static str> {
        self.nouns_read.clone()
    }

    fn gather_read_nouns(&self) -> HashMap<String, &'static str> {
        self.imports
            .values()
            .filter_map(|n| match n {
                Noun::Declared(kind @ ("collection" | "folder" | "database"), name) => Some((name.clone(), *kind)),
                _ => None,
            })
            .collect()
    }

    /// Whether `e` holds a read of the host's anywhere but in a function written in place, which
    /// reads it in its own run of each item: a read is tied to its reach, so under an `if` not
    /// taken it isn't asked and doesn't fail (S2 step 4).
    fn holds_read(&self, e: &Expr) -> bool {
        let nouns = self.read_nouns();
        let mut found = false;
        walk(&mut e.clone(), &mut |x| {
            found |= reads_here(x, &nouns);
            !found && !matches!(x.kind, ExprKind::Lambda { .. })
        });
        found
    }

    /// `e`, bound to a hidden name tied to the conditions the statement runs under where it holds
    /// a read and there are such conditions ([`Self::note_call`]); else `e`.
    fn read_under_conditions(&mut self, e: Expr, at: Span, stmts: &mut Vec<Stmt>) -> Expr {
        // Bound for good, not hidden: a hidden name read once is written back into its place
        // ([`Self::settle`]), and its tie with it.
        if self.holds_read(&e) && self.trigger(at).is_some() && !matches!(e.kind, ExprKind::Name(_)) {
            let name = self.hidden_name("read");
            self.note_call(&name, &e, at);
            stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: name.clone(), span: at }, value: e }, span: at, after: None });
            Expr { kind: ExprKind::Name(name), span: at }
        } else {
            e
        }
    }

    fn body_fails(&self, body: &[Stmt]) -> bool {
        let mut body = body.to_vec();
        let mut fails = false;
        let calls = self.call_nouns();
        let reads = self.read_nouns();
        each_expr(&mut body, &mut |x| {
            fails |= can_fail_here(x, &self.defs, &self.failing, &calls, &reads, &self.frame.there);
            !fails
        });
        fails
    }

    /// A binding no `try` block tests: one it reads, as a join reads what it chooses among.
    fn unmade(&mut self, name: &str) {
        for t in &mut self.frame.trying {
            t.made.retain(|n| n != name);
        }
    }

    /// `throw new Error(message)` (§8): the `fail` leaf, reached where the throw is: no value, and
    /// its failure `{name: "Error", message}` (S2 2e). In a `try` block it is a value that never
    /// arrives, so the block fails where it is reached, and `catch (e)` reads its failure.
    fn throw_statement(&mut self, t: &js::ThrowStatement, block: Block, stmts: &mut Vec<Stmt>) -> R<Ret> {
        let at = self.span(t.span);
        let message = self.error_message(&t.argument)?;
        self.site(at, "throws", vec![]);
        let mut failed = leaf("fail", &[], vec![message], at);
        if !self.frame.trying.is_empty() {
            self.hide(failed, "thrown", stmts);
            return Ok(Ret::Always);
        }
        // Outside a try it is also a return of its nothing, so that what is written below it is
        // not reached, and its failure, a step's that fails where it is reached (lower.rs
        // `chain_past`), ends the handler: a route answers 500 with its message, a function's
        // caller ends there too, any other handler's run ends.
        let answer = match block {
            Block::Every | Block::File | Block::Mail | Block::Feed | Block::Queue | Block::Close => {
                // Its message only where the throw is reached, as nothing reads it to choose.
                let ExprKind::Leaf { args, .. } = &mut failed.kind else { unreachable!("a leaf") };
                args[0].value = self.guarded(args[0].value.clone());
                // And reached only there: a `fail` reached with no message fails all the same
                // (`new Error(undefined)`), so tied to the block alone it failed every run, the
                // throw's `if` taken or not, and nothing below it ran (found by 2f's grid check
                // that a run failed only where its text threw).
                stmts.push(Stmt { kind: StmtKind::Expr(failed), span: at, after: self.trigger(at) });
                Answer::Nothing
            }
            _ => {
                // Bound once, so that an answer of several outputs reads one failure.
                let failed = self.hide(failed, "thrown", stmts);
                if let ExprKind::Name(n) = &failed.kind {
                    self.frame.throws.insert(n.clone());
                }
                match block {
                    Block::Route | Block::Open => Answer::Response(Box::new(Response { body: Some(failed), status: None, missing: None, headers: None, stream: None, span: at })),
                    _ => Answer::Value { value: failed, name: None, fields: None },
                }
            }
        };
        self.push_exit(ExitKind::One(answer), at)?;
        Ok(Ret::Always)
    }

    /// The message of `new Error(message)`, or `Error(message)`.
    fn error_message(&mut self, e: &js::Expression) -> R<Expr> {
        let at = self.span(e.span());
        let (callee, args) = match self.unwrap(e) {
            js::Expression::NewExpression(n) => (&n.callee, &n.arguments),
            js::Expression::CallExpression(c) => (&c.callee, &c.arguments),
            _ => return fail(at, "a throw throws new Error(message): the message goes to the run's log"),
        };
        if !matches!(self.unwrap(callee), js::Expression::Identifier(i) if i.name == "Error" && self.lookup("Error").is_none()) {
            return fail(at, "a throw throws new Error(message): the message goes to the run's log");
        }
        match args.as_slice() {
            [a] if let Some(m) = a.as_expression() => self.expr(m),
            _ => fail(at, "new Error takes its message: throw new Error(\"…\")"),
        }
    }

    /// Whether `if (x !== undefined) { … }` is read as the tie (`after x`, [`Self::after_block`]):
    /// written `!=`, which only the tie reads; or with no else, not inside another tie, and with
    /// no return in it, the ones the tie took before `x !== undefined` was a value. Any other is
    /// an `if` like any, on whether `x` arrived (stage 3, step 2).
    fn ties(&self, f: &js::IfStatement) -> bool {
        let loose = matches!(self.unwrap(&f.test), js::Expression::BinaryExpression(b) if b.operator == js::BinaryOperator::Inequality);
        loose || (f.alternate.is_none() && self.after_guard().is_none() && !returns_in(statements_of(&f.consequent)))
    }

    /// `x !== undefined`, as an `if` tests it to wait for `x` (§5): `x`.
    fn present(&mut self, test: &js::Expression) -> R<Option<Expr>> {
        let js::Expression::BinaryExpression(b) = self.unwrap(test) else { return Ok(None) };
        if !matches!(b.operator, js::BinaryOperator::StrictInequality | js::BinaryOperator::Inequality) {
            return Ok(None);
        }
        let undefined = |e: &js::Expression| matches!(self.unwrap(e), js::Expression::Identifier(i) if i.name == "undefined" && self.lookup("undefined").is_none());
        let x = if undefined(&b.right) {
            &b.left
        } else if undefined(&b.left) {
            &b.right
        } else {
            return Ok(None);
        };
        Ok(Some(self.expr(x)?))
    }

    /// `if (x !== undefined) { … }`: the writes and calls inside are tied to `x` (`after x`), so
    /// they are made once it has a value, and not at all when it has none (§5). A `let` given its
    /// first value inside is tied to it too: `let y; if (x !== undefined) y = f()`.
    fn after_block(&mut self, f: &js::IfStatement, x: Expr, block: Block, stmts: &mut Vec<Stmt>, at: Span) -> R<Ret> {
        if let Some(alt) = &f.alternate {
            return fail(self.span(alt.span()), "an if (x !== undefined) has no else, for now: what is done without x is written after it, with ??");
        }
        if self.after_guard().is_some() {
            return fail(at, "an if (… !== undefined) inside another comes in a later slice: tie the inner one's writes to the outer value");
        }
        // Past a wait, what the `if` holds waits for the wait through `x`: one there before the wait
        // is answered would let it go early.
        if let Some(w) = self.frame.waited.clone()
            && !self.made_after_wait(&x, &w.value, &stmts[w.from..])
        {
            return fail(at, "past a wait, if (x !== undefined) waits for a value made after it: what the wait gave, or what a request, a send, a write or a start written after it gave. This one is there before the wait is answered (a read, now and random are made as the run begins), so what is in the if would not wait for it. Test it before the wait, or with an if on its value");
        }
        let x = self.hide(x, "cond", stmts);
        let before = self.scopes.clone();
        let from = stmts.len();
        self.frame.guards.push(Guard::After(x.clone()));
        self.scopes.push(HashMap::new());
        let r = self.list(statements_of(&f.consequent), block, stmts);
        self.scopes.pop();
        self.frame.guards.pop();
        r?;
        for (d, scope) in before.iter().enumerate() {
            for (ts, local) in scope {
                let now = self.scopes[d].get(ts).and_then(version);
                if version(local) == now {
                    continue;
                }
                // A `let` with no value before, given one inside: its value is tied to x (the
                // tree's `after`), and absent when x is.
                if let (Local::Var(None), Some(Some(name))) = (local, &now)
                    && let Some(s) = stmts[from..].iter_mut().rev().find(|s| matches!(&s.kind, StmtKind::Bind { name: n, .. } if n.text == *name))
                {
                    s.after = Some(x.clone());
                    continue;
                }
                return fail(at, format!("\"{ts}\" had a value before if (… !== undefined) and is given another inside, which comes in a later slice: give it its value after it, with ??"));
            }
        }
        Ok(Ret::Never)
    }

    /// Each branch read from what holds before them, under its condition: what each leaves.
    fn branches(&mut self, branches: Vec<(Guard, Option<&[js::Statement]>)>, block: Block, stmts: &mut Vec<Stmt>) -> R<Vec<Path>> {
        let scopes = self.scopes.clone();
        let writes = self.frame.writes.clone();
        let written = self.frame.written.clone();
        let mut all_written = written.clone();
        self.frame.depth += 1;
        let mut paths = Vec::new();
        for (guard, body) in branches {
            self.frame.written = written.clone();
            let exits = self.frame.exits.len();
            self.frame.guards.push(guard);
            self.scopes.push(HashMap::new());
            let ret = match body {
                Some(b) => self.list(b, block, stmts),
                None => Ok(Ret::Never),
            };
            self.scopes.pop();
            self.frame.guards.pop();
            let ret = ret?;
            all_written.extend(self.frame.written.iter().cloned());
            let exits = self.frame.exits.len() - exits;
            paths.push(Path { scopes: std::mem::replace(&mut self.scopes, scopes.clone()), writes: std::mem::replace(&mut self.frame.writes, writes.clone()), ret, exits });
        }
        self.frame.depth -= 1;
        self.frame.written = all_written;
        Ok(paths)
    }

    /// After branches (`arms`, then `els`): each name and state key one of them changed holds
    /// what `choice` picks among them. A branch that returned leaves no name behind, but its
    /// writes were made.
    fn join(&mut self, choice: &Choice, arms: Vec<Path>, els: Path, stmts: &mut Vec<Stmt>, start: usize, at: Span) -> R<()> {
        let mut paths = arms;
        paths.push(els);
        let goes_on: Vec<bool> = paths.iter().map(|p| !matches!(p.ret, Ret::Always)).collect();
        if goes_on.iter().any(|g| *g) {
            for d in 0..self.scopes.len() {
                let mut names: Vec<String> = self.scopes[d].keys().cloned().collect();
                names.sort();
                for ts in names {
                    let before = self.scopes[d][&ts].clone();
                    let Some(v0) = version(&before) else { continue };
                    let vs: Vec<Option<String>> = paths.iter().map(|p| p.scopes[d].get(&ts).and_then(version).flatten()).collect();
                    let going: Vec<Option<String>> = vs.iter().zip(&goes_on).filter(|(_, g)| **g).map(|(v, _)| v.clone()).collect();
                    if going.iter().all(|v| *v == v0) {
                        continue;
                    }
                    let now = if going.iter().all(|v| *v == going[0]) {
                        going[0].clone()
                    } else {
                        // A branch that returned picks what the last that goes on has: it is never read.
                        let fallback = going.last().cloned().flatten();
                        let named = |v: &Option<String>| v.as_ref().map(|n| Expr { kind: ExprKind::Name(n.clone()), span: at });
                        let mut picks: Vec<Option<Expr>> = vs.iter().zip(&goes_on).map(|(v, g)| if *g { named(v) } else { named(&fallback) }).collect();
                        let els = picks.pop().expect("an else");
                        match choose(choice, picks, els, named(&v0), at) {
                            Some(value) => {
                                let name = self.fresh(&ts);
                                self.unmade(&name);
                                stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: name.clone(), span: at }, value }, span: at, after: None });
                                Some(name)
                            }
                            None => None,
                        }
                    };
                    let local = match (&before, now) {
                        (Local::Bound(_), Some(n)) => Local::Bound(n),
                        (_, now) => Local::Var(now),
                    };
                    self.scopes[d].insert(ts, local);
                }
            }
        }
        let mut keys: Vec<(String, Span)> = Vec::new();
        for p in &paths {
            for (k, _, s) in &p.writes {
                if !keys.iter().any(|(x, _)| x == k) {
                    keys.push((k.clone(), *s));
                }
            }
        }
        for (key, key_span) in keys {
            let old = self.frame.writes.iter().find(|(k, ..)| *k == key).map(|(_, v, _)| v.clone());
            let mut picks: Vec<Option<Expr>> = paths.iter().map(|p| p.writes.iter().find(|(k, ..)| *k == key).map(|(_, v, _)| v.clone())).collect();
            if picks.iter().all(|v| *v == old) {
                continue;
            }
            let els = picks.pop().expect("an else");
            if let Some(value) = choose(choice, picks, els, old, at) {
                self.update_write(key, value, at, key_span, stmts, start)?;
            }
        }
        Ok(())
    }

    /// `switch (x) { case …: … }` as `match` (§5): each case's names, writes and answer chosen by
    /// `x`. A case ends with `break` or `return`; one that runs on into the next is refused.
    fn switch(&mut self, w: &js::SwitchStatement, block: Block, stmts: &mut Vec<Stmt>, start: usize) -> R<Ret> {
        let at = self.span(w.span);
        let subject = self.expr(&w.discriminant)?;
        self.flush_updates(stmts, stmts.len(), start)?;
        let subject = self.hide(subject, "subject", stmts);
        if let ExprKind::Name(n) = &subject.kind {
            self.frame.subjects.insert(n.clone());
        }
        let mut cases: Vec<Case> = Vec::new();
        let (mut patterns, mut default) = (Vec::new(), false);
        for (i, c) in w.cases.iter().enumerate() {
            match &c.test {
                Some(t) => patterns.push(self.pattern(t)?),
                None => default = true,
            }
            // `case "a": case "b": …` is one case of two patterns.
            if c.consequent.is_empty() && i + 1 < w.cases.len() {
                continue;
            }
            let (body, broke) = case_body(&c.consequent);
            cases.push(Case { patterns: std::mem::take(&mut patterns), default: std::mem::take(&mut default), body, broke, span: self.span(c.span) });
        }
        let all: Vec<Expr> = cases.iter().filter(|c| !c.default).flat_map(|c| c.patterns.clone()).collect();
        if all.is_empty() {
            return fail(at, "a switch with a default alone is its statements: write them without it");
        }
        let branches = cases.iter().map(|c| (Guard::Branch(if c.default { no_case(&matched(&subject, &all, at)) } else { matched(&subject, &c.patterns, at) }), Some(c.body))).collect();
        let exits_before = self.frame.exits.len();
        let paths = self.branches(branches, block, stmts)?;
        for (i, (c, p)) in cases.iter().zip(&paths).enumerate() {
            let returned = matches!(p.ret, Ret::Always);
            if !returned && !c.broke && i + 1 < cases.len() {
                return fail(c.span, "a case runs on into the next: end it with break or return");
            }
            if p.exits != usize::from(returned) {
                return fail(c.span, "a case returns once, last in it, for now: an early return inside a case comes in a later slice");
            }
        }
        let mut answers = self.frame.exits.split_off(exits_before).into_iter();
        let (mut arms, mut default_answer, mut returning, mut breaking) = (Vec::new(), None, Vec::new(), Vec::new());
        let mut default_returns = false;
        for (c, p) in cases.iter().zip(&paths) {
            let answer = if p.exits == 1 {
                match answers.next().map(|e| e.kind) {
                    Some(ExitKind::One(a)) => Some(a),
                    _ => unreachable!("a case's return is one"),
                }
            } else {
                None
            };
            if c.default {
                default_returns = answer.is_some();
                default_answer = answer;
            } else {
                if answer.is_some() { returning.extend(c.patterns.clone()) } else { breaking.extend(c.patterns.clone()) }
                arms.push((c.patterns.clone(), answer));
            }
        }
        let ret = if returning.is_empty() && !default_returns {
            Ret::Never
        } else if default_returns {
            if breaking.is_empty() { Ret::Always } else { Ret::When(otherwise(&matched(&subject, &breaking, at))) }
        } else {
            Ret::When(matched(&subject, &returning, at))
        };
        if !matches!(ret, Ret::Never) {
            self.push_exit(ExitKind::Switch { subject: subject.clone(), arms, default: default_answer }, at)?;
        }
        let (mut case_paths, mut case_patterns, mut default_path) = (Vec::new(), Vec::new(), None);
        for (c, p) in cases.into_iter().zip(paths) {
            if c.default {
                default_path = Some(p);
            } else {
                case_patterns.push(c.patterns);
                case_paths.push(p);
            }
        }
        let els = default_path.unwrap_or_else(|| Path { scopes: self.scopes.clone(), writes: self.frame.writes.clone(), ret: Ret::Never, exits: 0 });
        self.join(&Choice::Match(subject, case_patterns), case_paths, els, stmts, start, at)?;
        Ok(ret)
    }

    /// A case's value: a literal, as a `match` arm's pattern is.
    fn pattern(&mut self, t: &js::Expression) -> R<Expr> {
        let p = self.expr(t)?;
        match p.kind {
            ExprKind::Number { .. } | ExprKind::Text(_) | ExprKind::Bool(_) => Ok(p),
            _ => fail(p.span, "a case is a literal: a number, a text, true or false; to test a condition, use if"),
        }
    }

    // ── returns ──────────────────────────────────────────────────────────────────────────────

    /// `return e`: what it answers, under the branches it is in.
    fn exit(&mut self, e: &js::Expression, block: Block) -> R<()> {
        let at = self.span(e.span());
        let answer = match block {
            Block::Route | Block::Open => Answer::Response(Box::new(self.response(e)?)),
            Block::Action | Block::Message => {
                if self.answers_with(e).is_some() {
                    let who = if block == Block::Action { "an action answers" } else { "a message block answers on its connection" };
                    return fail(at, format!("{who} with a value alone: return it, without status or respond"));
                }
                Answer::Value { value: self.expr(e)?, name: None, fields: None }
            }
            Block::Function => self.returned(e)?,
            Block::Every | Block::File | Block::Mail | Block::Feed | Block::Queue | Block::Close => return fail(at, format!("a {}'s run answers nobody: return alone ends it", block_word(block))),
        };
        self.push_exit(ExitKind::One(answer), at)
    }

    /// In a `try`, each part of the answer of the return just read that holds a step that can
    /// fail (`return JSON.parse(t)`, `return { got: inbox[n] ?? "none" }`, a field of a
    /// function's `return { a, b }`): bound where the return is, under its conditions, so that
    /// its steps are the block's, made where the return is reached, and the block's catch runs
    /// where one of them failed (`caught`), as JavaScript's does. Left in the answer, its steps
    /// were made where the handler answers, past the block's test, which read none of them, and
    /// a block whose only step that can fail is in its return was refused as one where nothing
    /// can fail.
    fn bind_answer_steps(&mut self, stmts: &mut Vec<Stmt>) {
        if self.frame.trying.is_empty() {
            return;
        }
        let Some(mut exit) = self.frame.exits.pop() else { return };
        let mut parts: Vec<&mut Expr> = Vec::new();
        match &mut exit.kind {
            ExitKind::One(Answer::Response(r)) => {
                // An absent body a `?? status(…)` answers is no failure, nor read as one.
                if r.missing.is_none() {
                    parts.extend(r.body.as_mut());
                }
                parts.extend(r.status.as_mut());
                parts.extend(r.headers.as_mut());
            }
            ExitKind::One(Answer::Value { value, fields: Some(fields), .. }) => {
                // Each field bound once, read by the value and the output alike.
                let mut named = Vec::new();
                for (_, v, _) in fields.iter_mut() {
                    if let Some(old) = self.bind_answer_part(v, stmts) {
                        named.push((old, v.clone()));
                    }
                }
                walk(value, &mut |e| {
                    if let Some((_, n)) = named.iter().find(|(old, _)| old == e) {
                        *e = n.clone();
                        return false;
                    }
                    true
                });
            }
            ExitKind::One(Answer::Value { value, fields: None, .. }) => parts.push(value),
            _ => {}
        }
        for part in parts {
            self.bind_answer_part(part, stmts);
        }
        self.frame.exits.push(exit);
    }

    /// [`Self::bind_answer_steps`]' binding of one part, where a step in it can fail: the part
    /// as it was, the name in its place.
    fn bind_answer_part(&mut self, part: &mut Expr, stmts: &mut Vec<Stmt>) -> Option<Expr> {
        if matches!(part.kind, ExprKind::Name(_)) || !self.fallible(part) {
            return None;
        }
        let at = part.span;
        let name = self.hidden_name("answer");
        // No line below waits for it: the return ends the lines it is among.
        self.unmade(&name);
        self.note_call(&name, part, at);
        let value = std::mem::replace(part, Expr { kind: ExprKind::Name(name.clone()), span: at });
        stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: name, span: at }, value: value.clone() }, span: at, after: None });
        Some(value)
    }

    fn bare_exit(&mut self, block: Block, at: Span) -> R<()> {
        match block {
            Block::Route => fail(at, "a route answers: return status(204) for an answer with no body"),
            Block::Open => fail(at, "an open block answers as a route does: return status(204) to accept the connection and send nothing"),
            Block::Function => fail(at, "a function returns a value"),
            _ => self.push_exit(ExitKind::One(Answer::Nothing), at),
        }
    }

    fn push_exit(&mut self, kind: ExitKind, span: Span) -> R<()> {
        // The returns are folded into one answer, each chosen inside the one after it.
        if self.frame.exits.len() >= nesting::MAX_NESTING {
            return fail(span, format!("more than {} returns in one handler or function, its answer chosen among them one inside another: choose with a switch, or split it into functions", nesting::MAX_NESTING));
        }
        if self.after_guard().is_some() {
            return fail(span, "a return inside if (x !== undefined) comes in a later slice: return after it, with ?? for when x has no value");
        }
        let cond = conj(self.frame.guards.iter().filter_map(|g| if let Guard::Branch(c) = g { Some(c.clone()) } else { None }));
        self.frame.exits.push(Exit { cond, kind, span });
        Ok(())
    }

    /// A function's `return e`: its value, with the binding it names or the object's fields,
    /// which name the function's outputs.
    fn returned(&mut self, e: &js::Expression) -> R<Answer> {
        let name = match self.unwrap(e) {
            js::Expression::Identifier(i) => match self.lookup(i.name.as_str()) {
                Some(Local::Bound(n) | Local::Var(Some(n))) => Some((i.name.to_string(), n)),
                _ => None,
            },
            _ => None,
        };
        let fields = match self.unwrap(e) {
            js::Expression::ObjectExpression(o) if !o.properties.is_empty() && o.properties.iter().all(|p| matches!(p, js::ObjectPropertyKind::ObjectProperty(p) if !p.computed)) => {
                let mut out = Vec::new();
                for (key, value, span) in self.fields(o)? {
                    out.push((key, self.expr(value)?, span));
                }
                Some(out)
            }
            _ => None,
        };
        Ok(Answer::Value { value: self.expr(e)?, name, fields })
    }

    /// The returns, last to first, folded into one answer (`None` where none answers). The last
    /// answers whenever the ones before it didn't, if the body ends with a return on every path
    /// (`ended`). With `tie`, an action's that waits (`from`, the returns before its first wait;
    /// `w`, what its waits gave, [`Waited::tie`]): the returns from `from` on, folded, answer once
    /// `w` has a value.
    fn fold(&mut self, exits: Vec<Exit>, ended: bool, tie: Option<(usize, Expr)>) -> R<Option<Answer>> {
        let tied = |acc: Option<Answer>| match (acc, &tie) {
            (Some(Answer::Value { value, .. }), Some((_, w))) => Some(Answer::Value { value: when(value, has_value(w.clone())), name: None, fields: None }),
            (acc, _) => acc,
        };
        let mut acc: Option<Answer> = None;
        let n = exits.len();
        for (i, exit) in exits.into_iter().enumerate().rev() {
            if tie.as_ref().is_some_and(|(from, _)| *from == i + 1) {
                acc = tied(acc);
            }
            let here = match exit.kind {
                ExitKind::One(a) => Some(a),
                ExitKind::Switch { subject, arms, default } => {
                    // A case that breaks answers what follows the switch, as no case does.
                    let rest = acc.clone();
                    let els = default.or_else(|| rest.clone());
                    let patterns = arms.iter().map(|(p, _)| p.clone()).collect();
                    let answers = arms.into_iter().map(|(_, a)| a.or_else(|| rest.clone())).collect();
                    self.merge(&Choice::Match(subject, patterns), answers, els, exit.span)?
                }
            };
            acc = match exit.cond {
                Some(c) if !(ended && i + 1 == n) => self.merge(&Choice::If(c), vec![here], acc, exit.span)?,
                _ => here,
            };
        }
        if tie.as_ref().is_some_and(|(from, _)| *from == 0) {
            acc = tied(acc);
        }
        Ok(acc)
    }

    /// One answer choosing among `arms` by `choice`, else `els`: `None` where none answers.
    fn merge(&mut self, choice: &Choice, arms: Vec<Option<Answer>>, els: Option<Answer>, span: Span) -> R<Option<Answer>> {
        let mut sides = arms;
        sides.push(els);
        let sides: Vec<Option<Answer>> = sides.into_iter().map(|a| a.filter(|a| !matches!(a, Answer::Nothing))).collect();
        match sides.iter().flatten().next() {
            None => Ok(None),
            Some(Answer::Response(_)) => {
                let responses = sides
                    .into_iter()
                    .map(|a| {
                        a.map(|a| match a {
                            Answer::Response(r) => *r,
                            _ => unreachable!("a route's returns are responses"),
                        })
                    })
                    .collect();
                Ok(self.merge_responses(choice, responses, span)?.map(|r| Answer::Response(Box::new(r))))
            }
            Some(_) => {
                let parts: Vec<Option<(Expr, Option<Fields>)>> = sides
                    .into_iter()
                    .map(|a| {
                        a.map(|a| match a {
                            Answer::Value { value, fields, .. } => (value, fields),
                            _ => unreachable!("a function's and an action's returns are values"),
                        })
                    })
                    .collect();
                // Every side that answers an object of the same keys, or throws: each key chosen
                // alone, a throw's nothing for each.
                let keys: Option<Vec<String>> = parts.iter().flatten().find_map(|(_, f)| f.as_ref()).map(|f| f.iter().map(|(k, ..)| k.clone()).collect());
                let keys = keys.filter(|keys| {
                    parts.iter().flatten().all(|(v, f)| match f {
                        Some(f) => f.len() == keys.len() && f.iter().all(|(k, ..)| keys.contains(k)),
                        None => self.frame.throws.contains(&name_of(v)),
                    })
                });
                let fields = keys.map(|keys| {
                    keys.iter()
                        .map(|k| {
                            let mut picks: Vec<Option<Expr>> = parts
                                .iter()
                                .map(|p| {
                                    p.as_ref().and_then(|(v, f)| match f {
                                        Some(f) => f.iter().find(|(x, ..)| x == k).map(|(_, v, _)| v.clone()),
                                        None => Some(v.clone()),
                                    })
                                })
                                .collect();
                            let els = picks.pop().expect("an else");
                            (k.clone(), choose(choice, picks, els, None, span).expect("a side answers"), span)
                        })
                        .collect()
                });
                let mut values: Vec<Option<Expr>> = parts.into_iter().map(|p| p.map(|(v, _)| v)).collect();
                let els = values.pop().expect("an else");
                Ok(Some(Answer::Value { value: choose(choice, values, els, None, span).expect("a side answers"), name: None, fields }))
            }
        }
    }

    /// One route answer choosing among several, as one `respond` gives it: its body chosen, its
    /// status chosen when they differ, and one `missing:` for an absent body. A `status(s)` alone
    /// is that absent body where `s` is what an absent body answers anyway; elsewhere it answers
    /// `s` with an empty body. A route that ends without an answer answers 404.
    fn merge_responses(&mut self, choice: &Choice, sides: Vec<Option<Response>>, span: Span) -> R<Option<Response>> {
        if sides.iter().all(Option::is_none) {
            return Ok(None);
        }
        if let Some(r) = sides.iter().flatten().find(|r| r.stream.is_some()) {
            return fail(r.span, "a streamed answer is a route's only one: return it, not one of several");
        }
        let number = |text: &str| Expr { kind: ExprKind::Number { value: text.parse().unwrap_or(0.0), text: text.into() }, span };
        let status_text = |s: &Option<Expr>| match s.as_ref().map(|e| &e.kind) {
            None => Some("200".to_string()),
            Some(ExprKind::Number { text, .. }) => Some(text.clone()),
            _ => None,
        };
        let last = sides.len() - 1;
        if sides.iter().flatten().all(|r| r.body.is_none()) {
            // Statuses alone: the one chosen, 404 where the route ends unanswered.
            let mut statuses: Vec<Option<Expr>> = sides.into_iter().map(|r| Some(r.and_then(|r| r.status).unwrap_or_else(|| number("404")))).collect();
            let els = statuses.pop().expect("an else");
            return Ok(Some(Response { body: None, status: choose(choice, statuses, els, None, span), missing: None, headers: None, stream: None, span }));
        }
        let mut missing: Option<(String, Span)> = None;
        for r in sides.iter().flatten().filter(|r| r.body.is_some()) {
            let m = match r.missing.as_ref().map(|e| &e.kind) {
                Some(ExprKind::Number { text, .. }) => text.clone(),
                _ => "404".into(),
            };
            if let Some((first, at)) = &missing
                && *first != m
            {
                return fail(r.span, format!("this answer is {m} when its body is absent, and the one on line {} is {first}: say it the same for both", at.start.line));
            }
            missing.get_or_insert((m, r.span));
        }
        let missing = missing.map(|(m, _)| m).expect("a body");
        let any_headers = sides.iter().flatten().any(|r| r.headers.is_some());
        let (mut bodies, mut statuses, mut headers) = (Vec::new(), Vec::new(), Vec::new());
        for (i, side) in sides.into_iter().enumerate() {
            // `if`'s sides and a match's else may be the absent body; a match's arm can't.
            let may_be_absent = matches!(choice, Choice::If(_)) || i == last;
            let (body, status, h) = match side {
                None if missing == "404" => (None, None, None),
                None => (Some(text_expr("", span)), Some(number("404")), None),
                Some(r) if r.body.is_none() && may_be_absent && status_text(&r.status).as_deref() == Some(missing.as_str()) => (None, None, None),
                Some(r) if r.body.is_none() => (Some(text_expr("", r.span)), r.status, None),
                // The 200 of an answer that writes no status is written where that answer is, as
                // its body is. Written over the whole choice, a switch's case not reached (one
                // below the case taken, never tested, as in JavaScript) left the choice's text
                // from its pattern to the switch's end under a step that didn't run, and the
                // editor dimmed the `case` words below it and the closing brace with it.
                Some(r) => {
                    let at = r.span;
                    (r.body, Some(r.status.unwrap_or_else(|| Expr { span: at, ..number("200") })), r.headers)
                }
            };
            bodies.push(body);
            statuses.push(status);
            headers.push(h);
        }
        let first = statuses.iter().flatten().next().cloned().expect("a body");
        let status = if statuses.iter().flatten().all(|s| same(s, &first)) {
            Some(first).filter(|s| status_text(&Some(s.clone())).as_deref() != Some("200"))
        } else {
            // A side that doesn't answer (its body absent, so 404) takes the first status as a
            // filler, written over the choice, not over the answer it was copied from.
            let mut picks: Vec<Option<Expr>> = statuses.into_iter().map(|s| Some(s.unwrap_or_else(|| Expr { span, ..first.clone() }))).collect();
            let els = picks.pop().expect("an else");
            choose(choice, picks, els, None, span)
        };
        let headers = if any_headers {
            let empty = Expr { kind: ExprKind::Record { spread: None, fields: vec![] }, span };
            let mut picks: Vec<Option<Expr>> = headers.into_iter().map(|h| Some(h.unwrap_or_else(|| empty.clone()))).collect();
            let els = picks.pop().expect("an else");
            choose(choice, picks, els, None, span)
        } else {
            None
        };
        let els = bodies.pop().expect("an else");
        let body = choose(choice, bodies, els, None, span);
        Ok(Some(Response { body, status, missing: (missing != "404").then(|| number(&missing)), headers, stream: None, span }))
    }

    /// `a && b`, `a || b` or `a ?? b`, its operands each read by `operand`: as values (`as_value`),
    /// or as conditions where the whole is one ([`Self::cond`]).
    fn logical(&mut self, e: &js::Expression, l: &js::LogicalExpression, span: Span, operand: fn(&mut Self, &js::Expression) -> R<Expr>, as_value: bool) -> R<Expr> {
        if self.answers_with(e).is_some() {
            return fail(span, "status(…) and respond(…) are a route's answer: return them");
        }
        let op = match l.operator {
            js::LogicalOperator::Or => BinOp::Or,
            js::LogicalOperator::And => BinOp::And,
            js::LogicalOperator::Coalesce => BinOp::Coalesce,
        };
        let lhs = operand(self, &l.left)?;
        // The right is read where the left lets it run, as JavaScript runs it (stage 3, the owner
        // 2026-12-22: "As JavaScript"): `&&` where the left counts as true, `||` where it counts as
        // false, and a left with no value counts as false, as `undefined` does; `??` where it has
        // no value. As a value the left is any kind, read as `Boolean(x)` reads it (`Truthy`); as
        // a condition it is read so already.
        let truth = if as_value { Expr { kind: ExprKind::Truthy(Box::new(lhs.clone())), span: lhs.span } } else { lhs.clone() };
        let runs = match op {
            BinOp::And => truth,
            BinOp::Or if sure(&truth) => no_case(&truth),
            BinOp::Or => otherwise(&truth),
            _ => Expr { kind: ExprKind::Not(Box::new(has_value(lhs.clone()))), span: lhs.span },
        };
        let rhs = self.arm(runs, |me| me.unsure(MAY_NOT_RUN, |s| operand(s, &l.right)))?;
        Ok(Expr { kind: ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }, span })
    }

    /// `read` in a place where a `++` or `--` written as a value isn't taken, `why` saying so.
    fn unsure<T>(&mut self, why: &'static str, read: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        self.frame.no_updates.push(why);
        let r = read(self);
        self.frame.no_updates.pop();
        r
    }

    /// `e` read as a condition, as `if`, `?:` and `!` read one: JavaScript's ToBoolean of its
    /// value, which the lowering makes `is_truthy(e)` unless it knows `e` for a Boolean already,
    /// so `if (s)` and `!s` on a text read it as JavaScript does. `&&` and `||` read their operands
    /// so too, as JavaScript's do where the whole is a condition. An absent value is still absent.
    fn cond(&mut self, e: &js::Expression) -> R<Expr> {
        let span = self.span(e.span());
        match self.unwrap(e) {
            js::Expression::ParenthesizedExpression(p) => Ok(Expr { kind: ExprKind::Paren(Box::new(self.cond(&p.expression)?)), span }),
            js::Expression::LogicalExpression(l) if l.operator != js::LogicalOperator::Coalesce => self.logical(e, l, span, Self::cond, false),
            _ => {
                let x = self.expr(e)?;
                Ok(if boolean_as_written(&x) { x } else { Expr { kind: ExprKind::Truthy(Box::new(x)), span } })
            }
        }
    }

    /// `status(…)` or `respond(…)`, if `e` is one, and its call.
    fn answers_with<'a>(&self, e: &'a js::Expression<'a>) -> Option<(Vocab, &'a js::CallExpression<'a>)> {
        match self.unwrap(e) {
            js::Expression::CallExpression(c) => match self.vocab_of(&c.callee) {
                Some(v @ (Vocab::Status | Vocab::Respond)) => Some((v, c)),
                _ => None,
            },
            js::Expression::LogicalExpression(l) if l.operator == js::LogicalOperator::Coalesce => self.answers_with(&l.right).or_else(|| self.answers_with(&l.left)),
            _ => None,
        }
    }

    /// A route's `return e` as its response: `return v` answers 200 with it, `status(code, body)`
    /// that code, `status(code)` the code alone, `respond(body, { headers, stream, status })` the
    /// rest, `… ?? status(404)` what it answers when the body is absent.
    fn response(&mut self, e: &js::Expression) -> R<Response> {
        let span = self.span(e.span());
        let mut r = Response { body: None, status: None, missing: None, headers: None, stream: None, span };
        // A long answer broken in parentheses, as fmt breaks one, `return (… ?? status(400))`: the
        // parentheses change nothing.
        let mut e = e;
        while let js::Expression::ParenthesizedExpression(p) = e {
            e = &p.expression;
        }
        match self.unwrap(e) {
            js::Expression::LogicalExpression(l) if l.operator == js::LogicalOperator::Coalesce && self.answers_with(&l.right).is_some() => {
                let Some((Vocab::Status, c)) = self.answers_with(&l.right) else {
                    return fail(self.span(l.right.span()), "after ?? comes the status for an absent answer: ?? status(404)");
                };
                let [code] = c.arguments.as_slice() else {
                    return fail(self.span(c.span), "after ?? comes a status alone: ?? status(404)");
                };
                let code = self.expr(code.as_expression().ok_or(()).or_else(|_| fail(span, "a status is a number"))?)?;
                if !matches!(code.kind, ExprKind::Number { .. }) {
                    return fail(code.span, "what an absent answer is, is a status written out: ?? status(404)");
                }
                let mut left = self.response(&l.left)?;
                if left.missing.is_some() {
                    return fail(span, "one ?? status(…) says what an absent answer is");
                }
                left.missing = Some(code);
                left.span = span;
                Ok(left)
            }
            js::Expression::CallExpression(c) if self.vocab_of(&c.callee) == Some(Vocab::Status) => {
                let args: Vec<&js::Expression> = c.arguments.iter().filter_map(|a| a.as_expression()).collect();
                match args.as_slice() {
                    [code] => r.status = Some(self.expr(code)?),
                    [code, body] => {
                        r.status = Some(self.expr(code)?);
                        r.body = Some(self.expr(body)?);
                    }
                    _ => return fail(span, "status takes the code, then the body: status(201, body)"),
                }
                Ok(r)
            }
            js::Expression::CallExpression(c) if self.vocab_of(&c.callee) == Some(Vocab::Respond) => {
                let args: Vec<&js::Expression> = c.arguments.iter().filter_map(|a| a.as_expression()).collect();
                let (body, options) = match args.as_slice() {
                    [body] => (body, None),
                    [body, options] => (body, Some(*options)),
                    _ => return fail(span, "respond takes the body, then its options: respond(body, { headers, stream })"),
                };
                r.body = Some(self.expr(body)?);
                if let Some(o) = options {
                    let js::Expression::ObjectExpression(o) = self.unwrap(o) else {
                        return fail(self.span(o.span()), "respond's options are an object: { headers: { … } }");
                    };
                    for (key, value, at) in self.fields(o)? {
                        let value = self.expr(value)?;
                        match key.as_str() {
                            "headers" => r.headers = Some(value),
                            "stream" => r.stream = Some(value),
                            "status" => r.status = Some(value),
                            _ => return fail(at, format!("respond's options are headers, stream and status, not \"{key}\"")),
                        }
                    }
                }
                Ok(r)
            }
            _ => {
                r.body = Some(self.expr(e)?);
                Ok(r)
            }
        }
    }

    // ── functions ────────────────────────────────────────────────────────────────────────────

    /// `function name(params) { …; return slug }`: a graph holon, its output named after what it
    /// returns (a name, or each key of a returned object), else `out`. One that awaits a request
    /// is `async`, as a handler is, and the `await` adds nothing yet (the L4's slice 7).
    fn function(&mut self, name: &str, name_span: oxc_span::Span, f: &js::Function) -> R<HolonDef> {
        let at = self.span(f.span);
        if f.generator {
            return fail(at, "a function computes: no generator");
        }
        if f.type_parameters.is_some() {
            return fail(at, "a type parameter is refused for now: a port has one type");
        }
        let Some(body) = &f.body else { return fail(at, "a function needs a body") };
        let inputs = self.ports(&f.params, false)?;
        let returns = f.return_type.as_ref().map(|t| self.type_expr(&t.type_annotation)).transpose()?;
        self.holon_def(name, name_span, inputs, returns, at, |me, stmts| me.function_statements(&body.statements, stmts, at))
    }

    /// `const name = (params) => …` at the top level: a graph holon, as a function is.
    fn arrow_holon(&mut self, name: &str, name_span: oxc_span::Span, a: &js::ArrowFunctionExpression) -> R<HolonDef> {
        let at = self.span(a.span);
        if a.type_parameters.is_some() {
            return fail(at, "a type parameter is refused for now: a port has one type");
        }
        let inputs = self.ports(&a.params, false)?;
        let returns = a.return_type.as_ref().map(|t| self.type_expr(&t.type_annotation)).transpose()?;
        self.holon_def(name, name_span, inputs, returns, at, |me, stmts| match &a.body {
            js::ArrowFunctionBody::FunctionBody(b) => me.function_statements(&b.statements, stmts, at),
            body => {
                let e = body.as_expression().expect("an expression body");
                me.exit(e, Block::Function)?;
                let outputs = me.outputs(Ret::Always, stmts, at)?;
                me.settle(stmts);
                Ok(outputs)
            }
        })
    }

    fn holon_def(
        &mut self,
        name: &str,
        name_span: oxc_span::Span,
        inputs: Vec<(String, PortDecl)>,
        returns: Option<TypeExpr>,
        at: Span,
        body: impl FnOnce(&mut Self, &mut Vec<Stmt>) -> R<Vec<String>>,
    ) -> R<HolonDef> {
        let saved = std::mem::take(&mut self.frame);
        self.frame.there.flows = self.call_nouns().into_iter().collect();
        self.frame.function = true;
        self.frame.entry = Some(Atom::Entered(name.to_string()));
        self.frame.sites = self.sites.len();
        self.frame.body = at;
        self.frame.used.extend(inputs.iter().map(|(_, port)| port.name.text.clone()));
        self.frame.params.extend(inputs.iter().map(|(param, _)| param.clone()));
        // Each parameter reads, in the body, as the port it is.
        self.scopes.push(inputs.iter().map(|(param, port)| (param.clone(), Local::Bound(port.name.text.clone()))).collect());
        let inputs: Vec<PortDecl> = inputs.into_iter().map(|(_, port)| port).collect();
        let mut stmts = Vec::new();
        let outputs = body(self, &mut stmts);
        self.scopes.pop();
        self.frame = saved;
        let outputs = outputs?;
        if returns.is_some() && outputs.len() != 1 {
            return fail(at, "a return type names one output's type: a function returning an object has one output per key");
        }
        let outputs = outputs.into_iter().map(|o| PortDecl { name: Name { text: o, span: at }, ty: returns.clone(), unit: None }).collect();
        Ok(HolonDef { name: self.name(name, name_span), inputs, outputs, body: stmts, span: at })
    }

    /// A function body: its statements, then its outputs, from what it returns.
    fn function_statements(&mut self, body: &[js::Statement], stmts: &mut Vec<Stmt>, at: Span) -> R<Vec<String>> {
        let ret = self.top(body, Block::Function, stmts)?;
        let outputs = self.outputs(ret, stmts, at)?;
        self.settle(stmts);
        Ok(outputs)
    }

    /// A function's returns as its outputs. One return names them as it says: a name returned
    /// names the output after it, an object literal one output per key, anything else one output,
    /// `out`, as a function written in place has (the note's fork 7). Several returns, each an
    /// object of the same keys, give one output per key, else one, `out`; each output is chosen
    /// among the returns as `if` chooses. A body's own `const out` is `out_`, so it never clashes.
    fn outputs(&mut self, ret: Ret, stmts: &mut Vec<Stmt>, at: Span) -> R<Vec<String>> {
        let exits = std::mem::take(&mut self.frame.exits);
        if exits.is_empty() {
            return fail(at, "a function returns its value: return slug");
        }
        let ended = matches!(ret, Ret::Always);
        if exits.len() == 1
            && ended
            && let Some(Exit { kind: ExitKind::One(Answer::Value { value, name, fields }), span, .. }) = exits.first().cloned()
        {
            if let Some((ts, n)) = name
                && self.is_binding(&n, stmts)
            {
                // `let fee = 0; …; return fee`: the output is `fee`, whichever name holds it last.
                let plain = self.local_name(&ts);
                if n != plain {
                    self.free(&plain, stmts);
                    self.rename(stmts, &n, &plain);
                }
                return Ok(vec![plain]);
            }
            return match fields {
                Some(fields) => Ok(self.output_fields(fields, stmts)),
                None => {
                    self.output("out", value, span, stmts);
                    Ok(vec!["out".into()])
                }
            };
        }
        match self.fold(exits, ended, None)? {
            Some(Answer::Value { fields: Some(fields), .. }) => Ok(self.output_fields(fields, stmts)),
            Some(Answer::Value { value, .. }) => {
                self.output("out", value, at, stmts);
                Ok(vec!["out".into()])
            }
            _ => fail(at, "a function returns a value"),
        }
    }

    fn output_fields(&mut self, mut fields: Fields, stmts: &mut Vec<Stmt>) -> Vec<String> {
        let bound_here: Vec<bool> = fields.iter().map(|(key, value, _)| matches!(&value.kind, ExprKind::Name(n) if n == key) && self.is_binding(key, stmts)).collect();
        // A binding the body made of an output's name is renamed first, in the body and in every
        // field's value: `{ total: total * 2, again: total }` reads the binding in both.
        for (i, key) in fields.iter().map(|(key, ..)| key.clone()).collect::<Vec<_>>().into_iter().enumerate() {
            if !bound_here[i] && self.is_binding(&key, stmts) {
                let other = self.hidden_name(&key);
                self.rename(stmts, &key, &other);
                for (_, value, _) in &mut fields {
                    rename_expr(value, &key, &other);
                }
            }
        }
        let mut outputs = Vec::new();
        for ((key, value, span), here) in fields.into_iter().zip(bound_here) {
            if !here {
                self.output(&key, value, span, stmts);
            }
            outputs.push(key);
        }
        outputs
    }

    /// Output `name` bound to `value`; a binding the body made of that name before is renamed.
    fn output(&mut self, name: &str, mut value: Expr, span: Span, stmts: &mut Vec<Stmt>) {
        if self.is_binding(name, stmts) {
            let other = self.hidden_name(name);
            self.rename(stmts, name, &other);
            rename_expr(&mut value, name, &other);
        }
        stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: name.into(), span }, value }, span, after: None });
    }

    /// `name` made free for an output: a binding of it the body made is renamed.
    fn free(&mut self, name: &str, stmts: &mut [Stmt]) {
        if self.is_binding(name, stmts) {
            let other = self.hidden_name(name);
            self.rename(stmts, name, &other);
        }
    }

    /// [`rename`], and the ties owed to bindings by name ([`Frame::guarded_calls`], given where
    /// the body is settled): renamed after they were noted, a tie went to the binding that took
    /// the name, so a `switch` case's `r = 1 / v`, renamed where `return r` takes `r` for the
    /// value the cases join, was left untied and its tie put on the join (stage 3 step 6, a
    /// calculation that can fail; a comparison's since step 5).
    fn rename(&mut self, stmts: &mut [Stmt], from: &str, to: &str) {
        rename(stmts, from, to);
        for (name, trigger) in &mut self.frame.guarded_calls {
            if name == from {
                *name = to.to_string();
            }
            rename_expr(trigger, from, to);
        }
    }

    /// Whether `name` is bound by one of `stmts` (not a parameter passed straight through).
    fn is_binding(&self, name: &str, stmts: &[Stmt]) -> bool {
        stmts.iter().any(|s| matches!(&s.kind, StmtKind::Bind { name: n, .. } if n.text == name))
    }

    /// A function's parameters as ports, each with the name the body reads it by: typed when
    /// annotated, and named as written, but for a graph function's keyword (see [`Self::port_name`]).
    /// A js() function's keep their names whatever they are, as its body is JavaScript that reads
    /// them; a keyword there is the lowering's mistake to name.
    fn ports(&mut self, params: &js::FormalParameters, js: bool) -> R<Vec<(String, PortDecl)>> {
        if let Some(rest) = &params.rest {
            return fail(self.span(rest.span), "a function takes its inputs by name, not as a rest");
        }
        let mut ports = Vec::new();
        for p in &params.items {
            let js::BindingPattern::BindingIdentifier(id) = &p.pattern else {
                return fail(self.span(p.span), "a parameter is a name, destructured on the first line: (order) => { const { price, qty } = order; … }");
            };
            if p.initializer.is_some() {
                return fail(self.span(p.span), "a parameter has no default: every input is wired");
            }
            let ty = p.type_annotation.as_ref().map(|t| self.type_expr(&t.type_annotation)).transpose()?;
            let param = id.name.to_string();
            let port = if js { param.clone() } else { self.port_name(&param) };
            ports.push((param, PortDecl { name: self.name(&port, id.span), ty, unit: None }));
        }
        Ok(ports)
    }

    /// `const near = js(function closest(points, to) { … }, { fuel, memory, outputs })`: a holon
    /// whose body is JavaScript, run by the engine. Its output is named after the function, or
    /// `outputs` names several; the body is passed as written, its types blanked to spaces.
    fn js_holon(&mut self, name: &str, name_span: oxc_span::Span, c: &js::CallExpression) -> R<JsDef> {
        let at = self.span(c.span);
        let shape = "js(function name(a, b) { … }, { fuel, memory, outputs })";
        let args: Vec<&js::Expression> = c.arguments.iter().filter_map(|a| a.as_expression()).collect();
        if args.len() != c.arguments.len() || args.is_empty() || args.len() > 2 {
            return fail(at, format!("js takes a function, then its options: {shape}"));
        }
        let js::Expression::FunctionExpression(f) = self.unwrap(args[0]) else {
            return fail(self.span(args[0].span()), format!("js takes a named function: {shape}"));
        };
        let Some(id) = &f.id else { return fail(self.span(f.span), format!("js's function is named, and its output after it: {shape}")) };
        if f.r#async || f.generator {
            return fail(self.span(f.span), "a js() function runs to its end: no async, no generator");
        }
        let Some(body) = &f.body else { return fail(self.span(f.span), "a js() function needs a body") };
        let inputs: Vec<PortDecl> = self.ports(&f.params, true)?.into_iter().map(|(_, port)| port).collect();
        let returns = f.return_type.as_ref().map(|t| self.type_expr(&t.type_annotation)).transpose()?;
        let (mut fuel, mut memory, mut outputs) = (None, None, None);
        if let Some(o) = args.get(1) {
            let js::Expression::ObjectExpression(o) = self.unwrap(o) else {
                return fail(self.span(o.span()), format!("js's options are an object: {shape}"));
            };
            for (key, value, span) in self.fields(o)? {
                match key.as_str() {
                    "fuel" | "memory" => {
                        let budget = self.budget(value, &key)?;
                        let slot = if key == "fuel" { &mut fuel } else { &mut memory };
                        *slot = Some(budget);
                    }
                    "outputs" => {
                        let js::Expression::ArrayExpression(a) = self.unwrap(value) else {
                            return fail(self.span(value.span()), "outputs are names in quotes: outputs: [\"best\", \"distance\"]");
                        };
                        let mut names = Vec::new();
                        for item in &a.elements {
                            match item.as_expression().map(|e| self.unwrap(e)) {
                                Some(js::Expression::StringLiteral(s)) => names.push(PortDecl { name: self.name(s.value.as_str(), s.span), ty: None, unit: None }),
                                _ => return fail(self.span(item.span()), "an output's name is written in quotes"),
                            }
                        }
                        if names.len() < 2 {
                            return fail(self.span(value.span()), "outputs names two or more; one is the function's name");
                        }
                        outputs = Some(names);
                    }
                    other => return fail(span, format!("js's options are fuel, memory and outputs, not \"{other}\"")),
                }
            }
        }
        let outputs = outputs.unwrap_or_else(|| vec![PortDecl { name: self.name(id.name.as_str(), id.span), ty: returns, unit: None }]);
        let inner = oxc_span::Span::new(body.span.start + 1, body.span.end - 1);
        let text = blank_types(self.src, f, inner).map_err(|(s, why)| LowerError { span: self.span(s), message: why })?;
        let params: Vec<&str> = inputs.iter().map(|p| p.name.text.as_str()).collect();
        let source = super::lower::js_source_of(&params, &text);
        if let Some((at, why)) = js_early_error(&source) {
            // The engine's source is the body after `(params) => {`, which starts at `inner`.
            let at = inner.start + at.saturating_sub(js_body_offset(&source));
            return fail(self.span(oxc_span::Span::new(at, at)), format!("JavaScript refuses this function before it runs: {why}"));
        }
        Ok(JsDef { name: self.name(name, name_span), inputs, outputs, fuel, memory, body: text, body_span: self.span(body.span), span: at })
    }

    /// A js() budget: a whole number (`1_000_000_000`), or one in quotes with its scale (`"50M"`,
    /// `"16MB"`).
    fn budget(&self, value: &js::Expression, which: &str) -> R<Budget> {
        let span = self.span(value.span());
        let (value, text) = match self.unwrap(value) {
            js::Expression::NumericLiteral(n) => (Some(n.value), number_text(n)),
            js::Expression::StringLiteral(s) => (scaled(s.value.as_str()), s.value.to_string()),
            _ => (None, String::new()),
        };
        match value.filter(|v| *v >= 1.0 && v.fract() == 0.0) {
            Some(v) => Ok(Budget { value: v as u64, text, span }),
            None => fail(span, format!("{which} is a positive whole number: 1_000_000_000, or \"50M\", \"16MB\"")),
        }
    }

    // ── expressions ──────────────────────────────────────────────────────────────────────────

    /// `e` read as a value ([`Self::value`]), and recorded as a doing site where it does
    /// something ([`Self::doing`]).
    fn expr(&mut self, e: &js::Expression) -> R<Expr> {
        let x = self.value(e)?;
        if let Some(does) = self.doing(&x) {
            self.site(x.span, does, needs(&x));
        }
        Ok(x)
    }

    fn value(&mut self, e: &js::Expression) -> R<Expr> {
        let span = self.span(e.span());
        let ok = |kind: ExprKind| Ok(Expr { kind, span });
        match e {
            js::Expression::NumericLiteral(n) => ok(ExprKind::Number { value: n.value, text: number_text(n) }),
            js::Expression::StringLiteral(s) => ok(ExprKind::Text(s.value.to_string())),
            js::Expression::BooleanLiteral(b) => ok(ExprKind::Bool(b.value)),
            js::Expression::NullLiteral(_) => fail(span, "null isn't a value here: a value that isn't there is absent, undefined"),
            js::Expression::TemplateLiteral(t) => self.template(t, span),
            js::Expression::Identifier(i) => self.identifier(i.name.as_str(), span),
            js::Expression::ParenthesizedExpression(p) => ok(ExprKind::Paren(Box::new(self.expr(&p.expression)?))),
            js::Expression::TSAsExpression(t) => self.expr(&t.expression),
            js::Expression::TSSatisfiesExpression(t) => self.expr(&t.expression),
            js::Expression::TSNonNullExpression(t) => self.expr(&t.expression),
            js::Expression::ChainExpression(c) => match &c.expression {
                js::ChainElement::CallExpression(call) => self.call(call),
                js::ChainElement::StaticMemberExpression(m) => self.static_member(m),
                js::ChainElement::ComputedMemberExpression(m) => self.computed_member(m),
                js::ChainElement::TSNonNullExpression(t) => self.expr(&t.expression),
                js::ChainElement::PrivateFieldExpression(_) => fail(span, "a class's private field: a flow has no classes"),
            },
            js::Expression::StaticMemberExpression(m) => self.static_member(m),
            js::Expression::ComputedMemberExpression(m) => self.computed_member(m),
            js::Expression::CallExpression(c) => self.call(c),
            js::Expression::AwaitExpression(a) => {
                if let js::Expression::CallExpression(c) = self.unwrap(&a.argument)
                    && let Some(v @ (Vocab::Event | Vocab::Approval)) = self.vocab_of(&c.callee)
                {
                    return self.event(c, span, v == Vocab::Approval);
                }
                // An action awaited is called, its answer read; one not awaited is started (`call`).
                if let js::Expression::CallExpression(c) = self.unwrap(&a.argument)
                    && let js::Expression::Identifier(i) = self.unwrap(&c.callee)
                    && let Some((flow, action)) = self.action_named(i.name.as_str())
                {
                    if self.frame.function {
                        let name = i.name.as_str();
                        return fail(span, format!("a function computes: calling another flow's action is a handler's, so await {name}(…) in the route or action, and pass its answer in"));
                    }
                    let callee = self.name(i.name.as_str(), i.span);
                    return self.called(c, flow, action, callee, span);
                }
                // A request is read as today's graph does, between rounds; its order and what
                // `await` adds come with slice 7.
                self.expr(&a.argument)
            }
            js::Expression::ObjectExpression(o) => self.record(o, span),
            js::Expression::ArrayExpression(a) => {
                // `[...xs, y]` is `append(xs, y)`, `[...xs, ...ys]` `extend(xs, ys)`, `[...xs]` `xs`.
                let mut items = Vec::new();
                for item in &a.elements {
                    match item {
                        js::ArrayExpressionElement::SpreadElement(s) => items.push((true, &s.argument)),
                        js::ArrayExpressionElement::Elision(s) => return fail(self.span(s.span), "a list has no holes"),
                        _ => items.push((false, item.as_expression().expect("an item"))),
                    }
                }
                self.list_of(items, span)
            }
            js::Expression::UnaryExpression(u) => match u.operator {
                js::UnaryOperator::LogicalNot => ok(ExprKind::Not(Box::new(self.cond(&u.argument)?))),
                js::UnaryOperator::UnaryNegation => match self.unwrap(&u.argument) {
                    js::Expression::NumericLiteral(n) => ok(ExprKind::Number { value: -n.value, text: holon_core::number_text(-n.value) }),
                    // Its own step, exact at `-0`, whose failure says what was written ("cannot
                    // negate nothing"; stage 3, the owner 2026-12-22: "Use \"cannot negate\"").
                    // (Until then `x * -1`, whose failure read "cannot multiply nothing and a
                    // number" where no multiplication was written.)
                    _ => {
                        let x = self.expr(&u.argument)?;
                        Ok(leaf("negate", &[], vec![x], span))
                    }
                },
                js::UnaryOperator::UnaryPlus => match self.unwrap(&u.argument) {
                    js::Expression::NumericLiteral(n) => ok(ExprKind::Number { value: n.value, text: number_text(n) }),
                    _ => {
                        let x = self.expr(&u.argument)?;
                        Ok(leaf("to_number", &[], vec![x], span))
                    }
                },
                js::UnaryOperator::BitwiseNot => {
                    let x = self.expr(&u.argument)?;
                    Ok(leaf("bitwise", &[("op", "xor")], vec![x, minus_one(span)], span))
                }
                js::UnaryOperator::Delete => fail(span, "delete is a statement: delete notes[k]"),
                // What JavaScript's would say, and "undefined" where nothing arrives.
                js::UnaryOperator::Typeof => {
                    let x = self.expr(&u.argument)?;
                    Ok(binary_at(BinOp::Fallback, leaf("type_of", &[], vec![x], span), text_expr("undefined", span), span))
                }
                op => fail(span, format!("{} isn't an operator Holon has", op.as_str())),
            },
            js::Expression::BinaryExpression(b) => {
                use js::BinaryOperator as B;
                if let Some((name, params)) = number_operator(b.operator) {
                    let (lhs, rhs) = (self.expr(&b.left)?, self.expr(&b.right)?);
                    return Ok(leaf(name, params, vec![lhs, rhs], span));
                }
                // `x === undefined`, `x !== undefined`: whether `x` arrived, a value wherever a
                // test goes (stage 3, step 2). The loose `==` and `!=` aren't read so: JavaScript's
                // `null == undefined` holds, and a null is a value here.
                if matches!(b.operator, B::StrictEquality | B::StrictInequality) {
                    let undefined = |e: &js::Expression| matches!(self.unwrap(e), js::Expression::Identifier(i) if i.name == "undefined" && self.lookup("undefined").is_none());
                    let x = if undefined(&b.right) {
                        Some(&b.left)
                    } else if undefined(&b.left) {
                        Some(&b.right)
                    } else {
                        None
                    };
                    if let Some(x) = x {
                        let there = has_value(self.expr(x)?);
                        return Ok(if b.operator == B::StrictInequality { there } else { Expr { kind: ExprKind::Not(Box::new(there)), span } });
                    }
                }
                let op = match b.operator {
                    B::Equality | B::StrictEquality => BinOp::Eq,
                    B::Inequality | B::StrictInequality => BinOp::Ne,
                    B::LessThan => BinOp::Lt,
                    B::LessEqualThan => BinOp::Le,
                    B::GreaterThan => BinOp::Gt,
                    B::GreaterEqualThan => BinOp::Ge,
                    B::Addition => BinOp::Add,
                    B::Subtraction => BinOp::Sub,
                    B::Multiplication => BinOp::Mul,
                    B::Division => BinOp::Div,
                    // A record has no prototype: `in` is its own keys.
                    B::In => {
                        let (k, r) = (self.expr(&b.left)?, self.expr(&b.right)?);
                        return Ok(leaf("has", &[], vec![r, k], span));
                    }
                    B::Instanceof => return fail(span, "a flow's values have no classes: Array.isArray(x) tells a list, typeof x the rest"),
                    op => return fail(span, format!("{} isn't an operator Holon has", op.as_str())),
                };
                let (lhs, rhs) = (self.expr(&b.left)?, self.expr(&b.right)?);
                ok(ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) })
            }
            js::Expression::LogicalExpression(l) => self.logical(e, l, span, Self::expr, true),
            js::Expression::ConditionalExpression(c) => {
                let cond = self.cond(&c.test)?;
                let then = self.arm(cond.clone(), |me| me.unsure(MAY_NOT_RUN, |s| s.expr(&c.consequent)))?;
                let els = match self.unwrap(&c.alternate) {
                    js::Expression::Identifier(i) if i.name == "undefined" && self.lookup("undefined").is_none() => None,
                    other => Some(Box::new(self.arm(otherwise(&cond), |me| me.unsure(MAY_NOT_RUN, |s| s.expr(other)))?)),
                };
                ok(ExprKind::If { cond: Box::new(cond), then: Box::new(then), els })
            }
            js::Expression::ArrowFunctionExpression(_) | js::Expression::FunctionExpression(_) => fail(span, "a function written in place goes to a list's method that takes one, xs.map((x) => …), xs.filter((x) => …); define the others at the top level"),
            js::Expression::NewExpression(n) => self.new_expr(n, span),
            js::Expression::TaggedTemplateExpression(t) => self.tagged(t, span),
            js::Expression::AssignmentExpression(_) => fail(span, "a write is a statement of its own"),
            js::Expression::UpdateExpression(u) => self.update_value(u, span),
            _ => fail(span, format!("{} isn't something Holon computes: do it in a js() function", expression_kind(e))),
        }
    }

    fn template(&mut self, t: &js::TemplateLiteral, span: Span) -> R<Expr> {
        let mut parts = Vec::new();
        for (i, q) in t.quasis.iter().enumerate() {
            let Some(text) = &q.value.cooked else { return fail(self.span(q.span), "not an escape a text can hold") };
            if !text.is_empty() {
                parts.push(Part::Text(text.to_string()));
            }
            if let Some(e) = t.expressions.get(i) {
                parts.push(Part::Expr(self.expr(e)?));
            }
        }
        Ok(match parts.as_slice() {
            [] => Expr { kind: ExprKind::Text(String::new()), span },
            [Part::Text(only)] => Expr { kind: ExprKind::Text(only.clone()), span },
            _ => Expr { kind: ExprKind::Interpolated(parts), span },
        })
    }

    /// `{ k: v, ...r, [key]: x }`, read left to right as JavaScript builds it: the fields after a
    /// spread or a computed key on what is before them (`with_field`), a spread after anything
    /// `merge` (one for several in a row), a computed key `insert`.
    fn record(&mut self, o: &js::ObjectExpression, span: Span) -> R<Expr> {
        let mut base: Option<Expr> = None;
        let mut fields = Vec::new();
        for p in &o.properties {
            match p {
                js::ObjectPropertyKind::SpreadProperty(s) => {
                    let at = self.span(s.span);
                    let x = self.expr(&s.argument)?;
                    base = Some(match settled(base.take(), std::mem::take(&mut fields), span) {
                        None => x,
                        Some(Expr { kind: ExprKind::Leaf { leaf, params, mut args, number }, span: from }) if leaf.text == "merge" => {
                            args.push(arg(x));
                            Expr { kind: ExprKind::Leaf { leaf, params, args, number }, span: from.to(at) }
                        }
                        Some(before) => leaf("merge", &[], vec![before, x], span),
                    });
                }
                js::ObjectPropertyKind::ObjectProperty(p) => {
                    if p.kind != js::PropertyKind::Init || p.method {
                        return fail(self.span(p.span), "a record holds values: no getters, setters or methods");
                    }
                    if p.computed {
                        let key = self.expr(p.key.as_expression().expect("a computed key is an expression"))?;
                        let value = self.expr(&p.value)?;
                        self.share(&p.value);
                        let before = settled(base.take(), std::mem::take(&mut fields), span).unwrap_or(Expr { kind: ExprKind::Record { spread: None, fields: vec![] }, span });
                        base = Some(leaf("insert", &[], vec![before, key, value], self.span(p.span)));
                        continue;
                    }
                    let quoted = matches!(&p.key, js::PropertyKey::StringLiteral(_));
                    let text = self.property_key(&p.key, p.computed)?;
                    let key = Key { text, quoted, span: self.span(p.key.span()) };
                    fields.push((key, self.expr(&p.value)?));
                    self.share(&p.value);
                }
            }
        }
        Ok(Expr { kind: ExprKind::Record { spread: base.map(Box::new), fields }, span })
    }

    fn property_key(&self, key: &js::PropertyKey, computed: bool) -> R<String> {
        if computed {
            return fail(self.span(key.span()), "a computed key comes in a later slice: name the key, or use insert(record, key, value)");
        }
        match key {
            js::PropertyKey::StaticIdentifier(i) => Ok(i.name.to_string()),
            js::PropertyKey::StringLiteral(s) => Ok(s.value.to_string()),
            js::PropertyKey::NumericLiteral(n) => Ok(number_text(n)),
            _ => fail(self.span(key.span()), "a key is a name or a text"),
        }
    }

    /// An object literal's fields: key, value, the field's span. Spreads and computed keys are
    /// refused, as options are named.
    fn fields<'a>(&self, o: &'a js::ObjectExpression<'a>) -> R<Vec<(String, &'a js::Expression<'a>, Span)>> {
        let mut out = Vec::new();
        for p in &o.properties {
            let js::ObjectPropertyKind::ObjectProperty(p) = p else {
                return fail(self.span(p.span()), "options are named one by one: no spread");
            };
            out.push((self.property_key(&p.key, p.computed)?, &p.value, self.span(p.span)));
        }
        Ok(out)
    }

    fn identifier(&mut self, name: &str, span: Span) -> R<Expr> {
        let ok = |kind: ExprKind| Ok(Expr { kind, span });
        if let Some(local) = self.lookup(name) {
            return match local {
                Local::Bound(n) | Local::Var(Some(n)) if self.frame.dates.contains(&n) => {
                    fail(span, format!("\"{name}\" is a Date, which a flow holds as its time value and reads by its methods: {name}.getTime() is the number, {name}.toISOString() the text"))
                }
                Local::Bound(n) | Local::Var(Some(n)) if let Some(method) = self.frame.changed.get(&n) => {
                    fail(span, format!("\"{name}\" is read after {name}.{method}(…) changed it in place: use the list {method} gave, or write {} and keep \"{name}\" as it was", value_form(name, method)))
                }
                Local::Bound(n) | Local::Var(Some(n)) => ok(ExprKind::Name(n)),
                Local::Var(None) => fail(span, format!("\"{name}\" has no value here: give it one first, let {name} = …")),
                Local::Alias(e) => Ok(Expr { span, ..e }),
            };
        }
        if self.consts.contains_key(name) || self.defs.contains_key(name) {
            return ok(ExprKind::Name(name.to_string()));
        }
        match self.imports.get(name).cloned() {
            Some(Noun::Secret(s)) => ok(ExprKind::Secret(s)),
            Some(Noun::Declared(_, n)) => ok(ExprKind::Name(n)),
            Some(Noun::Now) => ok(ExprKind::Noun(Noun::Now.into())),
            Some(Noun::Random) => ok(ExprKind::Noun(Noun::Random.into())),
            Some(Noun::RandomBytes) => ok(ExprKind::Noun(Noun::RandomBytes.into())),
            Some(Noun::State) => fail(span, format!("the state is read by key: {name}.hits")),
            Some(Noun::Host(h)) => fail(span, format!("a host is called: {name}.get(\"/path\"), a request to {h}")),
            Some(Noun::Action { action, .. }) => fail(span, format!("an action is called: {name}(input) runs {action}")),
            Some(Noun::Vocab(Vocab::Leaf(l))) => ok(ExprKind::Name(l)),
            Some(Noun::Vocab(_)) => fail(span, format!("{name} is a handler or an answer, not a value")),
            None if name == "undefined" => fail(span, "undefined is written as a branch: c ? a : undefined"),
            None if name == "Math" || name == "Number" => fail(span, format!("{name} is a namespace: call its functions, {}", if name == "Math" { "Math.round(x)" } else { "Number.isInteger(x)" })),
            None if name == "NaN" || name == "Infinity" => fail(span, format!("{name} isn't a value a flow has: a leaf gives nothing where JavaScript gives {name}, so test for presence, x !== undefined, or give a fallback, x ?? 0")),
            None => fail(span, format!("unknown name \"{name}\"{}", if GLOBALS.contains(&name) { ": a flow has no globals; import what it uses" } else { "" })),
        }
    }

    fn static_member(&mut self, m: &js::StaticMemberExpression) -> R<Expr> {
        let span = self.span(m.span);
        let prop = m.property.name.as_str();
        if self.is_state(&m.object) {
            return self.state_read(prop, span);
        }
        if let Some(ns) = self.namespace(&m.object) {
            let constants = if ns == "Math" { MATH_CONSTANTS } else { NUMBER_CONSTANTS };
            if let Some((_, text)) = constants.iter().find(|(k, _)| *k == prop) {
                return Ok(Expr { kind: ExprKind::Number { value: text.parse().expect("a double's literal"), text: text.to_string() }, span });
            }
            if ns == "Number" && ["NaN", "POSITIVE_INFINITY", "NEGATIVE_INFINITY"].contains(&prop) {
                return fail(span, "a flow has no NaN or Infinity: a leaf gives nothing where JavaScript gives one");
            }
            let names = constants.iter().map(|(k, _)| format!("{ns}.{k}")).collect::<Vec<_>>().join(", ");
            return fail(span, format!("{ns}.{prop} isn't a value: {ns}'s constants are {names}, and its functions are called, {ns}.{prop}(…)"));
        }
        let base = self.expr(&m.object)?;
        if prop == "length" {
            let method = self.name(prop, m.property.span);
            let call = Expr { kind: ExprKind::TextOrList { subject: Box::new(receiver_of(&base)), method: method.clone(), args: vec![] }, span };
            let built = self.built_in_place(&m.object);
            return Ok(called(base, method, m.optional, built, call, span));
        }
        Ok(Expr { kind: ExprKind::Field { base: Box::new(base), name: self.name(prop, m.property.span), optional: m.optional }, span })
    }

    fn computed_member(&mut self, m: &js::ComputedMemberExpression) -> R<Expr> {
        let span = self.span(m.span);
        if let Some(store) = self.store_name(&m.object) {
            self.check_unwritten(&store, span)?;
        }
        let base = self.expr(&m.object)?;
        let key = self.expr(&m.expression)?;
        Ok(Expr { kind: ExprKind::Index { base: Box::new(base), key: Box::new(key), optional: m.optional }, span })
    }

    fn call(&mut self, c: &js::CallExpression) -> R<Expr> {
        let span = self.span(c.span);
        let ok = |kind: ExprKind| Ok(Expr { kind, span });
        if c.type_arguments.is_some() {
            return fail(span, "a call takes no type arguments");
        }
        match self.unwrap(&c.callee) {
            js::Expression::Identifier(i) => {
                let name = i.name.as_str();
                let callee = self.name(name, i.span);
                if self.lookup(name).is_some() {
                    return fail(callee.span, format!("\"{name}\" is a value, not something to call"));
                }
                if self.defs.contains_key(name) {
                    let args = self.positional(&c.arguments)?;
                    return ok(ExprKind::Call { callee, args });
                }
                if let Some((flow, action)) = self.action_named(name) {
                    return self.start(c, flow, action, callee, span);
                }
                match self.imports.get(name).cloned() {
                    Some(Noun::Vocab(Vocab::Leaf(leaf))) => {
                        let args = self.args(&c.arguments, &Takes::of_leaf(&leaf))?;
                        ok(ExprKind::Call { callee: Name { text: leaf, span: callee.span }, args })
                    }
                    Some(Noun::Vocab(Vocab::Status | Vocab::Respond)) => fail(span, "status(…) and respond(…) are a route's answer: return them"),
                    Some(Noun::Vocab(Vocab::Event | Vocab::Approval)) if self.frame.function => fail(span, FUNCTION_WAITS),
                    Some(Noun::Vocab(Vocab::Event)) => fail(span, "an event is waited for: await event(\"paid\")"),
                    Some(Noun::Vocab(Vocab::Approval)) => fail(span, "an approval is waited for: await approval(\"payout\", { people: 2 })"),
                    Some(Noun::Vocab(v)) => fail(span, format!("{} is a statement of the top level", vocab_word(&v))),
                    Some(_) => fail(callee.span, format!("\"{name}\" isn't something to call")),
                    None if self.consts.contains_key(name) => fail(callee.span, format!("\"{name}\" is a value, not something to call")),
                    None if NUMBER_GLOBALS.contains(&name) => self.number_global(c, name, span),
                    // `String(x)` as a template writes `x`; `String()` the empty text.
                    None if name == "String" => {
                        let mut args = self.counted(c, (0, 1), "String takes one value: String(x)", span)?;
                        Ok(match args.pop() {
                            Some(x) => leaf("as_text", &[], vec![x], span),
                            None => text_expr("", span),
                        })
                    }
                    None if let Some((leaf_name, params)) = text_global(name) => {
                        let args = self.counted(c, (1, 1), &format!("{name} takes one text: {name}(s)"), span)?;
                        Ok(leaf(leaf_name, params, args, span))
                    }
                    None if name == "escape" || name == "unescape" => {
                        fail(callee.span, format!("{name} is JavaScript's legacy form, which a flow doesn't read: {}(s)", if name == "escape" { "encodeURIComponent" } else { "decodeURIComponent" }))
                    }
                    // A flow's values never change in place: a copy is the value.
                    None if name == "structuredClone" => Ok(self.counted(c, (1, 1), "structuredClone takes one value: structuredClone(x)", span)?.remove(0)),
                    None => fail(callee.span, format!("unknown function \"{name}\": define it at the top level, or import the leaf from \"holon\"")),
                }
            }
            js::Expression::StaticMemberExpression(m) => self.method_call(c, m),
            _ => fail(span, "a call names what it calls: a function, a leaf, or a method of something imported"),
        }
    }

    /// The action `name` names, if it names one: another flow's, imported (its flow and action),
    /// or the file's own (no flow). A binding or a function of that name is not one.
    fn action_named(&self, name: &str) -> Option<(Option<String>, String)> {
        if self.lookup(name).is_some() || self.defs.contains_key(name) {
            return None;
        }
        match self.imports.get(name) {
            Some(Noun::Action { flow, action }) => Some((Some(flow.clone()), action.clone())),
            Some(_) => None,
            None => self.actions.contains(name).then(|| (None, name.to_string())),
        }
    }

    /// `payment(x)` without `await`: the action started and not waited for. It is answered once
    /// its run first waits, `{ run, waiting }` with the token for each point it waits at, or once
    /// it ends, as a JavaScript async function runs to its first `await` before it hands back its
    /// promise (the note's §9).
    fn start(&mut self, c: &js::CallExpression, flow: Option<String>, action: String, callee: Name, span: Span) -> R<Expr> {
        let at = callee.span;
        let target = match flow {
            Some(flow) => {
                let base = Expr { kind: ExprKind::Name(super::lower::call_noun(&flow)), span: at };
                Expr { kind: ExprKind::Field { base: Box::new(base), name: Name { text: action, span: at }, optional: false }, span: at }
            }
            None => Expr { kind: ExprKind::Name(action), span: at },
        };
        let mut args = vec![Arg { name: None, value: target }];
        args.extend(self.sent(c, &callee.text, span)?);
        Ok(Expr { kind: ExprKind::Call { callee: Name { text: "start".into(), span: at }, args }, span })
    }

    /// `await charge(x)`: another flow's action called and its answer read, `{ answer, run }`, or
    /// `{ error, message }` when it didn't run or waits. Waiting for the end of one that waits, the
    /// flow's own among them, comes with calls that park their caller (the note's §9).
    fn called(&mut self, c: &js::CallExpression, flow: Option<String>, action: String, callee: Name, span: Span) -> R<Expr> {
        let Some(flow) = flow else {
            let name = &callee.text;
            return fail(span, format!("await {name}(…) would wait for this flow's own action to end, which a flow can't yet: start it without await, const started = {name}(x), and answer with where it waits, started.waiting"));
        };
        let args = self.sent(c, &callee.text, span)?;
        let receiver = Name { text: super::lower::call_noun(&flow), span: callee.span };
        Ok(Expr { kind: ExprKind::Method { receiver, method: Name { text: action, span: callee.span }, args }, span })
    }

    /// What an action is sent: one value, or nothing.
    fn sent(&mut self, c: &js::CallExpression, name: &str, span: Span) -> R<Vec<Arg>> {
        let args = self.positional(&c.arguments)?;
        if args.len() > 1 {
            return fail(span, format!("an action is sent one value: {name}({{ … }}), a record for more"));
        }
        Ok(args)
    }

    /// `await event("paid", { expires: "1d" })`: the run waits for the event, as `await paid,
    /// expires: 1d` does. With `approval`, `await approval("payout", { expires: "1d", people: 2 })`:
    /// it waits for people to decide; with `steps`, for each step in turn
    /// (`docs/L4s/approval-steps-plan.md` §4).
    fn event(&mut self, c: &js::CallExpression, span: Span, approval: bool) -> R<Expr> {
        let (word, shape) = if approval {
            ("approval", "await approval(\"payout\", { expires: \"1d\", people: 2 })")
        } else {
            ("event", "await event(\"paid\", { expires: \"1d\" })")
        };
        if self.frame.function {
            return fail(span, FUNCTION_WAITS);
        }
        if self.frame.socket {
            return fail(span, SOCKET_WAITS);
        }
        if self.frame.route {
            return fail(span, ROUTE_WAITS);
        }
        if !std::mem::take(&mut self.frame.wait_here) {
            return fail(span, WAIT_ALONE);
        }
        let args: Vec<&js::Expression> = c.arguments.iter().filter_map(|a| a.as_expression()).collect();
        if args.len() != c.arguments.len() || args.is_empty() || args.len() > 2 {
            return fail(span, format!("{word} takes its name, then its options: {shape}"));
        }
        let js::Expression::StringLiteral(name) = self.unwrap(args[0]) else {
            return fail(self.span(args[0].span()), format!("an {word}'s name is written in quotes: {shape}"));
        };
        let (mut expires, mut people, mut steps, mut order, mut shows) = (None, None, None, None, None);
        if let Some(o) = args.get(1) {
            let js::Expression::ObjectExpression(o) = self.unwrap(o) else {
                return fail(self.span(o.span()), format!("{word}'s options are an object: {shape}"));
            };
            for (key, value, at) in self.fields(o)? {
                match key.as_str() {
                    "people" if approval => {
                        let n = match self.unwrap(value) {
                            js::Expression::NumericLiteral(n) if n.value.fract() == 0.0 && (1.0..=5.0).contains(&n.value) => n.value as u8,
                            _ => return fail(self.span(value.span()), "people is how many different people approve, a number from 1 to 5: { people: 2 }"),
                        };
                        people = Some((n, at));
                        continue;
                    }
                    "steps" if approval => {
                        steps = Some((self.approval_steps(value)?, self.span(value.span())));
                        continue;
                    }
                    "order" if approval => {
                        let any = match self.unwrap(value) {
                            js::Expression::StringLiteral(s) if s.value == "sequence" => false,
                            js::Expression::StringLiteral(s) if s.value == "any" => true,
                            _ => return fail(self.span(value.span()), "order is \"sequence\" (when left out), each step after the one before, or \"any\": order: \"any\""),
                        };
                        order = Some((any, at));
                        continue;
                    }
                    "shows" if approval => {
                        shows = Some(Box::new(self.expr(value)?));
                        continue;
                    }
                    "expires" => {}
                    _ => {
                        let options = if approval { "expires, people, steps, order and shows" } else { "expires" };
                        return fail(at, format!("{word}'s options are {options}, not \"{key}\""));
                    }
                }
                let js::Expression::StringLiteral(s) = self.unwrap(value) else {
                    return fail(self.span(value.span()), format!("expires is a duration in quotes: {shape}"));
                };
                let Some(seconds) = duration(s.value.as_str()) else {
                    return fail(self.span(s.span), format!("{:?} isn't a duration: \"60s\", \"5m\", \"2h\", \"1d\"", s.value.as_str()));
                };
                expires = Some(Box::new(Expr { kind: ExprKind::Duration { seconds, text: s.value.to_string() }, span: self.span(s.span) }));
            }
        }
        let approval = if approval { Some(approval_of(people, steps, order)?) } else { None };
        Ok(Expr { kind: ExprKind::Await { name: self.name(name.value.as_str(), name.span), expires, approval, shows }, span })
    }

    /// An approval's `steps`: a list, each item a step (`{ role: "reviewer" }`) or a stage of two
    /// or more steps taken in any order (`[{ role: "a" }, { role: "b" }]`). Its stages, one step
    /// each where it has none, and whether it has one: `order` goes only with a flat list.
    fn approval_steps(&self, value: &js::Expression) -> R<WrittenSteps> {
        const SHAPE: &str = "steps is a list of steps: steps: [{ role: \"reviewer\" }, { role: \"approver\" }]";
        let js::Expression::ArrayExpression(list) = self.unwrap(value) else {
            return fail(self.span(value.span()), SHAPE);
        };
        if list.elements.is_empty() {
            return fail(self.span(list.span), "an approval has at least one step: steps: [{ role: \"approver\" }]");
        }
        let (mut stages, mut nested) = (Vec::new(), false);
        for item in &list.elements {
            let Some(e) = item.as_expression().map(|e| self.unwrap(e)) else {
                return fail(self.span(item.span()), SHAPE);
            };
            let js::Expression::ArrayExpression(stage) = e else {
                stages.push(vec![self.approval_slot(e)?]);
                continue;
            };
            nested = true;
            match stage.elements.len() {
                0 => return fail(self.span(stage.span), "a stage has two or more steps, taken in any order: [{ role: \"a\" }, { role: \"b\" }]"),
                1 => return fail(self.span(stage.span), "a stage of one step is that step: write { role: \"a\" }, not [{ role: \"a\" }]"),
                _ => {}
            }
            let mut slots = Vec::new();
            for item in &stage.elements {
                match item.as_expression().map(|e| self.unwrap(e)) {
                    Some(js::Expression::ArrayExpression(inner)) => {
                        return fail(self.span(inner.span), "a stage is a list of steps, not of stages: steps: [[{ role: \"a\" }, { role: \"b\" }], { role: \"c\" }]");
                    }
                    Some(e) => slots.push(self.approval_slot(e)?),
                    None => return fail(self.span(item.span()), SHAPE),
                }
            }
            stages.push(slots);
        }
        Ok((stages, nested))
    }

    /// One step of an approval: `{ role: "reviewer" }`, with `kind: "agent"` when an agent takes it,
    /// `people: 2` when more than one does, and `starter: true` when whoever started the run may
    /// take it (left out, they may not: one form). With no role, anyone holding `run.decide` takes
    /// it, a person.
    fn approval_slot(&self, e: &js::Expression) -> R<approval::Slot> {
        let js::Expression::ObjectExpression(o) = e else {
            return fail(self.span(e.span()), "a step is an object: { role: \"reviewer\" }, { role: \"classifier\", kind: \"agent\" }");
        };
        let mut slot = approval::Slot { kind: approval::SlotKind::Person, role: None, people: 1, starter: false };
        for (key, value, at) in self.fields(o)? {
            match key.as_str() {
                "role" => match self.unwrap(value) {
                    js::Expression::StringLiteral(s) if approval::is_role(&s.value) => slot.role = Some(s.value.to_string()),
                    js::Expression::StringLiteral(s) => return fail(self.span(s.span), format!("\"{}\" isn't a role's name: letters, digits, - and _, at most 64", s.value)),
                    _ => return fail(self.span(value.span()), "a step's role is a name in quotes: { role: \"reviewer\" }"),
                },
                "kind" => {
                    slot.kind = match self.unwrap(value) {
                        js::Expression::StringLiteral(s) if s.value == "person" => approval::SlotKind::Person,
                        js::Expression::StringLiteral(s) if s.value == "agent" => approval::SlotKind::Agent,
                        _ => return fail(self.span(value.span()), "a step's kind is \"person\" (when left out) or \"agent\": a service never decides an approval"),
                    }
                }
                "people" => {
                    slot.people = match self.unwrap(value) {
                        js::Expression::NumericLiteral(n) if n.value.fract() == 0.0 && (1.0..=f64::from(approval::MAX_PEOPLE)).contains(&n.value) => n.value as u8,
                        _ => return fail(self.span(value.span()), "a step's people is how many different principals take it, a number from 1 to 5: { role: \"approver\", people: 2 }"),
                    }
                }
                "starter" => match self.unwrap(value) {
                    js::Expression::BooleanLiteral(b) if b.value => slot.starter = true,
                    _ => return fail(self.span(value.span()), "starter: true lets whoever started the run, or one acting for them, take the step; left out, they may not: { role: \"editor\", starter: true }"),
                },
                other => return fail(at, format!("a step's fields are role, kind, people and starter, not \"{other}\"")),
            }
        }
        if slot.kind == approval::SlotKind::Agent && slot.role.is_none() {
            return fail(self.span(o.span), "an agent's step names the role it decides by: { role: \"classifier\", kind: \"agent\" }");
        }
        Ok(slot)
    }

    /// `console.log("paid", order.id)`, as the standard library has it: a line for the deployment's
    /// log, which the host keeps apart from its runs (`docs/L4s/logs-L4.md`). The level is the
    /// method (`log`, `info`, `debug`, `warn`, `error`). Several arguments are one text, `paid
    /// ${order.id}`, so a flow's text has one form for a line.
    fn log_call(&mut self, c: &js::CallExpression, method: &str, method_at: Span, span: Span) -> R<Expr> {
        let level = match method {
            "log" | "info" | "debug" | "warn" | "error" => method,
            other => return fail(method_at, format!("console has no \"{other}\" here: console.log, info, debug, warn or error")),
        };
        let args = self.positional(&c.arguments)?;
        if args.is_empty() {
            return fail(span, "a log line takes what to write: console.log(\"paid\", order.id)");
        }
        let message = if args.len() == 1 {
            args.into_iter().next().map(|a| a.value).expect("one argument")
        } else {
            let mut parts = Vec::new();
            for (i, a) in args.into_iter().enumerate() {
                if i > 0 {
                    parts.push(Part::Text(" ".into()));
                }
                parts.push(Part::Expr(a.value));
            }
            Expr { kind: ExprKind::Interpolated(parts), span }
        };
        let kind = ExprKind::Method {
            receiver: Name { text: "@log".into(), span },
            method: Name { text: level.into(), span: method_at },
            args: vec![Arg { name: None, value: message }],
        };
        Ok(Expr { kind, span })
    }

    /// `notes.list({ limit: 50 })`, `api.post("/p", { body })`, `JSON.parse(text)`, `xs.map(f)`.
    fn method_call(&mut self, c: &js::CallExpression, m: &js::StaticMemberExpression) -> R<Expr> {
        let span = self.span(c.span);
        let ok = |kind: ExprKind| Ok(Expr { kind, span });
        let method = m.property.name.as_str();
        let method_name = self.name(method, m.property.span);
        if let js::Expression::Identifier(r) = self.unwrap(&m.object)
            && self.lookup(r.name.as_str()).is_none()
            && !self.defs.contains_key(r.name.as_str())
            && !self.consts.contains_key(r.name.as_str())
        {
            let receiver = r.name.as_str();
            match (self.imports.get(receiver).cloned(), receiver) {
                (Some(Noun::Host(host)), _) => {
                    let mut args = vec![Arg { name: None, value: Expr { kind: ExprKind::Text(host), span: self.span(r.span) } }];
                    args.extend(self.args(&c.arguments, &Takes::request())?);
                    return ok(ExprKind::Method { receiver: Name { text: "http".into(), span: self.span(r.span) }, method: method_name, args });
                }
                (Some(Noun::Declared(kind, name)), _) => {
                    if matches!((kind, method), ("collection", "list") | ("folder", "list" | "lines" | "slice")) {
                        self.check_unwritten(&name, span)?;
                    }
                    let takes = Takes::of_method(kind, method);
                    let args = self.args(&c.arguments, &takes)?;
                    return ok(ExprKind::Method { receiver: Name { text: name, span: self.span(r.span) }, method: method_name, args });
                }
                (Some(Noun::Vocab(Vocab::Stripe)), _) => {
                    let args = self.args(&c.arguments, &Takes::of_leaf("stripe_verify"))?;
                    return ok(ExprKind::Method { receiver: Name { text: "stripe".into(), span: self.span(r.span) }, method: method_name, args });
                }
                (Some(Noun::State), _) => return fail(span, format!("the state is read and written by key: {receiver}.k, {receiver}.k = v")),
                (None, "console") => return self.log_call(c, method, method_name.span, span),
                (None, "JSON") => return self.json_call(c, method, method_name.span, span),
                (None, "Object") => return self.object_call(c, method, method_name.span, span),
                (None, "Date") => return self.date_call(c, method, method_name.span, span),
                (None, "Math") => return self.math_call(c, method, method_name.span, span),
                (None, "Array") => return self.array_call(c, method, method_name.span, span),
                (None, "Number") => return self.number_call(c, method, method_name.span, span),
                (None, "String") => return self.string_call(c, method, method_name.span, span),
                (None, g) if GLOBALS.contains(&g) => return fail(self.span(r.span), format!("{g} isn't there: a flow has no globals; import what it uses")),
                _ => {}
            }
        }
        // A Date's: on `new Date(x)`, or a Date the handler bound.
        if let Some(n) = self.new_date(&m.object) {
            let x = self.date_arg(n)?;
            let subject = self.text(m.object.span()).to_string();
            return self.date_method(c, method, method_name.span, x, true, &subject, span);
        }
        if let Some(name) = self.date_local(&m.object) {
            let subject = self.text(m.object.span()).to_string();
            if let Some(setter) = self.frame.changed.get(&name) {
                return fail(span, format!("\"{subject}\" is read after {subject}.{setter}(…) changed it in place: give the change a statement of its own, {subject}.{setter}(…), and read {subject} after it"));
            }
            let x = Expr { kind: ExprKind::Name(name), span: self.span(m.object.span()) };
            return self.date_method(c, method, method_name.span, x, false, &subject, span);
        }
        // A method of a value: the library's, mapped to the leaves that have them.
        if MUTATORS.contains(&method) && !IN_PLACE.contains(&method) {
            return fail(span, moved(method, self.text(m.object.span())));
        }
        let changed = if IN_PLACE.contains(&method) { self.in_place(m, method)? } else { None };
        // Read as JavaScript reads it: what it is called on, the method off it, then the call
        // (stage 3 step 8).
        let base = self.expr(&m.object)?;
        let call = self.value_method(c, method, method_name.span, &base, receiver_of(&base), span)?;
        if let Some(name) = changed {
            self.frame.changed.insert(name, method.to_string());
        }
        let built = self.built_in_place(&m.object);
        Ok(called(base, method_name, m.optional, built, call, span))
    }

    /// `xs.sort()`, `reverse()`, `fill(…)` or `copyWithin(…)` as a value (IN_PLACE): read as the
    /// list it answers when the list is made where it is called, or is a binding of the handler's
    /// own, which is then read no more (its lowering name, to mark once the call is read). On a
    /// list something else holds too, refused, naming the value form.
    fn in_place(&self, m: &js::StaticMemberExpression, method: &str) -> R<Option<String>> {
        let at = self.span(m.span);
        let xs = self.text(m.object.span());
        let form = value_form(xs, method);
        match self.unwrap(&m.object) {
            js::Expression::Identifier(i) => match self.lookup(i.name.as_str()) {
                Some(Local::Bound(n) | Local::Var(Some(n))) => {
                    if self.frame.params.contains(i.name.as_str()) {
                        return fail(at, format!("\"{xs}\" is a parameter, which {method} would change in place for whoever passed it too: write {form}"));
                    }
                    if self.frame.shared.contains(&n) {
                        return fail(at, format!("\"{xs}\" is held elsewhere too (by another name, a record or a write), which {method} would change in place behind it: write {form}"));
                    }
                    Ok(Some(n))
                }
                Some(Local::Alias(_)) => fail(at, format!("{method} would change {xs} in place, and what it is a part of with it: write {form}")),
                None if self.consts.contains_key(i.name.as_str()) => fail(at, format!("{method} would change {xs}, the flow's own, in place for every run: write {form}")),
                _ => Ok(None),
            },
            js::Expression::StaticMemberExpression(_) | js::Expression::ComputedMemberExpression(_) | js::Expression::ChainExpression(_) => {
                fail(at, format!("{method} would change {xs} in place, and what holds it with it: write {form}"))
            }
            _ => Ok(None),
        }
    }

    /// A text's, a list's or a number's method, on `subject` (what it is called on as its call
    /// reads it, [`ExprKind::Receiver`]; `seen` as it is written): the leaf that does it, or the
    /// composite lists.md gives for it.
    fn value_method(&mut self, c: &js::CallExpression, method: &str, at: Span, seen: &Expr, subject: Expr, span: Span) -> R<Expr> {
        let call = |leaf: &str, args: Vec<Arg>| Ok(Expr { kind: ExprKind::Call { callee: Name { text: leaf.into(), span: at }, args }, span });
        let first = |subject: Expr| Arg { name: None, value: subject };
        let n = c.arguments.len();
        // Those that take a function.
        match (method, n) {
            ("map", 1) => return self.mapped(subject, seen, &c.arguments[0], "map", span),
            ("reduce" | "reduceRight", 2) => {
                let f = self.function_arg(&c.arguments[0], method, 2)?;
                let init = self.positional(&c.arguments[1..])?.remove(0);
                let list = if method == "reduce" { subject } else { leaf("reverse", &[], vec![subject], span) };
                return Ok(leaf_with("fold", &[], vec![init, first(list), f], span));
            }
            // The first item is the start: `tail(xs).reduce(f, head(xs))`.
            ("reduce", 1) => {
                if !rereadable(seen) {
                    return fail(span, "reduce without a start reads the list twice, its first item and the rest: name it first, const xs = …, or give the start, xs.reduce(f, start)");
                }
                let f = self.function_arg(&c.arguments[0], method, 2)?;
                let init = leaf("head", &[], vec![subject.clone()], span);
                let rest = leaf("tail", &[], vec![subject], span);
                return Ok(leaf_with("fold", &[], vec![first(init), first(rest), f], span));
            }
            ("flatMap", 1) => {
                let f = self.function_arg(&c.arguments[0], method, 1)?;
                let mapped = leaf_with("map", &[], vec![first(subject), f], span);
                return Ok(leaf("flat", &[], vec![mapped], span));
            }
            ("toSorted" | "sort", 1) => {
                let f = self.function_arg(&c.arguments[0], method, 2)?;
                return Ok(leaf_with("sort_by", &[], vec![first(subject), f], span));
            }
            (m, 1) if let Some(test) = tester(m) => {
                let f = self.function_arg(&c.arguments[0], m, 1)?;
                return Ok(leaf_with(test, &[], vec![first(subject), f], span));
            }
            ("map" | "flatMap", _) => return fail(span, format!("{method} takes one function: xs.{method}((x) => …)")),
            (m, _) if tester(m).is_some() => return fail(span, format!("{method} takes one function: xs.{method}((x) => …)")),
            ("reduce", _) => return fail(span, "reduce takes a function and, if there is one, the start: xs.reduce((acc, x) => …, 0)"),
            ("reduceRight", _) => return fail(span, "reduceRight takes a function and the start: xs.reduceRight((acc, x) => …, init)"),
            _ => {}
        }
        // Those whose arguments aren't plain values.
        match method {
            "toSpliced" => {
                let mut args = c.arguments.iter();
                let shape = "toSpliced takes where to start, how many to take out and the items to put in: xs.toSpliced(start, count, ...items)";
                let mut fixed = vec![first(subject)];
                for a in args.by_ref().take(2) {
                    let Some(e) = a.as_expression() else { return fail(self.span(a.span()), shape) };
                    fixed.push(first(self.expr(e)?));
                }
                if fixed.len() < 2 {
                    return fail(span, shape);
                }
                let items: Vec<(bool, &js::Expression)> = args.map(|a| match a {
                    js::Argument::SpreadElement(s) => (true, &s.argument),
                    a => (false, a.as_expression().expect("an argument that isn't a spread")),
                }).collect();
                if !items.is_empty() {
                    fixed.push(first(self.list_of(items, span)?));
                }
                return Ok(leaf_with("to_spliced", &[], fixed, span));
            }
            "flat" => {
                let depth = match c.arguments.as_slice() {
                    [] => None,
                    [a] => match a.as_expression().map(|e| self.unwrap(e)) {
                        Some(js::Expression::Identifier(i)) if i.name == "Infinity" && self.lookup("Infinity").is_none() => Some("all".to_string()),
                        Some(e) => match self.expr(e)?.kind {
                            ExprKind::Number { text, .. } => Some(text),
                            _ => return fail(self.span(a.span()), "flat's depth is a number written in place, or Infinity: xs.flat(2)"),
                        },
                        None => return fail(self.span(a.span()), "flat's depth is a number written in place, or Infinity: xs.flat(2)"),
                    },
                    _ => return fail(span, "flat takes how deep it spreads, if not one: xs.flat(2), xs.flat(Infinity)"),
                };
                let params: Vec<(&str, &str)> = depth.as_deref().map(|d| ("depth", d)).into_iter().collect();
                return Ok(leaf("flat", &params, vec![subject], span));
            }
            // A text's joins each argument as `String(x)` writes it; a list's spreads a list into
            // it and adds anything else. On a text written in place, the text's; otherwise the
            // lowering decides by the type of the node that made the subject.
            "concat" => {
                let args = self.positional(&c.arguments)?;
                if args.is_empty() {
                    return Ok(subject);
                }
                if matches!(seen.kind, ExprKind::Text(_) | ExprKind::Interpolated(_)) {
                    let mut parts = vec![subject];
                    parts.extend(args.into_iter().map(|a| joined(a.value)));
                    return Ok(leaf("concat", &[], parts, span));
                }
                return Ok(Expr { kind: ExprKind::TextOrList { subject: Box::new(subject), method: Name { text: method.into(), span: at }, args }, span });
            }
            // Regular expressions wait (texts.md, "Regular expressions").
            "match" | "matchAll" | "search" => return fail(at, format!("{method} takes a regular expression, which a flow has none of yet: do it in a js() function")),
            "replace" | "replaceAll" | "split" if c.arguments.first().and_then(|a| a.as_expression()).is_some_and(|e| matches!(self.unwrap(e), js::Expression::RegExpLiteral(_))) => {
                return fail(self.span(c.arguments[0].span()), format!("a regular expression, which a flow has none of yet: {method} takes a text, or do it in a js() function"));
            }
            "replace" | "replaceAll" if c.arguments.get(1).and_then(|a| a.as_expression()).is_some_and(|e| matches!(self.unwrap(e), js::Expression::ArrowFunctionExpression(_) | js::Expression::FunctionExpression(_))) => {
                return fail(self.span(c.arguments[1].span()), format!("{method} takes the replacement as a text, where $& is the match: a function in its place is done in a js() function"));
            }
            _ => {}
        }
        let rest = self.positional(&c.arguments)?;
        let values = |rest: Vec<Arg>| rest.into_iter().map(|a| a.value).collect::<Vec<_>>();
        let with = |subject: Expr, rest: Vec<Arg>| [vec![subject], values(rest)].concat();
        match (method, rest.len()) {
            ("split", 1) | ("join", 1) | ("indexOf", 1) => {
                let leaf = match method {
                    "split" => "split",
                    "join" => "join",
                    _ => "index_of",
                };
                let mut args = vec![first(subject)];
                args.extend(rest);
                call(leaf, args)
            }
            ("join", 0) => call("join", vec![first(subject), first(text_expr(",", span))]),
            ("toUpperCase" | "toLocaleUpperCase", 0) => call("uppercase", vec![first(subject)]),
            ("toLowerCase" | "toLocaleLowerCase", 0) => call("lowercase", vec![first(subject)]),
            ("toLocaleUpperCase" | "toLocaleLowerCase" | "localeCompare", _) => {
                let instead = if method == "localeCompare" { "a < b ? -1 : a > b ? 1 : 0 compares in code units" } else { "toUpperCase() and toLowerCase() use Unicode's own mappings" };
                fail(at, format!("a flow has no locale: {instead}"))
            }
            // A list's, and some a text's too: one leaf that takes either; the position to start
            // from, when given, its `from`.
            ("at", 1) => Ok(leaf("at", &[], with(subject, rest), span)),
            ("indexOf", 2) => Ok(leaf("index_of", &[], with(subject, rest), span)),
            ("includes", 1 | 2) => Ok(leaf("includes", &[], with(subject, rest), span)),
            ("lastIndexOf", 1 | 2) => Ok(leaf("last_index_of", &[], with(subject, rest), span)),
            ("split", 2) => Ok(leaf("split", &[], with(subject, rest), span)),
            // A text's: the subject is taken as one, and the leaf gives nothing for anything else.
            // `charAt()` and `charCodeAt()` read 0, as JavaScript reads the index left out.
            ("charAt", 0 | 1) => Ok(leaf("text_at", &[], with(subject, or_zero(rest, span)), span)),
            ("charCodeAt" | "codePointAt", 0 | 1) => {
                let mode = if method == "charCodeAt" { "unit" } else { "point" };
                Ok(leaf("code_at", &[("mode", mode)], with(subject, or_zero(rest, span)), span))
            }
            ("startsWith" | "endsWith", 1 | 2) => Ok(leaf("text_contains", &[("at", if method == "startsWith" { "start" } else { "end" })], with(subject, rest), span)),
            ("trim" | "trimStart" | "trimEnd", 0) => {
                let side = match method {
                    "trim" => "both",
                    "trimStart" => "start",
                    _ => "end",
                };
                Ok(leaf("trim", &[("side", side)], vec![subject], span))
            }
            ("padStart" | "padEnd", 1 | 2) => Ok(leaf("pad", &[("side", if method == "padStart" { "start" } else { "end" })], with(subject, rest), span)),
            ("repeat", 1) => Ok(leaf("repeat", &[], with(subject, rest), span)),
            ("replace" | "replaceAll", 2) => Ok(leaf("replace", &[("count", if method == "replace" { "first" } else { "all" })], with(subject, rest), span)),
            ("normalize", 0) => Ok(leaf("normalize", &[], vec![subject], span)),
            ("normalize", 1) => match &rest[0].value.kind {
                ExprKind::Text(form) if ["NFC", "NFD", "NFKC", "NFKD"].contains(&form.as_str()) => {
                    let form = form.clone();
                    Ok(leaf("normalize", &[("form", &form)], vec![subject], span))
                }
                _ => fail(rest[0].value.span, "normalize's form is \"NFC\", \"NFD\", \"NFKC\" or \"NFKD\", written in place"),
            },
            ("isWellFormed", 0) => Ok(leaf("is_well_formed", &[], vec![subject], span)),
            // A text is always well formed in a flow: the text itself, and nothing for anything
            // else, as `concat` gives.
            ("toWellFormed", 0) => Ok(leaf("concat", &[], vec![subject, text_expr("", span)], span)),
            ("valueOf", 0) => Ok(subject),
            ("toReversed" | "reverse", 0) => Ok(leaf("reverse", &[], vec![subject], span)),
            ("toSorted" | "sort", 0) => Ok(leaf("sort", &[], vec![subject], span)),
            ("slice", 0) => Ok(subject),
            ("slice", 1 | 2) => Ok(leaf("slice", &[("mode", "end")], with(subject, rest), span)),
            ("substring", 1 | 2) => Ok(leaf("slice", &[("mode", "substring")], with(subject, rest), span)),
            ("with", 2) => Ok(leaf("with_item", &[], with(subject, rest), span)),
            ("fill", 1..=3) => Ok(leaf("fill", &[], with(subject, rest), span)),
            ("copyWithin", 1..=3) => Ok(leaf("copy_within", &[], with(subject, rest), span)),
            ("includes" | "indexOf" | "lastIndexOf", _) => fail(span, format!("{method} takes the item and where to start from, if not the {}: xs.{method}(x, i)", if method == "lastIndexOf" { "end" } else { "start" })),
            ("split", _) => fail(span, "split takes the separator and, if there is one, how many pieces to keep: s.split(\",\", 2)"),
            ("charAt" | "charCodeAt" | "codePointAt" | "substring" | "startsWith" | "endsWith" | "trim" | "trimStart" | "trimEnd" | "padStart" | "padEnd" | "repeat" | "replace" | "replaceAll" | "normalize" | "isWellFormed" | "toWellFormed" | "valueOf", _) => {
                let shape = match method {
                    "substring" => "s.substring(start, end), the end left out for the rest".into(),
                    "charAt" | "charCodeAt" | "codePointAt" => format!("s.{method}(i)"),
                    "startsWith" => "s.startsWith(t), or s.startsWith(t, i) from i".into(),
                    "endsWith" => "s.endsWith(t), or s.endsWith(t, i) ending at i".into(),
                    "padStart" | "padEnd" => format!("s.{method}(n), or s.{method}(n, fill)"),
                    "repeat" => "s.repeat(n)".into(),
                    "replace" | "replaceAll" => format!("s.{method}(t, replacement)"),
                    "normalize" => "s.normalize(), or s.normalize(\"NFD\")".into(),
                    _ => format!("s.{method}()"),
                };
                fail(span, format!("{method} is written {shape}"))
            }
            ("keys" | "entries" | "values", 0) => fail(at, format!("xs.{method}() is an iterator, which a flow has none of: [...xs.{method}()] is the list")),
            ("at" | "with" | "toReversed" | "toSorted" | "reverse" | "sort" | "slice" | "fill" | "copyWithin" | "join", _) => {
                let shape = match method {
                    "at" => "xs.at(i)",
                    "with" => "xs.with(i, value)",
                    "toReversed" | "reverse" => "xs.toReversed()",
                    "toSorted" | "sort" => "xs.toSorted(), or xs.toSorted((a, b) => …)",
                    "slice" => "xs.slice(start, end), the end left out for the rest",
                    "fill" => "xs.fill(value, start, end), the start and end left out for the whole list",
                    "copyWithin" => "xs.copyWithin(target, start, end)",
                    _ => "xs.join(sep), or xs.join() for \",\"",
                };
                fail(span, format!("{method} is written {shape}"))
            }
            // A number's: only a number has these, so the subject is taken as one.
            ("toFixed" | "toPrecision" | "toExponential", 0 | 1) => {
                let style = match method {
                    "toFixed" => "fixed",
                    "toPrecision" => "precision",
                    _ => "exponential",
                };
                let mut args = vec![subject];
                args.extend(rest.into_iter().map(|a| a.value));
                Ok(leaf("number_format", &[("style", style)], args, span))
            }
            // With a radix, only a number's; without one, a text's and a list's too, so the
            // lowering takes it on a value it knows is a number.
            ("toString", 1) => {
                let radix = rest.into_iter().map(|a| a.value).collect::<Vec<_>>();
                Ok(leaf("number_format", &[("style", "string")], [vec![subject], radix].concat(), span))
            }
            ("toString", 0) => {
                let mut e = leaf("number_format", &[("style", "string")], vec![subject], span);
                if let ExprKind::Leaf { number, .. } = &mut e.kind {
                    *number = true;
                }
                Ok(e)
            }
            ("toFixed" | "toPrecision" | "toExponential" | "toString", _) => fail(span, format!(".{method}(…) takes one number at most")),
            ("toLocaleString", _) => fail(at, "a flow has no locale: toFixed(d) writes a number with d decimals"),
            ("hasOwnProperty", 1) => Ok(leaf("has", &[], with(subject, rest), span)),
            ("hasOwnProperty", _) => fail(span, "hasOwnProperty takes the key: r.hasOwnProperty(k)"),
            _ if is_date_method(method) => fail(at, format!("{method} is a Date's: new Date(x).{method}(…), x a time value or a text, or a Date bound with const d = new Date(x)")),
            _ => fail(at, format!("no leaf does .{method}(…): do it in a js() function")),
        }
    }

    /// `xs.map(f)`, and `Array.from(xs, f)`: `map`, with `(x, i) => …` read as
    /// `indices(xs).map((i) => …)`, `x` as `get(xs, i)` (lists.md, "Composites"). A function
    /// that answers what it is given is the list itself: `(x) => x` is `xs`, `(x, i) => i`
    /// `indices(xs)`. `seen`: the list as written, which the function reads by index (a method's
    /// `list` is what it is called on, read in its call, [`ExprKind::Receiver`]).
    fn mapped(&mut self, list: Expr, seen: &Expr, a: &js::Argument, method: &str, span: Span) -> R<Expr> {
        let indexed = matches!(a.as_expression().map(|e| self.unwrap(e)), Some(js::Expression::ArrowFunctionExpression(f)) if f.params.items.len() == 2);
        if indexed {
            if !rereadable(seen) {
                return fail(span, format!("{method} with an index, (x, i) => …, reads the list by index: name it first, const xs = …, and map that"));
            }
            let indices = leaf("indices", &[], vec![list], span);
            let f = self.function_with(a, method, Hands::Indexed(seen.clone()))?;
            if answers_its_parameter(&f.value) {
                return Ok(indices);
            }
            return Ok(leaf_with("map", &[], vec![arg(indices), f], span));
        }
        let f = self.function_arg(a, method, 1)?;
        if answers_its_parameter(&f.value) {
            return Ok(list);
        }
        Ok(leaf_with("map", &[], vec![arg(list), f], span))
    }

    /// What spreading `e` gives as a list: `new Set(xs)` its items once each (`unique`),
    /// `xs.keys()` its indices, `xs.entries()` its pairs and `xs.values()` the list itself;
    /// anything else, itself.
    /// Whether `e`, a method's object, is a list written in place (`[a, b]`, `[...xs]`):
    /// JavaScript makes it before it reads the method off it, so the method's read can't fail
    /// (stage 3 step 8; `[...xs]` is `xs` to the lowering, which can't tell). Of a missing `xs`,
    /// `[...xs]` is missing, as a spread of one is (§6.3), and the method gives nothing. A
    /// template isn't one: `` `${a}` `` of a missing `a` is nothing too, as `String(a)` is (the
    /// printer writes `String(a)` as that template), and a method read off it is checked.
    fn built_in_place(&self, e: &js::Expression) -> bool {
        matches!(self.unwrap(e), js::Expression::ArrayExpression(_))
    }

    fn spread_list(&mut self, e: &js::Expression) -> R<Expr> {
        let span = self.span(e.span());
        match self.unwrap(e) {
            js::Expression::NewExpression(n) if matches!(self.unwrap(&n.callee), js::Expression::Identifier(i) if i.name == "Set" && self.lookup("Set").is_none()) => match n.arguments.as_slice() {
                [] => Ok(Expr { kind: ExprKind::List(vec![]), span }),
                [js::Argument::SpreadElement(s)] => fail(self.span(s.span), "a Set is made of one list: [...new Set(xs)]"),
                [a] => {
                    let xs = self.expr(a.as_expression().expect("an argument that isn't a spread"))?;
                    Ok(leaf("unique", &[], vec![xs], span))
                }
                _ => fail(span, "a Set is made of one list: [...new Set(xs)]"),
            },
            js::Expression::CallExpression(c)
                if c.arguments.is_empty()
                    && let js::Expression::StaticMemberExpression(m) = self.unwrap(&c.callee)
                    && matches!(m.property.name.as_str(), "keys" | "entries" | "values")
                    && !self.is_global(&m.object) =>
            {
                // A method of what it is called on, read off it first (stage 3 step 8).
                let xs = self.expr(&m.object)?;
                let it = receiver_of(&xs);
                let call = match m.property.name.as_str() {
                    "keys" => leaf("indices", &[], vec![it], span),
                    "entries" => leaf("entries", &[], vec![it], span),
                    _ => it,
                };
                let built = self.built_in_place(&m.object);
                Ok(called(xs, self.name(m.property.name.as_str(), m.property.span), m.optional, built, call, span))
            }
            _ => self.expr(e),
        }
    }

    /// Whether `e` is a name the file doesn't bind: an import, or one of JavaScript's (`Object`).
    fn is_global(&self, e: &js::Expression) -> bool {
        matches!(self.unwrap(e), js::Expression::Identifier(i) if self.lookup(i.name.as_str()).is_none() && !self.defs.contains_key(i.name.as_str()) && !self.consts.contains_key(i.name.as_str()))
    }

    /// A list written as items and spreads, `[a, ...xs, b]`: `append` for an item after a spread,
    /// `extend` for a spread after anything, and a spread alone the list it spreads.
    fn list_of(&mut self, items: Vec<(bool, &js::Expression)>, span: Span) -> R<Expr> {
        let mut list: Option<Expr> = None;
        let mut plain = Vec::new();
        for (spread, e) in items {
            if spread {
                let spread = self.spread_list(e)?;
                let before = match list.take() {
                    None if plain.is_empty() => None,
                    None => Some(Expr { kind: ExprKind::List(std::mem::take(&mut plain)), span }),
                    l => l,
                };
                list = Some(match before {
                    None => spread,
                    Some(l) => call("extend", vec![arg(l), arg(spread)], span),
                });
            } else {
                let value = self.expr(e)?;
                self.share(e);
                match list.take() {
                    Some(l) => list = Some(call("append", vec![arg(l), arg(value)], span)),
                    None => plain.push(value),
                }
            }
        }
        Ok(list.unwrap_or(Expr { kind: ExprKind::List(plain), span }))
    }

    /// `Array.isArray(x)`, `Array.of(a, b)` and `Array.from(…)`: `is_list`, the list written, and
    /// the list given (`map`ped through a function when there is one), or `range(n)` for
    /// `{ length: n }`.
    fn array_call(&mut self, c: &js::CallExpression, method: &str, at: Span, span: Span) -> R<Expr> {
        match method {
            "isArray" => {
                let x = self.counted(c, (1, 1), "Array.isArray takes one value, Array.isArray(x)", span)?;
                Ok(leaf("is_list", &[], x, span))
            }
            "of" => {
                let items = self.positional(&c.arguments)?;
                Ok(Expr { kind: ExprKind::List(items.into_iter().map(|a| a.value).collect()), span })
            }
            "from" => {
                let shape = "Array.from takes a list and, if there is one, a function: Array.from(xs, (x) => …), Array.from({ length: n }, (_, i) => …)";
                let (source, f) = match c.arguments.as_slice() {
                    [s] => (s, None),
                    [s, f] => (s, Some(f)),
                    _ => return fail(span, shape),
                };
                let Some(source) = source.as_expression() else { return fail(span, shape) };
                // `{ length: n }`: n items, each undefined, so the function reads the index.
                if let js::Expression::ObjectExpression(o) = self.unwrap(source)
                    && let Ok(fields) = self.fields(o)
                    && let [(key, n, _)] = fields.as_slice()
                    && key == "length"
                {
                    let Some(f) = f else {
                        return fail(span, "Array.from({ length: n }) has n items that are undefined, which a flow has none of: Array.from({ length: n }, (_, i) => …)");
                    };
                    let n = self.expr(n)?;
                    let range = leaf("range", &[], vec![n], span);
                    let f = self.function_with(f, "Array.from", Hands::Counted)?;
                    if answers_its_parameter(&f.value) {
                        return Ok(range);
                    }
                    return Ok(leaf_with("map", &[], vec![arg(range), f], span));
                }
                let xs = self.spread_list(source)?;
                match f {
                    None => Ok(xs),
                    Some(f) => self.mapped(xs.clone(), &xs, f, "Array.from", span),
                }
            }
            other => fail(at, format!("Array has isArray, of and from a flow can call, not \"{other}\"")),
        }
    }

    /// `Object.<method>(…)`: the record leaves (records.md, "Reader changes"). A flow's record
    /// never changes in place, so `assign` makes a new one and `freeze` is the record itself.
    fn object_call(&mut self, c: &js::CallExpression, method: &str, at: Span, span: Span) -> R<Expr> {
        match method {
            "keys" | "getOwnPropertyNames" | "values" | "entries" | "fromEntries" | "freeze" | "seal" | "preventExtensions" => {
                let shape = if method == "fromEntries" { "Object.fromEntries takes one list of [key, value] pairs: Object.fromEntries(pairs)".to_string() } else { format!("Object.{method} takes one record: Object.{method}(r)") };
                let x = self.counted(c, (1, 1), &shape, span)?;
                Ok(match method {
                    "keys" | "getOwnPropertyNames" => leaf("keys", &[], x, span),
                    "values" => leaf("values", &[], x, span),
                    "entries" => leaf("entries", &[], x, span),
                    "fromEntries" => leaf("from_entries", &[], x, span),
                    // Frozen already.
                    _ => x.into_iter().next().expect("one"),
                })
            }
            "groupBy" => {
                let shape = "Object.groupBy takes a list and a function of an item that answers its group's key: Object.groupBy(xs, (x) => x.kind)";
                let [xs, f] = c.arguments.as_slice() else { return fail(span, shape) };
                let Some(xs) = xs.as_expression() else { return fail(span, shape) };
                let xs = self.expr(xs)?;
                let f = self.function_arg(f, "groupBy", 1)?;
                Ok(leaf_with("group_by", &[], vec![arg(xs), f], span))
            }
            // Into a record written in place, the record they make; into anything else, a change
            // in place, refused (as a statement on a local, `assign_into`).
            "assign" => {
                let shape = "Object.assign changes its first record in place, which a flow's record doesn't: { ...a, ...b } is the record they make together";
                let Some(target) = c.arguments.first().and_then(|a| a.as_expression()) else { return fail(span, shape) };
                let js::Expression::ObjectExpression(o) = self.unwrap(target) else { return fail(span, shape) };
                let mut parts = Vec::new();
                if !o.properties.is_empty() {
                    parts.push(self.expr(target)?);
                }
                parts.extend(self.positional(&c.arguments[1..])?.into_iter().map(|a| a.value));
                Ok(match parts.len() {
                    0 => Expr { kind: ExprKind::Record { spread: None, fields: vec![] }, span },
                    1 => parts.remove(0),
                    _ => leaf("merge", &[], parts, span),
                })
            }
            "hasOwn" => Ok(leaf("has", &[], self.counted(c, (2, 2), "Object.hasOwn takes a record and a key: Object.hasOwn(r, k)", span)?, span)),
            "is" => Ok(leaf("same_value", &[], self.counted(c, (2, 2), "Object.is takes two values: Object.is(a, b)", span)?, span)),
            "create" => match c.arguments.as_slice() {
                [a] if matches!(a.as_expression().map(|e| self.unwrap(e)), Some(js::Expression::NullLiteral(_))) => Ok(Expr { kind: ExprKind::Record { spread: None, fields: vec![] }, span }),
                _ => fail(span, "a record has no prototype: Object.create(null) is {}, and nothing else is made this way"),
            },
            "isFrozen" | "isSealed" | "isExtensible" => fail(at, format!("a flow's values never change in place, so each is frozen already: Object.{method} has nothing to tell")),
            "defineProperty" | "defineProperties" | "getOwnPropertyDescriptor" | "getOwnPropertyDescriptors" | "getOwnPropertySymbols" | "getPrototypeOf" | "setPrototypeOf" => {
                fail(at, "a record holds values by key, with no descriptors and no prototype: { ...r, k: v } is r with k")
            }
            other => fail(at, format!("Object has keys, values, entries, fromEntries, groupBy, assign, hasOwn, is, create(null) and freeze a flow can call, not \"{other}\": do the rest in a js() function")),
        }
    }

    /// `Object.assign(t, …)` alone, on a local of the handler's own: `t` is now `merge(t, …)`.
    fn assigned_local(&self, c: &js::CallExpression) -> Option<String> {
        let js::Expression::StaticMemberExpression(m) = self.unwrap(&c.callee) else { return None };
        if m.property.name != "assign" || !matches!(self.unwrap(&m.object), js::Expression::Identifier(i) if i.name == "Object") || !self.is_global(&m.object) {
            return None;
        }
        let js::Expression::Identifier(t) = self.unwrap(c.arguments.first()?.as_expression()?) else { return None };
        matches!(self.lookup(t.name.as_str()), Some(Local::Bound(_) | Local::Var(Some(_)))).then(|| t.name.to_string())
    }

    fn assign_into(&mut self, c: &js::CallExpression, ts: &str, stmts: &mut Vec<Stmt>) -> R<()> {
        let at = self.span(c.span);
        self.check_unshared(ts, at)?;
        let mut parts = vec![self.identifier(ts, at)?];
        parts.extend(self.positional(&c.arguments[1..])?.into_iter().map(|a| a.value));
        if parts.len() == 1 {
            return Ok(());
        }
        self.new_version(ts, at, leaf("merge", &[], parts, at), stmts, true)
    }

    /// `JSON.parse(t, reviver)` and `JSON.stringify(x, replacer, space)`: the JSON leaves, a
    /// function by its `fn`, a replacer's keys and the indent written in place as their params.
    fn json_call(&mut self, c: &js::CallExpression, method: &str, at: Span, span: Span) -> R<Expr> {
        match method {
            "parse" => {
                let shape = "JSON.parse takes the text and, if there is one, a function of each key and value: JSON.parse(t, (k, v) => …)";
                if c.arguments.is_empty() || c.arguments.len() > 2 {
                    return fail(span, shape);
                }
                let mut args = self.positional(&c.arguments[..1])?;
                if let Some(f) = c.arguments.get(1) {
                    args.push(self.function_arg(f, "JSON.parse", 2)?);
                }
                Ok(leaf_with("json_parse", &[], args, span))
            }
            "stringify" => {
                if c.arguments.is_empty() || c.arguments.len() > 3 {
                    return fail(span, "JSON.stringify takes the value and, if there are, a replacer and an indent: JSON.stringify(x, null, 2)");
                }
                let mut args = self.positional(&c.arguments[..1])?;
                let mut keys = String::new();
                if let Some(r) = c.arguments.get(1) {
                    let shape = "JSON.stringify's replacer is written in place: null, a list of keys, [\"id\", \"name\"], or a function of each key and value, (k, v) => …";
                    match r.as_expression().map(|e| self.unwrap(e)) {
                        Some(e) if self.is_nothing(e) => {}
                        Some(js::Expression::ArrayExpression(a)) => {
                            let mut list = Vec::new();
                            for item in &a.elements {
                                match item.as_expression().map(|e| self.unwrap(e)) {
                                    Some(js::Expression::StringLiteral(s)) => list.push(s.value.to_string()),
                                    _ => return fail(self.span(item.span()), "a replacer's keys are texts written in place: [\"id\", \"name\"]"),
                                }
                            }
                            keys = serde_json::to_string(&list).expect("texts");
                        }
                        Some(js::Expression::ArrowFunctionExpression(_)) => args.push(self.function_arg(r, "JSON.stringify", 2)?),
                        Some(js::Expression::Identifier(i)) if self.defs.contains_key(i.name.as_str()) => args.push(self.function_arg(r, "JSON.stringify", 2)?),
                        _ => return fail(self.span(r.span()), shape),
                    }
                }
                let mut indent = String::new();
                if let Some(s) = c.arguments.get(2) {
                    match s.as_expression().map(|e| self.unwrap(e)) {
                        Some(e) if self.is_nothing(e) => {}
                        // As many spaces, 10 at most (ToIntegerOrInfinity, then min).
                        Some(js::Expression::NumericLiteral(n)) => indent = " ".repeat(n.value.clamp(0.0, 10.0) as usize),
                        Some(js::Expression::StringLiteral(t)) => indent = t.value.to_string(),
                        _ => return fail(self.span(s.span()), "JSON.stringify's indent is written in place: a number of spaces, 2, or a text, \"\\t\""),
                    }
                }
                let mut params = Vec::new();
                if !keys.is_empty() {
                    params.push(("keys", keys.as_str()));
                }
                if !indent.is_empty() {
                    params.push(("indent", indent.as_str()));
                }
                Ok(leaf_with("json_stringify", &params, args, span))
            }
            other => fail(at, format!("JSON has parse and stringify, not \"{other}\"")),
        }
    }

    /// `null` or `undefined` written in place: an argument left as JavaScript's default.
    fn is_nothing(&self, e: &js::Expression) -> bool {
        match self.unwrap(e) {
            js::Expression::NullLiteral(_) => true,
            js::Expression::Identifier(i) => i.name == "undefined" && self.lookup("undefined").is_none(),
            _ => false,
        }
    }

    /// `Date.UTC(…)` and `Date.parse(t)`: the date leaves. `Date.now()` is the clock's.
    fn date_call(&mut self, c: &js::CallExpression, method: &str, at: Span, span: Span) -> R<Expr> {
        match method {
            "UTC" => Ok(leaf("date_utc", &[], self.counted(c, (1, 7), "Date.UTC takes a year and, if there are, a month (from 0), date, hours, minutes, seconds and milliseconds: Date.UTC(2000, 1, 29)", span)?, span)),
            "parse" => Ok(leaf("date_parse", &[], self.counted(c, (1, 1), "Date.parse takes one text: Date.parse(t)", span)?, span)),
            "now" => fail(span, "Date.now() is the time now, which a flow reads from its clock: import { now } from \"holon:clock\", in seconds, so now * 1000"),
            other => fail(at, format!("Date has UTC and parse a flow can call, not \"{other}\"")),
        }
    }

    /// `new Date(…)`, when `e` is one and `Date` is JavaScript's.
    fn new_date<'a>(&self, e: &'a js::Expression<'a>) -> Option<&'a js::NewExpression<'a>> {
        match self.unwrap(e) {
            js::Expression::NewExpression(n) if matches!(self.unwrap(&n.callee), js::Expression::Identifier(i) if i.name == "Date") && self.is_global(&n.callee) => Some(&**n),
            _ => None,
        }
    }

    /// `new Date(x)`'s argument, as the date leaves take it: a time value or a text (a Date the
    /// handler bound, its time value). Local time and the time now are refused, naming what to
    /// write.
    fn date_arg(&mut self, n: &js::NewExpression) -> R<Expr> {
        let span = self.span(n.span);
        match n.arguments.as_slice() {
            [] => fail(span, "new Date() is the time now, which a flow reads from its clock: import { now } from \"holon:clock\", in seconds, and new Date(now * 1000) is its date"),
            [js::Argument::SpreadElement(s)] => fail(self.span(s.span), "a Date is made of one value: new Date(x), a time value or a text"),
            [a] => {
                let e = a.as_expression().expect("an argument that isn't a spread");
                match self.date_local(e) {
                    Some(name) => Ok(Expr { kind: ExprKind::Name(name), span: self.span(e.span()) }),
                    None => self.expr(e),
                }
            }
            _ => fail(span, "new Date(y, m, …) is local time, which a flow has none of: new Date(Date.UTC(y, m, …)) is the date in UTC"),
        }
    }

    /// `new Date(x)` held by a name: its time value, `date_part {part: time}`; another Date's is
    /// its own.
    fn date_value(&mut self, n: &js::NewExpression) -> R<Expr> {
        let span = self.span(n.span);
        let x = self.date_arg(n)?;
        if matches!(&x.kind, ExprKind::Name(name) if self.frame.dates.contains(name)) {
            return Ok(x);
        }
        Ok(leaf("date_part", &[("part", "time")], vec![x], span))
    }

    /// The name a Date the handler bound has, when `e` is one.
    fn date_local(&self, e: &js::Expression) -> Option<String> {
        let js::Expression::Identifier(i) = self.unwrap(e) else { return None };
        match self.lookup(i.name.as_str()) {
            Some(Local::Bound(n) | Local::Var(Some(n))) if self.frame.dates.contains(&n) => Some(n),
            _ => None,
        }
    }

    /// `Object.freeze(x)`, `seal(x)` or `preventExtensions(x)`, when `e` is one: its argument.
    fn frozen_call<'a>(&self, e: &'a js::Expression<'a>) -> Option<&'a js::Argument<'a>> {
        let js::Expression::CallExpression(c) = self.unwrap(e) else { return None };
        let js::Expression::StaticMemberExpression(m) = self.unwrap(&c.callee) else { return None };
        let freezes = matches!(m.property.name.as_str(), "freeze" | "seal" | "preventExtensions");
        let object = matches!(self.unwrap(&m.object), js::Expression::Identifier(i) if i.name == "Object") && self.is_global(&m.object);
        match c.arguments.as_slice() {
            [a] if freezes && object => Some(a),
            _ => None,
        }
    }

    fn mark_frozen(&mut self, ts: &str) {
        if let Some(Local::Bound(n) | Local::Var(Some(n))) = self.lookup(ts) {
            self.frame.frozen.insert(n);
        }
    }

    fn mark_date(&mut self, ts: &str) {
        if let Some(Local::Bound(n) | Local::Var(Some(n))) = self.lookup(ts) {
            self.frame.dates.insert(n);
        }
    }

    /// A Date's method, on `new Date(x)` (`fresh`, `x` its argument) or on a Date the handler
    /// bound (`x` its time value): getTime and each getUTC… `date_part`, toISOString and
    /// toUTCString `date_text`, a setUTC… on `new Date(x)` `date_set`. Local time is refused,
    /// naming UTC's.
    #[allow(clippy::too_many_arguments)]
    fn date_method(&mut self, c: &js::CallExpression, method: &str, at: Span, x: Expr, fresh: bool, subject: &str, span: Span) -> R<Expr> {
        let bare = |what: &str| if c.arguments.is_empty() { Ok(()) } else { fail(span, format!("{method} takes nothing: {subject}.{method}(){what}")) };
        if let Some(&(_, part)) = DATE_GETTERS.iter().find(|(m, _)| *m == method).or(if method == "valueOf" { Some(&("getTime", "time")) } else { None }) {
            bare("")?;
            return Ok(if part == "time" && !fresh { x } else { leaf("date_part", &[("part", part)], vec![x], span) });
        }
        if let Some(format) = date_format(method) {
            bare("")?;
            return Ok(leaf("date_text", &[("format", format)], vec![x], span));
        }
        if let Some(&(_, part, takes)) = DATE_SETTERS.iter().find(|(m, ..)| *m == method) {
            if c.arguments.is_empty() || c.arguments.len() > takes {
                return fail(span, setter_shape(method, takes));
            }
            // On a Date bound to a name, as a value: the time value it gives, and the Date,
            // changed in place, read no more (`const t = d.setUTCHours(h)` and a statement of its
            // own give it the new value).
            let changed = match (&x.kind, fresh) {
                (ExprKind::Name(n), false) => Some(n.clone()),
                _ => None,
            };
            let mut args = vec![arg(x)];
            args.extend(self.positional(&c.arguments)?);
            if let Some(n) = changed {
                self.frame.changed.insert(n, method.to_string());
            }
            return Ok(leaf_with("date_set", &[("part", part)], args, span));
        }
        match method {
            "setTime" => fail(span, "setTime changes the date in place: new Date(t) is the date at t"),
            "getTimezoneOffset" => fail(at, "a flow has no local time, only UTC, whose offset is 0"),
            "getYear" => fail(at, format!("a flow has no local time, only UTC: {subject}.getUTCFullYear()")),
            "toString" | "toDateString" | "toTimeString" | "toLocaleString" | "toLocaleDateString" | "toLocaleTimeString" => {
                fail(at, format!("a flow has no local time, only UTC: {subject}.toISOString(), or {subject}.toUTCString()"))
            }
            m if let Some(utc) = utc_of(m) => fail(at, format!("a flow has no local time, only UTC: {subject}.{utc}(…)")),
            _ => fail(at, format!("a Date has getTime, the getUTC… and setUTC… methods, toISOString and toUTCString, not .{method}(…)")),
        }
    }

    /// `d.setUTCHours(h)` alone, on a Date the handler bound: `d` is now
    /// `date_set {part: hours}(d, h)`; `d.setTime(t)`, the date at `t`.
    fn date_mutation(&self, c: &js::CallExpression) -> Option<(String, String, String)> {
        let js::Expression::StaticMemberExpression(m) = self.unwrap(&c.callee) else { return None };
        let method = m.property.name.as_str();
        if method != "setTime" && !DATE_SETTERS.iter().any(|(s, ..)| *s == method) {
            return None;
        }
        let name = self.date_local(&m.object)?;
        let js::Expression::Identifier(i) = self.unwrap(&m.object) else { return None };
        Some((i.name.to_string(), name, method.to_string()))
    }

    fn set_date(&mut self, c: &js::CallExpression, ts: &str, name: String, method: &str, stmts: &mut Vec<Stmt>) -> R<()> {
        let at = self.span(c.span);
        let d = Expr { kind: ExprKind::Name(name), span: at };
        let value = match DATE_SETTERS.iter().find(|(m, ..)| *m == method) {
            Some(&(_, part, takes)) => {
                if c.arguments.is_empty() || c.arguments.len() > takes {
                    return fail(at, setter_shape(method, takes));
                }
                let mut args = vec![arg(d)];
                args.extend(self.positional(&c.arguments)?);
                leaf_with("date_set", &[("part", part)], args, at)
            }
            None => leaf("date_part", &[("part", "time")], self.counted(c, (1, 1), &format!("setTime takes one time value: {ts}.setTime(t)"), at)?, at),
        };
        self.new_version(ts, at, value, stmts, true)?;
        self.mark_date(ts);
        Ok(())
    }

    /// `new X(…)` where a flow has no place for it: a Date is read by its methods, a Map is a
    /// record and a Set a list of items once each.
    fn new_expr(&mut self, n: &js::NewExpression, span: Span) -> R<Expr> {
        let name = match self.unwrap(&n.callee) {
            js::Expression::Identifier(i) if self.is_global(&n.callee) => i.name.as_str(),
            _ => "",
        };
        match name {
            "Date" => {
                self.date_arg(n)?;
                let t = self.text(n.span);
                fail(span, format!("{t} is a Date, which a flow holds as its time value and reads by its methods: {t}.getTime() is the number, {t}.toISOString() the text; or name it, const d = {t}"))
            }
            "Map" | "WeakMap" => fail(span, "a flow's map is a record, by text key: {} to start, r[k] to read, { ...r, [k]: v } to add"),
            "Set" | "WeakSet" => fail(span, "a flow's set is a list, each item once: [...new Set(xs)]"),
            _ => fail(span, "new isn't something Holon computes: do it in a js() function"),
        }
    }

    /// `Math` or `Number`, when `e` names one and nothing of the file's has the name.
    fn namespace(&self, e: &js::Expression) -> Option<&'static str> {
        let js::Expression::Identifier(i) = self.unwrap(e) else { return None };
        let name = i.name.as_str();
        let own = self.lookup(name).is_some() || self.defs.contains_key(name) || self.consts.contains_key(name) || self.imports.contains_key(name);
        match name {
            "Math" if !own => Some("Math"),
            "Number" if !own => Some("Number"),
            _ => None,
        }
    }

    /// A call's arguments, `n` of them (`min` to `max`), each a value: none spread.
    fn counted(&mut self, c: &js::CallExpression, (min, max): (usize, usize), shape: &str, span: Span) -> R<Vec<Expr>> {
        if c.arguments.len() < min || c.arguments.len() > max {
            return fail(span, shape.to_string());
        }
        Ok(self.positional(&c.arguments)?.into_iter().map(|a| a.value).collect())
    }

    /// `Math.<method>(…)`: each its leaf (numbers.md, "Reader changes").
    fn math_call(&mut self, c: &js::CallExpression, method: &str, at: Span, span: Span) -> R<Expr> {
        match method {
            "max" | "min" | "hypot" => {
                // A list spread is the list's: `aggregate`.
                if let [js::Argument::SpreadElement(s)] = c.arguments.as_slice() {
                    let xs = self.expr(&s.argument)?;
                    return Ok(leaf("aggregate", &[("fn", method)], vec![xs], span));
                }
                let shape = format!("Math.{method} takes two numbers or more, Math.{method}(a, b), or one list spread, Math.{method}(...xs)");
                let args = self.counted(c, (2, usize::MAX), &shape, span)?;
                if method == "hypot" {
                    let list = Expr { kind: ExprKind::List(args), span };
                    return Ok(leaf("aggregate", &[("fn", "hypot")], vec![list], span));
                }
                Ok(leaf(method, &[], args, span))
            }
            "sumPrecise" => {
                let xs = self.counted(c, (1, 1), "Math.sumPrecise takes a list of numbers, Math.sumPrecise(xs)", span)?;
                Ok(leaf("aggregate", &[("fn", "sum_precise")], xs, span))
            }
            "atan2" | "pow" | "imul" => {
                let (name, params, shape): (&str, &[(&str, &str)], &str) = match method {
                    "atan2" => ("atan2", &[], "Math.atan2 takes two numbers, Math.atan2(y, x)"),
                    "pow" => ("power", &[], "Math.pow takes two numbers, Math.pow(a, b), or write a ** b"),
                    _ => ("bitwise", &[("op", "imul")], "Math.imul takes two numbers, Math.imul(a, b)"),
                };
                let args = self.counted(c, (2, 2), shape, span)?;
                Ok(leaf(name, params, args, span))
            }
            "random" => fail(span, "a run has one random number, recorded: import { random } from \"holon:random\""),
            m if is_math_fn(m) => {
                let x = self.counted(c, (1, 1), &format!("Math.{m} takes one number, Math.{m}(x)"), span)?;
                Ok(leaf("math", &[("fn", m)], x, span))
            }
            other => fail(at, format!("Math has no \"{other}\" a flow can call: do it in a js() function")),
        }
    }

    /// `Number.<method>(…)`: each its leaf; `Number.isNaN(x)` is `false`, as a flow has no NaN.
    /// `String.fromCharCode(…)` and `String.fromCodePoint(…)`: `from_codes` of the numbers, and
    /// the empty text for none.
    fn string_call(&mut self, c: &js::CallExpression, method: &str, at: Span, span: Span) -> R<Expr> {
        let mode = match method {
            "fromCharCode" => "unit",
            "fromCodePoint" => "point",
            "raw" => return fail(at, "String.raw is a tag, written before a template: String.raw`a\\n${x}`"),
            _ => return fail(at, format!("String.{method} isn't one a flow has: String.fromCharCode(…), String.fromCodePoint(…) and String.raw`…` are")),
        };
        let codes: Vec<Expr> = self.positional(&c.arguments)?.into_iter().map(|a| a.value).collect();
        if codes.is_empty() {
            return Ok(text_expr("", span));
        }
        Ok(leaf("from_codes", &[("mode", mode)], codes, span))
    }

    /// `` String.raw`…` ``: the template with its text as written, escapes kept (`raw`, not
    /// `cooked`). No other tag is read.
    fn tagged(&mut self, t: &js::TaggedTemplateExpression, span: Span) -> R<Expr> {
        let raw = matches!(self.unwrap(&t.tag), js::Expression::StaticMemberExpression(m) if m.property.name == "raw" && matches!(self.unwrap(&m.object), js::Expression::Identifier(i) if i.name == "String" && self.lookup("String").is_none() && !self.imports.contains_key("String")));
        if !raw || t.type_arguments.is_some() {
            return fail(self.span(t.tag.span()), "a tag before a template calls a function, which a flow does only for String.raw`…`: write the call, f(`…`)");
        }
        let mut parts = Vec::new();
        for (i, q) in t.quasi.quasis.iter().enumerate() {
            if !q.value.raw.is_empty() {
                parts.push(Part::Text(q.value.raw.to_string()));
            }
            if let Some(e) = t.quasi.expressions.get(i) {
                parts.push(Part::Expr(self.expr(e)?));
            }
        }
        Ok(match parts.as_slice() {
            [] => text_expr("", span),
            [Part::Text(only)] => text_expr(only, span),
            _ => Expr { kind: ExprKind::Interpolated(parts), span },
        })
    }

    fn number_call(&mut self, c: &js::CallExpression, method: &str, at: Span, span: Span) -> R<Expr> {
        let (name, params, most): (&str, &[(&str, &str)], usize) = match method {
            "isFinite" => ("number_test", &[("test", "finite"), ("coerce", "none")], 1),
            "isInteger" => ("number_test", &[("test", "integer"), ("coerce", "none")], 1),
            "isSafeInteger" => ("number_test", &[("test", "safe_integer"), ("coerce", "none")], 1),
            "parseFloat" => ("to_number", &[("grammar", "float")], 1),
            "parseInt" => ("to_number", &[("grammar", "int")], 2),
            "isNaN" => {
                self.counted(c, (1, 1), "Number.isNaN takes one value", span)?;
                return Ok(Expr { kind: ExprKind::Bool(false), span });
            }
            other => return fail(at, format!("Number has no \"{other}\" a flow can call: Number(x), Number.isFinite, isInteger, isSafeInteger, isNaN, parseFloat and parseInt are there")),
        };
        let shape = if most == 2 { "Number.parseInt takes a text and a radix, Number.parseInt(s, 16)".to_string() } else { format!("Number.{method} takes one value") };
        let args = self.counted(c, (1, most), &shape, span)?;
        Ok(leaf(name, params, args, span))
    }

    /// `Number(x)`, `parseInt(s, r)`, `parseFloat(s)`, `isNaN(x)`, `isFinite(x)`: each its leaf.
    fn number_global(&mut self, c: &js::CallExpression, name: &str, span: Span) -> R<Expr> {
        let (leaf_name, params, most): (&str, &[(&str, &str)], usize) = match name {
            "Number" => ("to_number", &[], 1),
            "parseInt" => ("to_number", &[("grammar", "int")], 2),
            "parseFloat" => ("to_number", &[("grammar", "float")], 1),
            "isNaN" => ("number_test", &[("test", "nan"), ("coerce", "number")], 1),
            _ => ("number_test", &[("test", "finite"), ("coerce", "number")], 1),
        };
        let shape = if most == 2 { "parseInt takes a text and a radix, parseInt(s, 16)".to_string() } else { format!("{name} takes one value, {name}(x)") };
        let args = self.counted(c, (1, most), &shape, span)?;
        Ok(leaf(leaf_name, params, args, span))
    }

    /// The function a higher-order method takes, handing it `takes` values: a holon by name, or
    /// an arrow written in place, its body one expression.
    fn function_arg(&mut self, a: &js::Argument, method: &str, takes: usize) -> R<Arg> {
        self.function_with(a, method, Hands::Plain(takes))
    }

    /// The function `method` takes, as its leaf hands it values (`hands`): a holon by name, or an
    /// arrow written in place, its body one expression. A parameter the arrow doesn't use is left
    /// unwired, and one it leaves out is one it doesn't use: `() => 0`.
    fn function_with(&mut self, a: &js::Argument, method: &str, hands: Hands) -> R<Arg> {
        let e = a.as_expression().ok_or(()).or_else(|_| fail(self.span(a.span()), "a function, not a spread"))?;
        let span = self.span(e.span());
        let fn_name = Name { text: "fn".into(), span };
        let value = match self.unwrap(e) {
            js::Expression::Identifier(i) if self.defs.get(i.name.as_str()) == Some(&Def::Holon { r#async: true }) => return fail(span, given_async(method)),
            js::Expression::Identifier(i) if self.defs.contains_key(i.name.as_str()) && matches!(hands, Hands::Plain(_)) => Expr { kind: ExprKind::Name(i.name.to_string()), span },
            js::Expression::ArrowFunctionExpression(arrow) => {
                if arrow.r#async {
                    return fail(span, given_async(method));
                }
                // Each parameter: its name in the text, and its port.
                let mut names = Vec::new();
                for p in &arrow.params.items {
                    let js::BindingPattern::BindingIdentifier(id) = &p.pattern else {
                        return fail(self.span(p.span), "a parameter is a name: (x) => { const { id } = x; … }, in a later slice");
                    };
                    names.push((id.name.to_string(), self.name(&self.port_name(id.name.as_str()), id.span)));
                }
                let most = match hands {
                    Hands::Plain(takes) => takes,
                    Hands::Indexed(_) | Hands::Counted => 2,
                };
                if names.len() > most || arrow.params.rest.is_some() {
                    return fail(span, takes_message(method));
                }
                let body = match &arrow.body {
                    js::ArrowFunctionBody::FunctionBody(b) => match b.statements.as_slice() {
                        [js::Statement::ReturnStatement(r)] if r.argument.is_some() => r.argument.as_ref().expect("checked"),
                        _ => return fail(self.span(b.span), "a function written in place is one expression, for now: (x) => x.total, or { return … } alone"),
                    },
                    body => body.as_expression().expect("an expression body"),
                };
                // A name for a parameter left out: `_`, `__`, … one the arrow doesn't have.
                let unused = |names: &[(String, Name)], params: &[Name]| {
                    (1..).map(|k| "_".repeat(k)).find(|n| !names.iter().any(|(_, p)| p.text == *n) && !params.iter().any(|p| p.text == *n)).expect("a free name")
                };
                let mut scope = HashMap::new();
                let mut params = Vec::new();
                match &hands {
                    Hands::Plain(takes) => {
                        for (ts, p) in &names {
                            scope.insert(ts.clone(), Local::Bound(p.text.clone()));
                            params.push(p.clone());
                        }
                        while params.len() < *takes {
                            let text = unused(&names, &params);
                            params.push(Name { text, span });
                        }
                    }
                    // The index is the one parameter; the item, before it, is read from it.
                    Hands::Indexed(_) | Hands::Counted => {
                        let index = match names.get(1) {
                            Some((ts, p)) => {
                                scope.insert(ts.clone(), Local::Bound(p.text.clone()));
                                p.clone()
                            }
                            None => Name { text: unused(&names, &[]), span },
                        };
                        if let Some((x, _)) = names.first() {
                            let item = match &hands {
                                Hands::Indexed(list) => leaf("get", &[], vec![list.clone(), Expr { kind: ExprKind::Name(index.text.clone()), span: index.span }], span),
                                _ => absent(span),
                            };
                            scope.insert(x.clone(), Local::Alias(item));
                        }
                        params.push(index);
                    }
                }
                // Its parameters are what it was handed: changed in place, they would change
                // the list's items too.
                let added: Vec<String> = names.iter().map(|(ts, _)| ts.clone()).filter(|ts| !self.frame.params.contains(ts)).collect();
                self.frame.params.extend(added.iter().cloned());
                self.scopes.push(scope);
                self.frame.marks.push((self.frame.guards.len(), Atom::Item { method: method.to_string(), at: span }));
                let body = self.unsure(IN_A_FUNCTION, |s| s.expr(body));
                self.frame.marks.pop();
                self.scopes.pop();
                for ts in &added {
                    self.frame.params.remove(ts);
                }
                Expr { kind: ExprKind::Lambda { params, body: Box::new(body?) }, span }
            }
            _ => return fail(span, format!("{method} takes a function: (x) => …, or a function's name")),
        };
        Ok(Arg { name: Some(fn_name), value })
    }

    /// Arguments in order, none named.
    fn positional(&mut self, args: &[js::Argument]) -> R<Vec<Arg>> {
        let mut out = Vec::new();
        for a in args {
            let Some(e) = a.as_expression() else { return fail(self.span(a.span()), "a spread argument isn't passed: name each") };
            out.push(Arg { name: None, value: self.expr(e)? });
        }
        Ok(out)
    }

    /// Arguments in order, and a last object literal, when what is called takes it so, as its
    /// named inputs and params: `notes.list({ limit: 50 })`, `api.post("/p", { body })`,
    /// `logs.slice(name, { offset: 0, length: 256 })`. It is read so when each of its keys is one
    /// the call takes by name, and with the arguments before it it gives every input that can't
    /// be left out; otherwise it is a record, passed in order.
    fn args(&mut self, args: &[js::Argument], takes: &Takes) -> R<Vec<Arg>> {
        let options = match args.split_last() {
            Some((js::Argument::ObjectExpression(o), before)) if !o.properties.is_empty() => {
                let named = self.fields(o).ok().filter(|fields| fields.iter().all(|(k, _, _)| takes.named.iter().any(|n| n == k)));
                let given = |fields: &Vec<(String, &js::Expression, Span)>| before.len() + fields.iter().filter(|(k, _, _)| takes.needed.contains(k)).count();
                named.filter(|n| given(n) >= takes.required).map(|n| (before, n))
            }
            _ => None,
        };
        let Some((before, named)) = options else { return self.positional(args) };
        let mut out = self.positional(before)?;
        for (key, value, span) in named {
            let value = self.expr(value)?;
            out.push(Arg { name: Some(Name { text: key, span }), value });
        }
        Ok(out)
    }

    // ── types ────────────────────────────────────────────────────────────────────────────────

    /// A TypeScript type as Holon's (§7): `number` is Number, `string[]` List<Text>, an object
    /// type Record, `T | undefined` T.
    fn type_expr(&self, t: &js::TSType) -> R<TypeExpr> {
        self.type_at(t, 0)
    }

    /// `depth` aliases in: one that names itself, through others or not, is refused.
    fn type_at(&self, t: &js::TSType, depth: usize) -> R<TypeExpr> {
        let span = self.span(t.span());
        let simple = |name: &str| Ok(TypeExpr { name: name.into(), args: vec![], span });
        match t {
            js::TSType::TSNumberKeyword(_) => simple("Number"),
            js::TSType::TSBooleanKeyword(_) => simple("Boolean"),
            js::TSType::TSStringKeyword(_) => simple("Text"),
            js::TSType::TSAnyKeyword(_) | js::TSType::TSUnknownKeyword(_) => simple("Any"),
            js::TSType::TSObjectKeyword(_) | js::TSType::TSTypeLiteral(_) => simple("Record"),
            js::TSType::TSParenthesizedType(p) => self.type_at(&p.type_annotation, depth),
            js::TSType::TSArrayType(a) => Ok(TypeExpr { name: "List".into(), args: vec![self.type_at(&a.element_type, depth)?], span }),
            js::TSType::TSTupleType(tuple) => {
                let mut args = Vec::new();
                for e in &tuple.element_types {
                    match e {
                        js::TSTupleElement::TSOptionalType(_) | js::TSTupleElement::TSRestType(_) => return fail(self.span(e.span()), "a tuple's items are each there: no optional or rest items"),
                        _ => args.push(self.type_at(e.to_ts_type(), depth)?),
                    }
                }
                Ok(TypeExpr { name: "Product".into(), args, span })
            }
            js::TSType::TSUnionType(u) => {
                let present: Vec<&js::TSType> = u.types.iter().filter(|t| !matches!(t, js::TSType::TSUndefinedKeyword(_))).collect();
                match present.as_slice() {
                    [one] => self.type_at(one, depth),
                    _ => fail(span, "a union of different shapes is refused for now (the note's fork 19): give the port one type, or none"),
                }
            }
            js::TSType::TSTypeReference(r) => {
                let js::TSTypeName::IdentifierReference(id) = &r.type_name else { return fail(span, "a type is named plainly") };
                let args = r.type_arguments.as_ref().map(|a| a.params.iter().collect::<Vec<_>>()).unwrap_or_default();
                match (id.name.as_str(), args.as_slice()) {
                    ("Array", [item]) => Ok(TypeExpr { name: "List".into(), args: vec![self.type_at(item, depth)?], span }),
                    ("Record", [_, _]) => simple("Record"),
                    ("Uint8Array", []) => simple("Bytes"),
                    (name, []) if self.interfaces.contains(name) => simple("Record"),
                    (name, []) if let Some(named) = self.aliases.get(name) => {
                        if depth > 16 {
                            return fail(span, format!("the type {name} names itself"));
                        }
                        Ok(TypeExpr { span, ..self.type_at(named, depth + 1)? })
                    }
                    (other, _) => fail(span, format!("{other} isn't a type Holon has: number, boolean, string, T[], [A, B], an object type, Uint8Array, unknown")),
                }
            }
            _ => fail(span, "this type isn't one Holon has: number, boolean, string, T[], [A, B], an object type, Uint8Array, unknown"),
        }
    }

    // ── names ────────────────────────────────────────────────────────────────────────────────

    fn lookup(&self, name: &str) -> Option<Local> {
        self.scopes.iter().rev().find_map(|s| s.get(name)).cloned()
    }

    fn bind_local(&mut self, name: &str, local: Local) {
        self.scopes.last_mut().expect("a scope").insert(name.to_string(), local);
    }

    /// The name the lowering knows a TypeScript binding by: its own, unless the lowering keeps
    /// that word for itself (a leaf, a keyword, a noun), when an underscore follows it.
    fn local_name(&self, name: &str) -> String {
        let taken = RESERVED.contains(&name) || interface_of(alias(name)).is_some() || templates::is_template(name);
        if taken { format!("{name}_") } else { name.to_string() }
    }

    /// The name a parameter's port takes: its own, a leaf's included, as a port may be called
    /// after a leaf (`lower.rs` `check_port_name`); a keyword other than `in` and `out` has an
    /// underscore after it.
    fn port_name(&self, name: &str) -> String {
        if RESERVED.contains(&name) && name != "in" && name != "out" { format!("{name}_") } else { name.to_string() }
    }

    /// A new name for the text's `ts`: its own the first time (see [`Self::local_name`]), then
    /// `ts_2`, `ts_3`, … for each new value (§5), never one the body or the top level has.
    fn fresh(&mut self, ts: &str) -> String {
        let base = self.local_name(ts);
        let mut name = base.clone();
        let mut n = 1;
        while self.frame.used.contains(&name) || self.top_level(&name) || (n > 1 && self.taken.contains(&name)) {
            n += 1;
            name = format!("{base}_{n}");
        }
        self.frame.used.insert(name.clone());
        self.made(&name);
        name
    }

    /// A name the text doesn't write, for a binding the reader makes itself: `cond_1`, `parts_2`.
    fn hidden_name(&mut self, base: &str) -> String {
        let mut n = 1;
        loop {
            let name = format!("{base}_{n}");
            if !self.frame.used.contains(&name) && !self.top_level(&name) && !self.taken.contains(&name) {
                self.frame.used.insert(name.clone());
                self.made(&name);
                return name;
            }
            n += 1;
        }
    }

    /// Whether the top level has `name`: a function, a const, or a collection, folder, database
    /// or channel.
    fn top_level(&self, name: &str) -> bool {
        self.defs.contains_key(name) || self.consts.contains_key(name) || self.imports.values().any(|n| matches!(n, Noun::Declared(_, d) if d == name))
    }

    /// `value` bound to a hidden name, for an `if`'s condition or a switch's subject that each
    /// branch reads: written back where it is read if it is read once ([`Self::settle`]).
    fn hide(&mut self, value: Expr, base: &str, stmts: &mut Vec<Stmt>) -> Expr {
        if matches!(value.kind, ExprKind::Name(_)) {
            return value;
        }
        let span = value.span;
        let name = self.hidden_name(base);
        self.note_call(&name, &value, span);
        stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: name.clone(), span }, value }, span, after: None });
        self.frame.hidden.push(name.clone());
        Expr { kind: ExprKind::Name(name), span }
    }

    /// `value` as a name, bound once when it isn't one, so that each part read reads the one
    /// value.
    fn once(&mut self, value: Expr, at: Span, stmts: &mut Vec<Stmt>) -> Expr {
        if matches!(value.kind, ExprKind::Name(_)) {
            return value;
        }
        let name = self.hidden_name("parts");
        self.note_call(&name, &value, at);
        stmts.push(Stmt { kind: StmtKind::Bind { name: Name { text: name.clone(), span: at }, value }, span: at, after: None });
        Expr { kind: ExprKind::Name(name), span: at }
    }

    fn vocab(&self, name: &str) -> Option<Vocab> {
        match self.imports.get(name) {
            Some(Noun::Vocab(v)) if self.lookup(name).is_none() => Some(v.clone()),
            _ => None,
        }
    }

    fn vocab_of(&self, e: &js::Expression) -> Option<Vocab> {
        match self.unwrap(e) {
            js::Expression::Identifier(i) => self.vocab(i.name.as_str()),
            _ => None,
        }
    }

    fn is_state(&self, e: &js::Expression) -> bool {
        matches!(self.unwrap(e), js::Expression::Identifier(i) if self.lookup(i.name.as_str()).is_none() && self.imports.get(i.name.as_str()) == Some(&Noun::State))
    }

    /// The declared name of the collection or folder `e` names.
    fn store_name(&self, e: &js::Expression) -> Option<String> {
        match self.unwrap(e) {
            js::Expression::Identifier(i) if self.lookup(i.name.as_str()).is_none() => match self.imports.get(i.name.as_str()) {
                Some(Noun::Declared("collection" | "folder", n)) => Some(n.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// `e` without the TypeScript around it that changes nothing that runs.
    fn unwrap<'a>(&self, e: &'a js::Expression<'a>) -> &'a js::Expression<'a> {
        match e {
            js::Expression::TSAsExpression(t) => self.unwrap(&t.expression),
            js::Expression::TSSatisfiesExpression(t) => self.unwrap(&t.expression),
            js::Expression::TSNonNullExpression(t) => self.unwrap(&t.expression),
            e => e,
        }
    }

    /// A literal a top-level const may hold.
    fn literal(&mut self, e: &js::Expression) -> Option<Expr> {
        match e {
            js::Expression::NumericLiteral(_) | js::Expression::StringLiteral(_) | js::Expression::BooleanLiteral(_) => self.expr(e).ok(),
            js::Expression::UnaryExpression(u) if u.operator == js::UnaryOperator::UnaryNegation && matches!(&u.argument, js::Expression::NumericLiteral(_)) => self.expr(e).ok(),
            js::Expression::TemplateLiteral(t) if t.expressions.is_empty() => self.expr(e).ok(),
            _ => None,
        }
    }
}

impl From<Noun> for super::ast::Noun {
    fn from(n: Noun) -> super::ast::Noun {
        match n {
            Noun::Now => super::ast::Noun::Now,
            Noun::Random => super::ast::Noun::Random,
            Noun::RandomBytes => super::ast::Noun::RandomBytes,
            _ => unreachable!("only the clock and randomness are nouns of the tree"),
        }
    }
}

/// What a call takes by name, and how many inputs can't be left out: given in order, or by name
/// (`needed`).
struct Takes {
    required: usize,
    named: Vec<String>,
    needed: Vec<String>,
}

impl Takes {
    /// A leaf's or template's inputs and params, from the catalog.
    fn of_leaf(name: &str) -> Takes {
        let leaf = alias(name);
        let (inputs, params): (Vec<String>, Vec<String>) = if let Some(u) = interface_of(leaf) {
            (u.inputs.iter().map(|p| p.name.clone()).collect(), u.params.iter().map(|p| p.name().to_string()).collect())
        } else if let Some(params) = templates::defaults(leaf) {
            let inputs = templates::interface(leaf, &params).map(|i| i.inputs.iter().map(|p| p.name.clone()).collect()).unwrap_or_default();
            (inputs, params.iter().map(|p| p.name().to_string()).collect())
        } else {
            (vec![], vec![])
        };
        let inputs: Vec<String> = inputs.into_iter().filter(|n| n != TRIGGER).collect();
        let needed: Vec<String> = inputs.iter().filter(|n| !is_optional(leaf, n)).cloned().collect();
        let required = needed.len();
        // A variadic leaf's inputs are more of the same: only its params are named.
        // A `map`'s or `fold`'s function is passed in order, not by name.
        let mut named = params.into_iter().filter(|p| p != "fn" || !PASSES_EXTRA.contains(&leaf)).collect::<Vec<_>>();
        if !VARIADIC.contains(&leaf) {
            named.extend(inputs);
        }
        Takes { required, named, needed }
    }

    /// An outbound request's, after its host: the path, then headers, body, a file or stream.
    fn request() -> Takes {
        Takes { required: 1, named: ["headers", "body", "file", "stream"].map(String::from).to_vec(), needed: vec![] }
    }

    /// A method of a declared collection, folder, database or channel.
    fn of_method(kind: &str, method: &str) -> Takes {
        let leaf = match (kind, method) {
            ("collection", "list") => "collection_list",
            ("folder", "list") => "file_list",
            ("folder", "lines") => "file_lines",
            ("folder", "slice") => "file_slice",
            ("database", "exec") => return Takes { required: 1, named: vec!["expect".into()], needed: vec![] },
            ("database", "find") => return Takes { required: 2, named: vec!["sort".into(), "limit".into()], needed: vec![] },
            ("database", "find_one") => return Takes { required: 2, named: vec!["sort".into()], needed: vec![] },
            ("database", "update") => return Takes { required: 3, named: vec!["expect".into()], needed: vec![] },
            ("database", "delete") => return Takes { required: 2, named: vec!["expect".into()], needed: vec![] },
            ("channel", "subscribe") => return Takes { required: 0, named: vec!["from".into()], needed: vec![] },
            _ => return Takes { required: usize::MAX, named: vec![], needed: vec![] },
        };
        let mut t = Takes::of_leaf(leaf);
        t.named.retain(|n| n != "collection" && n != "folder");
        t
    }
}

/// The keys a flow line took beside its settings before the deployment block said them: refused,
/// with the line to write (`old_keys_moved`).
const OLD_FLOW_KEYS: [&str; 4] = ["port", "keep", "limits", "browsers"];

/// There is no `start`: an action called is started, and one awaited is called.
const START_IS_A_CALL: &str =
    "\"holon\" has no start: an action called without await is started, const started = payment(req.json), and one awaited is called, await charge(x)";

/// A function may be `async` and await a request, but it never waits: a wait is an action's.
const FUNCTION_WAITS: &str = "a function computes and never waits: await event(…) goes in an action's own body";

/// Why a wait is refused where it is written, in an action's body: everything after a wait waits
/// for it, so a run waits at one point after another, every run at the same ones
/// (the wait-and-resume design note, §2, stage 1).
const WAIT_ALONE: &str = "an action waits on a line of its own, at the top of its body: const paid = await event(\"paid\", { expires: \"1d\" }), and what follows waits for it. A return before the first wait may answer without it, written right above it as if (test) return value. In an if, a ?:, a try, after a return between two waits, or inside another expression, a wait comes in a later slice: test before the first wait and return there, or after the last";

/// The one form an action's answer before its first wait takes ([`Early`]), so that it is shown
/// as written.
const EARLY_ROW: &str = "An action answers before its first wait with a row of if (test) return value (or return alone) right above the wait, one return to a line: if (order.skip ?? false) return \"skipped\"";
/// A return before the first wait in another shape.
const EARLY_FORM: &str = "this may answer before the action's first wait in a shape its text can't show as written: an else, an if inside another, a block holding more than the return, a switch or a try";
/// A throw before the first wait, and what to write instead.
const EARLY_THROW: &str = "a throw before the action's first wait can't be shown as written: answer the failure in the row instead, if (order.bad ?? false) return { error: \"a bad order\" }, or throw in what starts the action";
/// A statement between the row and the wait.
const EARLY_BETWEEN: &str = "this comes between the returns before the action's first wait and the wait: move it above the returns, or after the wait";
/// A return's test or value that asks something.
const EARLY_ASKS: &str = "a return before the action's first wait tests and answers with values the run already has, not a call, a request, a send, a start or a read of state, a collection or a database: make it above the returns, give it a name, and use the name";

/// A method given a function (`map`, `filter`, `sort`, a reviver…) is handed what it returns: an
/// `async` one would hand it promises, which `Promise.all` gathers, and that comes with the L4's
/// slice 7.
fn given_async(method: &str) -> String {
    format!("{method}'s function isn't async: it would give a promise for each value, and Promise.all comes later")
}

/// A route's request's parts, each an output of its node: a name for one is the node itself.
const REQUEST_PARTS: &[&str] = &["request", "params", "query", "headers", "body", "json"];

/// JavaScript's globals a flow doesn't have, named in the mistake.
const GLOBALS: &[&str] = &["fetch", "Date", "setTimeout", "setInterval", "process", "globalThis", "window", "console", "Promise", "require"];

/// `Math`'s constants, each the literal of its double (numbers.md, "Race output").
pub(crate) const MATH_CONSTANTS: &[(&str, &str)] = &[
    ("E", "2.718281828459045"),
    ("LN10", "2.302585092994046"),
    ("LN2", "0.6931471805599453"),
    ("LOG10E", "0.4342944819032518"),
    ("LOG2E", "1.4426950408889634"),
    ("PI", "3.141592653589793"),
    ("SQRT1_2", "0.7071067811865476"),
    ("SQRT2", "1.4142135623730951"),
];

/// `Number`'s constants. `NaN` and the infinities aren't values a flow has.
pub(crate) const NUMBER_CONSTANTS: &[(&str, &str)] = &[
    ("EPSILON", "2.220446049250313e-16"),
    ("MAX_SAFE_INTEGER", "9007199254740991"),
    ("MIN_SAFE_INTEGER", "-9007199254740991"),
    ("MAX_VALUE", "1.7976931348623157e308"),
    ("MIN_VALUE", "5e-324"),
];

/// JavaScript's number functions called by name, each a leaf: `parseInt(s, 16)`, `isNaN(x)`.
const NUMBER_GLOBALS: &[&str] = &["Number", "parseInt", "parseFloat", "isNaN", "isFinite"];

/// A global function of one text and the leaf that is it: the URI functions, `btoa` and `atob`.
fn text_global(name: &str) -> Option<(&'static str, &'static [(&'static str, &'static str)])> {
    Some(match name {
        "encodeURIComponent" => ("uri_encode", &[]),
        "encodeURI" => ("uri_encode", &[("set", "uri")]),
        "decodeURIComponent" => ("uri_decode", &[]),
        "decodeURI" => ("uri_decode", &[("set", "uri")]),
        "btoa" => ("base64", &[("bytes", "latin1")]),
        "atob" => ("base64", &[("bytes", "latin1"), ("mode", "decode")]),
        _ => return None,
    })
}

/// Whether `Math.<name>` is a one-number function, `math` with that `fn`.
fn is_math_fn(name: &str) -> bool {
    family_values("math", "fn").is_some_and(|values| values.contains(&name))
}

/// A number operator the language writes as a leaf, `%`, `**` and the bitwise ones: the leaf and
/// its params.
fn number_operator(op: js::BinaryOperator) -> Option<(&'static str, &'static [(&'static str, &'static str)])> {
    use js::BinaryOperator as B;
    Some(match op {
        B::Remainder => ("remainder", &[]),
        B::Exponential => ("power", &[]),
        B::BitwiseAnd => ("bitwise", &[("op", "and")]),
        B::BitwiseOR => ("bitwise", &[("op", "or")]),
        B::BitwiseXOR => ("bitwise", &[("op", "xor")]),
        B::ShiftLeft => ("bitwise", &[("op", "shl")]),
        B::ShiftRight => ("bitwise", &[("op", "shr")]),
        B::ShiftRightZeroFill => ("bitwise", &[("op", "ushr")]),
        _ => return None,
    })
}

fn is_word(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') && !s.starts_with(|c: char| c.is_ascii_digit())
}

fn declares_method(m: &str) -> bool {
    holon_core::METHODS.contains(&m)
}

/// A number as the lowering reads it: its value, spelled as JavaScript spells it
/// (`holon_core::number_text`), whatever the text wrote: `0.10`, `.1` and `1e-1` are `0.1`, `1e3`
/// and `1_000` are `1000`. The spelling is layout, which fmt rewrites, and a key `1e3` is the
/// key `"1000"` in JavaScript too.
fn number_text(n: &js::NumericLiteral) -> String {
    holon_core::number_text(n.value)
}

/// Why a name isn't a limit the deployment block takes, and what to write instead.
fn unknown_limit(name: &str) -> String {
    use crate::deployment as dep;
    if name.starts_with("keep_") {
        return format!("{name} is said by keep: keep: {{ runs: 500, days: 30 }}");
    }
    if name.starts_with("module_") {
        return format!("{name} isn't a limit a flow can set: a js() function says its fuel in its own options");
    }
    if dep::limits().any(|l| l == name) {
        return format!("{name} takes its unit in its name: {}", dep::written_name(name, Some("mib")));
    }
    let own: Vec<String> = dep::written_names().into_iter().filter(|(_, _, u)| u.is_none()).map(|(w, _, _)| w).collect();
    format!("{name} isn't a limit a flow can set; the limits: {} (a length of time also in _seconds or _minutes, a size in _kib, _mib or _gib)", own.join(", "))
}

/// What a key written twice in one object is said as ([`Reader::no_key_twice`]): the key in
/// quotes, and the lines of the first and the second (one line when they share it).
fn key_twice(key: &str, first: u32, second: u32) -> String {
    let lines = if first == second { format!("line {first}") } else { format!("lines {first} and {second}") };
    format!("key {key:?} is written twice on {lines}: keep the one you mean")
}

/// A number as written, `2.5` or `1e3`: digits, a decimal part, an exponent.
fn decimal(text: &str) -> Option<f64> {
    let ok = !text.is_empty() && text.starts_with(|c: char| c.is_ascii_digit()) && text.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'));
    ok.then(|| text.parse().ok()).flatten()
}

/// An approval's `steps` as written: its stages, and whether any is written as a list of its own.
type WrittenSteps = (Vec<Vec<approval::Slot>>, bool);

/// The steps an approval's options make: `people: N` (the short form, one person when left out),
/// or `steps`, `order: "any"` making one stage of a flat list (D32).
fn approval_of(people: Option<(u8, Span)>, steps: Option<(WrittenSteps, Span)>, order: Option<(bool, Span)>) -> R<approval::Steps> {
    let Some(((stages, nested), at)) = steps else {
        if let Some((_, at)) = order {
            return fail(at, "order says how the steps are taken: steps: [{ role: \"a\" }, { role: \"b\" }], order: \"any\"");
        }
        return Ok(approval::Steps::people(people.map_or(1, |(n, _)| n)));
    };
    if let Some((_, at)) = people {
        return fail(at, "people is the short form of one step: write people in the step, { role: \"approver\", people: 2 }");
    }
    let steps = match order {
        Some((_, at)) if nested => return fail(at, "order goes with a flat list of steps: a stage's steps are taken in any order, and the stages in turn"),
        Some((true, _)) => approval::Steps { stages: vec![stages.into_iter().flatten().collect()] },
        _ => approval::Steps { stages },
    };
    match steps.problem() {
        Some(problem) => fail(at, problem),
        None => Ok(steps),
    }
}

/// `"10s"`, `"5m"`, `"2h"`, `"1d"` in seconds.
pub(crate) fn duration(text: &str) -> Option<f64> {
    // At the last character's start: a byte before it may be inside one (`"5ü"`).
    let (n, unit) = text.split_at(text.char_indices().last()?.0);
    let per = match unit {
        "s" => 1.0,
        "m" => 60.0,
        "h" => 3600.0,
        "d" => 86400.0,
        _ => return None,
    };
    decimal(n).map(|n| n * per)
}

/// A budget in quotes: a number, or one with its scale, `"50M"` (millions), `"2K"`, `"1G"`, or
/// bytes, `"16MB"` (MiB), `"512KB"`, `"1GB"`.
fn scaled(text: &str) -> Option<f64> {
    let (n, bytes) = text.strip_suffix('B').map_or((text, false), |n| (n, true));
    let (n, per) = match n.chars().last() {
        Some('K') => (&n[..n.len() - 1], if bytes { 1024.0 } else { 1e3 }),
        Some('M') => (&n[..n.len() - 1], if bytes { 1024.0 * 1024.0 } else { 1e6 }),
        Some('G') => (&n[..n.len() - 1], if bytes { 1024.0 * 1024.0 * 1024.0 } else { 1e9 }),
        _ if bytes => return None,
        _ => (n, 1.0),
    };
    decimal(n).map(|n| n * per)
}

fn function_params<'a>(f: &'a js::Expression<'a>) -> &'a js::FormalParameters<'a> {
    match f {
        js::Expression::ArrowFunctionExpression(a) => &a.params,
        js::Expression::FunctionExpression(f) => &f.params,
        _ => unreachable!("checked to be a function"),
    }
}

fn block_word(b: Block) -> &'static str {
    match b {
        Block::Route => "route",
        Block::Action => "action",
        Block::Every => "clock",
        Block::File => "file handler",
        Block::Mail => "mail handler",
        Block::Feed => "feed handler",
        Block::Queue => "queue handler",
        Block::Open => "open block",
        Block::Message => "message block",
        Block::Close => "close block",
        Block::Function => "function",
    }
}

fn vocab_word(v: &Vocab) -> &'static str {
    match v {
        Vocab::Flow => "flow(…)",
        Vocab::Route => "route",
        Vocab::Every => "every(…)",
        Vocab::On => "on.file",
        Vocab::Action => "action(…)",
        Vocab::Js => "js(…)",
        _ => "this",
    }
}

fn statement_kind(s: &js::Statement) -> &'static str {
    match s {
        js::Statement::ForStatement(_) | js::Statement::ForOfStatement(_) | js::Statement::ForInStatement(_) | js::Statement::WhileStatement(_) | js::Statement::DoWhileStatement(_) => "a loop",
        js::Statement::ClassDeclaration(_) => "a class",
        _ => "this statement",
    }
}

fn expression_kind(e: &js::Expression) -> &'static str {
    match e {
        js::Expression::NewExpression(_) => "new",
        js::Expression::ThisExpression(_) => "this",
        js::Expression::ClassExpression(_) => "a class",
        js::Expression::YieldExpression(_) => "yield",
        js::Expression::ImportExpression(_) => "a dynamic import",
        js::Expression::RegExpLiteral(_) => "a regular expression",
        js::Expression::SequenceExpression(_) => "a comma expression",
        js::Expression::UpdateExpression(_) => "++ and --",
        _ => "this",
    }
}

/// A list's methods that change it in place: as a statement, `push` is a new list with the items
/// after it, and the rest are refused, each naming the value form.
const MUTATORS: &[&str] = &["push", "pop", "shift", "unshift", "splice", "sort", "reverse", "fill", "copyWithin"];

/// The ones that answer the list they changed: read as that list where it is used, on a list of
/// the handler's own that isn't read after (lists.md, "Reader changes").
const IN_PLACE: &[&str] = &["sort", "reverse", "fill", "copyWithin"];

/// The list `xs.method(…)` changes in place, written as a value.
fn value_form(xs: &str, method: &str) -> String {
    match method {
        "sort" => format!("{xs}.toSorted()"),
        "reverse" => format!("{xs}.toReversed()"),
        _ => format!("[...{xs}].{method}(…)"),
    }
}

/// Why `xs.method(…)` is refused, for the ones that answer something else than the list: what to
/// write instead.
fn moved(method: &str, xs: &str) -> String {
    let instead = match method {
        "push" => format!("the new list is [...{xs}, x]"),
        "pop" => format!("its last item is {xs}.at(-1), the rest {xs}.slice(0, -1)"),
        "shift" => format!("its first item is {xs}.at(0), the rest {xs}.slice(1)"),
        "unshift" => format!("the new list is [x, ...{xs}]"),
        _ => format!("the new list is {xs}.toSpliced(…), the items it takes out {xs}.slice(start, start + count)"),
    };
    format!("{method} changes the list in place, which a flow's list doesn't: {instead}")
}

/// A JavaScript method that takes a function, and the higher-order leaf it is.
fn tester(method: &str) -> Option<&'static str> {
    Some(match method {
        "filter" => "filter",
        "some" => "any",
        "every" => "all",
        "find" => "find",
        "findIndex" => "find_index",
        "findLast" => "find_last",
        "findLastIndex" => "find_last_index",
        _ => return None,
    })
}

/// What a method is called on, in its call ([`ExprKind::Receiver`]), where `base` is written.
fn receiver_of(base: &Expr) -> Expr {
    Expr { kind: ExprKind::Receiver, span: base.span }
}

/// `base.method(…)`, `base?.method(…)` where `optional` (stage 3 step 8): `call` the leaves the
/// method is, reading what it is called on as [`ExprKind::Receiver`]; `built` where `base` is
/// written in place ([`Reader::built_in_place`]).
fn called(base: Expr, method: Name, optional: bool, built: bool, call: Expr, span: Span) -> Expr {
    Expr { kind: ExprKind::Called { base: Box::new(base), method, optional, built, call: Box::new(call) }, span }
}

/// Whether `x` reads what the method it is an argument of is called on ([`ExprKind::Receiver`]),
/// outside a method of its own.
fn reads_its_receiver(x: &Expr) -> bool {
    let mut found = false;
    walk(&mut x.clone(), &mut |y| {
        found |= matches!(y.kind, ExprKind::Receiver);
        !found && !matches!(y.kind, ExprKind::Called { .. })
    });
    found
}

/// Whether `e` can be read twice as written, giving the same: a name, or a field of one.
fn rereadable(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Name(_) => true,
        ExprKind::Field { base, .. } | ExprKind::Paren(base) => rereadable(base),
        _ => false,
    }
}

fn call(leaf: &str, args: Vec<Arg>, span: Span) -> Expr {
    Expr { kind: ExprKind::Call { callee: Name { text: leaf.into(), span }, args }, span }
}

fn arg(value: Expr) -> Arg {
    Arg { name: None, value }
}

fn named(name: &str, value: Expr) -> Arg {
    Arg { name: Some(Name { text: name.into(), span: value.span }), value }
}

fn text_expr(text: &str, span: Span) -> Expr {
    Expr { kind: ExprKind::Text(text.into()), span }
}

/// A value that is never there: `if false then false`.
fn absent(span: Span) -> Expr {
    let no = Expr { kind: ExprKind::Bool(false), span };
    Expr { kind: ExprKind::If { cond: Box::new(no.clone()), then: Box::new(no), els: None }, span }
}

/// A leaf placed for one of JavaScript's forms, with its params (`ExprKind::Leaf`).
fn leaf(leaf: &str, params: &[(&str, &str)], args: Vec<Expr>, span: Span) -> Expr {
    leaf_with(leaf, params, args.into_iter().map(arg).collect(), span)
}

/// The same, with arguments that may be named: a higher-order leaf's `fn`.
/// Whether `e` holds a step that can fail (a parse; a read of a part, `a.b` or `a[k]`, stage 3
/// step 4; a comparison, step 5; a calculation, step 6): handed nothing, it fails, so where it
/// isn't reached it must not be made. A read off what is always there ([`There`]: `req.json`,
/// `req.query.x`) can't, nor a `===` one side of which is written as a value
/// ([`compares_to_nothing`]).
fn can_fail(e: &Expr, there: &There) -> bool {
    let fails = |leaf: &str| holon_core::given_nothing(leaf).is_some() || holon_core::is_arithmetic(leaf);
    let mut found = false;
    walk(&mut e.clone(), &mut |x| {
        found |= match &x.kind {
            ExprKind::Leaf { leaf, .. } => fails(super::lower::alias(&leaf.text)),
            ExprKind::Call { callee, .. } => fails(super::lower::alias(&callee.text)),
            ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Called { .. } => there.may_fail(x),
            ExprKind::Binary { op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div, .. } => true,
            ExprKind::Binary { .. } => compares_to_nothing(x),
            _ => false,
        };
        true
    });
    found
}

/// Whether `e` is a comparison that can fail where it is reached (stage 3, step 5: core's
/// `COMPARISONS`): `<`, `<=`, `>`, `>=` always (a side missing, null or of a kind that doesn't
/// compare), `===` and `!==` only where neither side is written as a value (`a === b`: both
/// missing; `x === "admin"` never fails). The lowering places it by the step a side comes from,
/// a `const` (lower.rs `strict_equals`), as a name bound to a literal is too: for that one this
/// says "may fail" where nothing is placed to, which only keeps a binding, or a `try`, whose
/// catch then never runs.
fn compares_to_nothing(e: &Expr) -> bool {
    fn written(e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Number { .. } | ExprKind::Duration { .. } | ExprKind::Text(_) | ExprKind::Bool(_) => true,
            ExprKind::Paren(x) => written(x),
            _ => false,
        }
    }
    match &e.kind {
        ExprKind::Binary { op: BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, .. } => true,
        ExprKind::Binary { op: BinOp::Eq | BinOp::Ne, lhs, rhs } => !written(lhs) && !written(rhs),
        _ => false,
    }
}

fn leaf_with(leaf: &str, params: &[(&str, &str)], args: Vec<Arg>, span: Span) -> Expr {
    let params = params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Expr { kind: ExprKind::Leaf { leaf: Name { text: leaf.into(), span }, params, args, number: false }, span }
}

/// How a higher-order method hands its function values.
enum Hands {
    /// As many as its leaf does: the item (and the result so far, or the other item compared).
    Plain(usize),
    /// `map((x, i) => …)` on this list: the index, the function's one parameter, and the item
    /// read as `get(list, i)`.
    Indexed(Expr),
    /// `Array.from({ length: n }, (_, i) => …)`: the index; the item is JavaScript's undefined,
    /// absent.
    Counted,
}

/// What a record literal has built so far, if anything: its base with the fields after it.
fn settled(base: Option<Expr>, fields: Vec<(Key, Expr)>, span: Span) -> Option<Expr> {
    match (base, fields.is_empty()) {
        (None, true) => None,
        (Some(b), true) => Some(b),
        (b, false) => Some(Expr { kind: ExprKind::Record { spread: b.map(Box::new), fields }, span }),
    }
}

/// A Date's getters, each with the `date_part` part it reads (the printer writes them back).
pub(crate) const DATE_GETTERS: &[(&str, &str)] = &[
    ("getTime", "time"),
    ("getUTCFullYear", "year"),
    ("getUTCMonth", "month"),
    ("getUTCDate", "date"),
    ("getUTCDay", "day"),
    ("getUTCHours", "hours"),
    ("getUTCMinutes", "minutes"),
    ("getUTCSeconds", "seconds"),
    ("getUTCMilliseconds", "milliseconds"),
];

/// A Date's setUTC…, each with the `date_set` part it starts at and how many numbers it takes.
pub(crate) const DATE_SETTERS: &[(&str, &str, usize)] = &[
    ("setUTCFullYear", "year", 3),
    ("setUTCMonth", "month", 2),
    ("setUTCDate", "date", 1),
    ("setUTCHours", "hours", 4),
    ("setUTCMinutes", "minutes", 3),
    ("setUTCSeconds", "seconds", 2),
    ("setUTCMilliseconds", "milliseconds", 1),
];

/// A Date's text, as `date_text`'s format.
fn date_format(method: &str) -> Option<&'static str> {
    match method {
        "toISOString" | "toJSON" => Some("iso"),
        "toUTCString" | "toGMTString" => Some("utc"),
        _ => None,
    }
}

/// The UTC method a local-time one is written as: `getHours` is `getUTCHours`.
fn utc_of(method: &str) -> Option<String> {
    let (verb, rest) = (method.get(..3)?, method.get(3..)?);
    let utc = format!("{verb}UTC{rest}");
    (matches!(verb, "get" | "set") && (DATE_GETTERS.iter().any(|(m, _)| *m == utc) || DATE_SETTERS.iter().any(|(m, ..)| *m == utc))).then_some(utc)
}

/// Whether only a Date has `method`: refused on anything else, naming `new Date(x)`.
fn is_date_method(method: &str) -> bool {
    DATE_GETTERS.iter().any(|(m, _)| *m == method) || DATE_SETTERS.iter().any(|(m, ..)| *m == method) || matches!(method, "toISOString" | "toUTCString" | "toGMTString")
}

fn setter_shape(method: &str, takes: usize) -> String {
    if takes == 1 { format!("{method} takes one number: d.{method}(n)") } else { format!("{method} takes 1 to {takes} numbers, from its own part on") }
}

/// What a function that takes another number of values than its method hands is told.
fn takes_message(method: &str) -> String {
    match method {
        "map" | "Array.from" => format!("{method}'s function takes the item and its index: (x) => …, (x, i) => …; the list isn't passed, as it has a name"),
        "reduce" | "reduceRight" => format!("{method}'s function takes the result so far and the item: (acc, x) => …; an index isn't passed"),
        "toSorted" | "sort" => format!("{method}'s function takes the two items it compares: (a, b) => …"),
        "JSON.parse" | "JSON.stringify" => format!("{method}'s function takes the key and the value: (k, v) => …"),
        _ => format!("{method}'s function takes the item: (x) => …; an index isn't passed"),
    }
}

/// Whether `f` is a function written in place that answers its one parameter: `(x) => x`.
fn answers_its_parameter(f: &Expr) -> bool {
    matches!(&f.kind, ExprKind::Lambda { params, body } if matches!(params.as_slice(), [p] if matches!(&body.kind, ExprKind::Name(n) if *n == p.text)))
}

/// `-1`, as `-x` and `~x` use it.
fn minus_one(span: Span) -> Expr {
    Expr { kind: ExprKind::Number { value: -1.0, text: "-1".into() }, span }
}

/// An index's arguments, 0 where it is left out (`s.charAt()`).
fn or_zero(args: Vec<Arg>, span: Span) -> Vec<Arg> {
    if args.is_empty() { vec![arg(Expr { kind: ExprKind::Number { value: 0.0, text: "0".into() }, span })] } else { args }
}

/// What a text's `concat` joins for `x`: a text written in place as itself, anything else as
/// `String(x)` writes it (`as_text`).
fn joined(x: Expr) -> Expr {
    match x.kind {
        ExprKind::Text(_) | ExprKind::Interpolated(_) => x,
        _ => {
            let span = x.span;
            leaf("as_text", &[], vec![x], span)
        }
    }
}

/// `old` and one more for `++`, one less for `--`.
fn stepped(op: js::UpdateOperator, old: Expr, at: Span) -> Expr {
    let one = Expr { kind: ExprKind::Number { value: 1.0, text: "1".into() }, span: at };
    binary_at(if op == js::UpdateOperator::Increment { BinOp::Add } else { BinOp::Sub }, old, one, at)
}

/// Where a `++` or `--` written as a value isn't taken, `OP` standing for which it is.
const MAY_NOT_RUN: &str = "OP in a part that may not run (after ?, &&, || or ??) isn't taken: give it a statement of its own before, nOP, and read n";
const IN_A_FUNCTION: &str = "OP in a function written in place isn't taken: it would change what is outside it once for each item";

fn binary(op: BinOp, lhs: Expr, rhs: Expr) -> Expr {
    let span = lhs.span.to(rhs.span);
    binary_at(op, lhs, rhs, span)
}

fn binary_at(op: BinOp, lhs: Expr, rhs: Expr, span: Span) -> Expr {
    Expr { kind: ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) }, span }
}

/// `value when c`.
fn when(value: Expr, c: Expr) -> Expr {
    binary(BinOp::When, value, c)
}

/// The values a doing expression is given: what it can't run without, where one has none.
fn needs(e: &Expr) -> Vec<Expr> {
    match &e.kind {
        ExprKind::Call { args, .. } | ExprKind::Method { args, .. } => args.iter().filter(|a| !matches!(a.value.kind, ExprKind::Lambda { .. })).map(|a| a.value.clone()).collect(),
        ExprKind::Leaf { args, .. } => args.iter().filter(|a| !matches!(a.value.kind, ExprKind::Lambda { .. })).map(|a| a.value.clone()).collect(),
        ExprKind::Index { key, .. } => vec![(**key).clone()],
        // An approval's wait is asked with what it shows people.
        ExprKind::Await { shows, .. } => shows.iter().map(|s| (**s).clone()).collect(),
        ExprKind::Paren(x) => needs(x),
        _ => vec![],
    }
}

/// `c ? a : b`.
fn if_else(c: Expr, a: Expr, b: Expr, at: Span) -> Expr {
    Expr { kind: ExprKind::If { cond: Box::new(c), then: Box::new(a), els: Some(Box::new(b)) }, span: at }
}

/// `has_value(x)`: whether `x` arrived, a NaN or `false` too (§8).
fn has_value(x: Expr) -> Expr {
    let at = x.span;
    leaf("has_value", &[], vec![x], at)
}

/// Whether a value always arrives, or never fails where it doesn't: a literal, or `undefined`.
fn never_fails(v: &Expr) -> bool {
    match &v.kind {
        ExprKind::Number { .. } | ExprKind::Text(_) | ExprKind::Bool(_) => true,
        ExprKind::If { cond, els: None, .. } => matches!(cond.kind, ExprKind::Bool(false)),
        _ => false,
    }
}

/// Whether `x` is a Boolean as written: `true` or `false`, a `!`, a comparison, or `&&` and `||`
/// of those, which give the side that decides, as JavaScript's do.
fn boolean_as_written(x: &Expr) -> bool {
    match &x.kind {
        ExprKind::Bool(_) | ExprKind::Not(_) | ExprKind::Truthy(_) => true,
        ExprKind::Binary { op: BinOp::And | BinOp::Or, lhs, rhs } => boolean_as_written(lhs) && boolean_as_written(rhs),
        ExprKind::Binary { op, .. } => matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Same | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge),
        ExprKind::Paren(inner) => boolean_as_written(inner),
        _ => false,
    }
}

/// The binding `v` names, if it names one.
fn name_of(v: &Expr) -> String {
    if let ExprKind::Name(n) = &v.kind { n.clone() } else { String::new() }
}

/// `(c ?? false)`: `c` as an `if` reads it, false where it is absent.
fn truthy(c: &Expr) -> Expr {
    let no = Expr { kind: ExprKind::Bool(false), span: c.span };
    Expr { kind: ExprKind::Paren(Box::new(binary_at(BinOp::Fallback, c.clone(), no, c.span))), span: c.span }
}

/// `!(c ?? false)`: what holds where `c` doesn't, or has no value: where a `try`'s catch runs,
/// and where a value made under `c` isn't looked for.
fn otherwise(c: &Expr) -> Expr {
    Expr { kind: ExprKind::Not(Box::new(truthy(c))), span: c.span }
}

/// `!c`: what holds where an `if (c)` takes its else, or a `switch` its default. Nothing where `c`
/// is nothing: with its condition not there neither branch runs (§6.4), with its subject not there
/// a switch is not there, its default with it (§6.3). `!!x` is `x`, a condition being a Boolean.
fn no_case(c: &Expr) -> Expr {
    match &c.kind {
        ExprKind::Not(x) => (**x).clone(),
        _ => Expr { kind: ExprKind::Not(Box::new(c.clone())), span: c.span },
    }
}

/// Whether condition `c` always has a value: `x ?? false`, `true` or `false`, `has_value(x)`, and
/// `!`, `&&` and `||` of those.
fn sure(c: &Expr) -> bool {
    match &c.kind {
        ExprKind::Bool(_) => true,
        ExprKind::Not(x) | ExprKind::Paren(x) => sure(x),
        ExprKind::Binary { op: BinOp::Coalesce | BinOp::Fallback, rhs, .. } => matches!(rhs.kind, ExprKind::Bool(_)),
        // A try's test of a value it made: true or false, never nothing.
        ExprKind::Leaf { leaf, .. } => leaf.text == "has_value",
        ExprKind::Binary { op: BinOp::And | BinOp::Or, lhs, rhs } => sure(lhs) && sure(rhs),
        _ => false,
    }
}

/// The conditions, all of them: `a && b && …`.
fn conj(cs: impl IntoIterator<Item = Expr>) -> Option<Expr> {
    cs.into_iter().reduce(|a, b| binary(BinOp::And, a, b))
}

/// Whether `subject` is one of `patterns`.
fn matched(subject: &Expr, patterns: &[Expr], at: Span) -> Expr {
    patterns.iter().map(|p| binary_at(BinOp::Eq, subject.clone(), p.clone(), at)).reduce(|a, b| binary_at(BinOp::Or, a, b, at)).expect("a case has a pattern")
}

/// Whether `if (c) a else b` returns, from whether each branch does: absent where `c` is, as
/// neither branch runs then, and nothing after the `if` either if one of them may return (§6.4).
fn ret_if(c: &Expr, a: &Ret, b: &Ret) -> Ret {
    match (a, b) {
        (Ret::Never, Ret::Never) => Ret::Never,
        (Ret::Always, Ret::Always) => Ret::Always,
        (Ret::Always, Ret::Never) => Ret::When(c.clone()),
        (Ret::Never, Ret::Always) => Ret::When(no_case(c)),
        (Ret::When(x), Ret::Never) => Ret::When(binary(BinOp::And, c.clone(), x.clone())),
        (Ret::Never, Ret::When(y)) => Ret::When(binary(BinOp::And, no_case(c), y.clone())),
        (Ret::Always, Ret::When(y)) => Ret::When(either(c.clone(), y.clone())),
        (Ret::When(x), Ret::Always) => Ret::When(either(no_case(c), x.clone())),
        (Ret::When(x), Ret::When(y)) => Ret::When(choose(&Choice::If(c.clone()), vec![Some(x.clone())], Some(y.clone()), None, c.span).expect("both sides have one")),
    }
}

/// One value choosing among `arms` by `choice`, else `els`; `None` where no side has one. Where
/// one side alone has a value, it is that value `when` its side is taken (§5). Where an `if`'s
/// condition has no value neither side is taken: the value is `prior`, what held before it, or
/// none (§6.4). A switch on an absent subject is absent, `prior` aside (§6.3).
fn choose(choice: &Choice, arms: Vec<Option<Expr>>, els: Option<Expr>, prior: Option<Expr>, at: Span) -> Option<Expr> {
    let first = arms.iter().chain(std::iter::once(&els)).flatten().next().cloned();
    let all_one = first.as_ref().is_some_and(|f| arms.iter().chain(std::iter::once(&els)).all(|s| s.as_ref().is_some_and(|s| same(s, f))));
    match choice {
        // A condition that always has a value (a `try`'s): one side or the other.
        Choice::If(c) if sure(c) => {
            if all_one {
                return first;
            }
            match (arms.into_iter().next().flatten(), els) {
                (Some(a), Some(b)) => Some(if_else(c.clone(), a, b, at)),
                (Some(a), None) => Some(when(a, c.clone())),
                (None, Some(b)) => Some(when(b, no_case(c))),
                (None, None) => None,
            }
        }
        Choice::If(c) => {
            let a = arms.into_iter().next().flatten();
            let is_prior = |x: &Option<Expr>| match (x, &prior) {
                (Some(x), Some(p)) => same(x, p),
                (x, p) => x.is_none() && p.is_none(),
            };
            // Where `c` doesn't hold, `els`; where it has no value, `prior`.
            let rest = if is_prior(&els) {
                prior.clone()
            } else {
                let b = els.unwrap_or_else(|| absent(at));
                Some(match &prior {
                    Some(p) => if_else(no_case(c), b, p.clone(), at),
                    None => when(b, no_case(c)),
                })
            };
            if is_prior(&a) {
                return rest;
            }
            let a = a.unwrap_or_else(|| absent(at));
            Some(match rest {
                Some(r) => if_else(c.clone(), a, r, at),
                None => when(a, c.clone()),
            })
        }
        Choice::Match(subject, patterns) => {
            if all_one {
                return first;
            }
            let mut out = Vec::new();
            for (p, a) in patterns.iter().zip(arms) {
                match (a, &els) {
                    (Some(a), Some(e)) if same(&a, e) => {}
                    (Some(a), _) => out.push(Arm { patterns: p.clone(), value: a }),
                    // A case without a value, and an else with one: the case's is absent.
                    (None, Some(_)) => out.push(Arm { patterns: p.clone(), value: absent(at) }),
                    (None, None) => {}
                }
            }
            if out.is_empty() {
                return els;
            }
            Some(Expr { kind: ExprKind::Match { subject: Box::new(subject.clone()), arms: out, els: els.map(Box::new), open: at }, span: at })
        }
    }
}

/// Whether `a` and `b` are written alike, wherever: the same names, literals and operators.
fn alike(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Paren(x), _) => alike(x, b),
        (_, ExprKind::Paren(y)) => alike(a, y),
        (ExprKind::Binary { op: o1, lhs: l1, rhs: r1 }, ExprKind::Binary { op: o2, lhs: l2, rhs: r2 }) => o1 == o2 && alike(l1, l2) && alike(r1, r2),
        (ExprKind::Not(x), ExprKind::Not(y)) => alike(x, y),
        (ExprKind::Field { base: b1, name: n1, optional: o1 }, ExprKind::Field { base: b2, name: n2, optional: o2 }) => n1.text == n2.text && o1 == o2 && alike(b1, b2),
        _ => same(a, b),
    }
}

/// `value` written into the case of `e` (a `switch`'s join, `Match`) that reads `name` alone,
/// where that case is taken exactly where `cond` holds: where the subject is one of the case's
/// patterns, or none of them for the `default`. Whether it was. (Not an `if`'s join, which the
/// printer writes as a ternary, a `try`'s among them: a `catch`'s value folded into its join's
/// arm read back as another flow, dexpaprika's `response = { …, body: JSON.stringify(…) }`.)
fn into_arm(e: &mut Expr, name: &str, cond: &Expr, value: &Expr) -> bool {
    let named = |x: &Expr| matches!(&x.kind, ExprKind::Name(n) if n == name);
    match &mut e.kind {
        ExprKind::Match { subject, arms, els, .. } => {
            let case = |patterns: &mut dyn Iterator<Item = &Expr>, at: Span| patterns.map(|p| binary_at(BinOp::Eq, (**subject).clone(), p.clone(), at)).reduce(|a, b| binary_at(BinOp::Or, a, b, at));
            if let Some(arm) = arms.iter().position(|arm| named(&arm.value) && case(&mut arm.patterns.iter(), arm.value.span).is_some_and(|c| alike(&c, cond))) {
                arms[arm].value = value.clone();
                return true;
            }
            // The `default`: where the subject is none of the cases' patterns.
            if let Some(b) = els
                && named(b)
                && case(&mut arms.iter().flat_map(|a| &a.patterns), b.span).is_some_and(|c| alike(&Expr { kind: ExprKind::Not(Box::new(c)), span: b.span }, cond))
            {
                **b = value.clone();
                return true;
            }
            false
        }
        _ => false,
    }
}

/// Whether two values are one: the same literal or name, wherever written.
fn same(a: &Expr, b: &Expr) -> bool {
    match (&a.kind, &b.kind) {
        (ExprKind::Number { text: x, .. }, ExprKind::Number { text: y, .. }) => x == y,
        (ExprKind::Text(x), ExprKind::Text(y)) | (ExprKind::Name(x), ExprKind::Name(y)) => x == y,
        (ExprKind::Bool(x), ExprKind::Bool(y)) => x == y,
        _ => a == b,
    }
}

/// The lowering's name a local holds now (`None` for a `let` not given a value yet), if it is
/// a binding.
fn version(local: &Local) -> Option<Option<String>> {
    match local {
        Local::Bound(n) => Some(Some(n.clone())),
        Local::Var(v) => Some(v.clone()),
        Local::Alias(_) => None,
    }
}

fn read_seg(base: Expr, seg: &Seg, at: Span) -> Expr {
    match seg {
        Seg::Field(name, span) => Expr { kind: ExprKind::Field { base: Box::new(base), name: Name { text: name.clone(), span: *span }, optional: false }, span: at },
        Seg::Key(k) => Expr { kind: ExprKind::Index { base: Box::new(base), key: Box::new(k.clone()), optional: false }, span: at },
    }
}

/// `base` with the value at `path` changed by `edit`: `{ ...base, k: v }` for a field,
/// `insert(base, k, v)` for a key, `without_field` or `remove` to delete one (§5).
fn rebuilt(base: Expr, path: &[Seg], edit: Edit, at: Span) -> Expr {
    match path.split_first() {
        None => match edit {
            Edit::Set(v) => v,
            Edit::Remove(Seg::Field(name, span)) => call("without_field", vec![arg(base), named("name", text_expr(&name, span))], at),
            Edit::Remove(Seg::Key(k)) => call("remove", vec![arg(base), arg(k)], at),
        },
        Some((seg, rest)) => {
            let inner = rebuilt(read_seg(base.clone(), seg, at), rest, edit, at);
            match seg {
                Seg::Field(name, span) => Expr { kind: ExprKind::Record { spread: Some(Box::new(base)), fields: vec![(Key { text: name.clone(), quoted: false, span: *span }, inner)] }, span: at },
                Seg::Key(k) => call("insert", vec![arg(base), arg(k.clone()), arg(inner)], at),
            }
        }
    }
}

/// A route's answer as `respond`'s arguments.
fn respond_args(r: Response) -> Vec<Arg> {
    let mut args = Vec::new();
    match r.body {
        // `respond 204`, as a status alone is written; a computed one is named.
        None => {
            if let Some(s) = r.status {
                let bare = matches!(s.kind, ExprKind::Number { .. }) && r.missing.is_none() && r.headers.is_none();
                args.push(if bare { arg(s) } else { named("status", s) });
            }
        }
        Some(body) => {
            args.push(if matches!(body.kind, ExprKind::Number { .. }) { named("body", body) } else { arg(body) });
            if let Some(s) = r.status {
                args.push(named("status", s));
            }
        }
    }
    for (name, value) in [("missing", r.missing), ("headers", r.headers), ("stream", r.stream)] {
        if let Some(v) = value {
            args.push(named(name, v));
        }
    }
    args
}

/// A branch's statements: a block's, or the one statement it is.
fn statements_of<'a, 'b>(s: &'a js::Statement<'b>) -> &'a [js::Statement<'b>] {
    match s {
        js::Statement::BlockStatement(b) => &b.body[..],
        s => std::slice::from_ref(s),
    }
}

/// Whether `stmts` hold a `return`, in a block, a branch, a case, a loop or a `try` of theirs, not
/// in a function written in them.
fn returns_in(stmts: &[js::Statement]) -> bool {
    stmts.iter().any(|s| match s {
        js::Statement::ReturnStatement(_) => true,
        js::Statement::BlockStatement(b) => returns_in(&b.body),
        js::Statement::IfStatement(f) => returns_in(statements_of(&f.consequent)) || f.alternate.as_ref().is_some_and(|a| returns_in(statements_of(a))),
        js::Statement::SwitchStatement(w) => w.cases.iter().any(|c| returns_in(&c.consequent)),
        js::Statement::TryStatement(t) => {
            returns_in(&t.block.body) || t.handler.as_ref().is_some_and(|h| returns_in(&h.body.body)) || t.finalizer.as_ref().is_some_and(|f| returns_in(&f.body))
        }
        js::Statement::ForStatement(l) => returns_in(statements_of(&l.body)),
        js::Statement::ForOfStatement(l) => returns_in(statements_of(&l.body)),
        js::Statement::ForInStatement(l) => returns_in(statements_of(&l.body)),
        js::Statement::WhileStatement(l) => returns_in(statements_of(&l.body)),
        js::Statement::DoWhileStatement(l) => returns_in(statements_of(&l.body)),
        js::Statement::LabeledStatement(l) => returns_in(statements_of(&l.body)),
        _ => false,
    })
}

/// Whether `s` is `if (test) return value`, or `return` alone, with no else: the one shape a
/// return before an action's first wait takes ([`Early`]). `{ return value }` is the same.
fn plain_return(s: &js::Statement) -> bool {
    let js::Statement::IfStatement(f) = s else { return false };
    f.alternate.is_none() && matches!(statements_of(&f.consequent), [js::Statement::ReturnStatement(_)])
}

/// Whether a statement throws, itself or in an `if`'s branch or a block (not in a `try`, whose
/// `catch` may take it): `if (order.bad) throw new Error(…)`.
fn throws(s: &js::Statement) -> bool {
    match s {
        js::Statement::ThrowStatement(_) => true,
        js::Statement::IfStatement(f) => statements_of(&f.consequent).iter().any(throws) || f.alternate.as_ref().is_some_and(|a| statements_of(a).iter().any(throws)),
        js::Statement::BlockStatement(b) => b.body.iter().any(throws),
        _ => false,
    }
}

/// A case's statements without the `break` that ends it, and whether one did.
fn case_body<'a, 'b>(body: &'a [js::Statement<'b>]) -> (&'a [js::Statement<'b>], bool) {
    let plain_break = |s: &js::Statement| matches!(s, js::Statement::BreakStatement(b) if b.label.is_none());
    match body {
        [js::Statement::BlockStatement(b)] => match b.body.split_last() {
            Some((last, rest)) if plain_break(last) => (rest, true),
            _ => (body, false),
        },
        [rest @ .., last] if plain_break(last) => (rest, true),
        _ => (body, false),
    }
}

/// Each `var`'s names in `body`, at any depth but a function's.
fn hoisted(body: &[js::Statement], vars: &mut Vec<String>) {
    for s in body {
        match s {
            js::Statement::VariableDeclaration(v) if v.kind == js::VariableDeclarationKind::Var => {
                for d in &v.declarations {
                    pattern_names(&d.id, vars);
                }
            }
            js::Statement::BlockStatement(b) => hoisted(&b.body, vars),
            js::Statement::IfStatement(f) => {
                hoisted(std::slice::from_ref(&f.consequent), vars);
                if let Some(a) = &f.alternate {
                    hoisted(std::slice::from_ref(a), vars);
                }
            }
            js::Statement::SwitchStatement(w) => {
                for c in &w.cases {
                    hoisted(&c.consequent, vars);
                }
            }
            _ => {}
        }
    }
}

/// The names a pattern binds.
fn pattern_names(p: &js::BindingPattern, names: &mut Vec<String>) {
    match p {
        js::BindingPattern::BindingIdentifier(id) => names.push(id.name.to_string()),
        js::BindingPattern::AssignmentPattern(a) => pattern_names(&a.left, names),
        js::BindingPattern::ObjectPattern(o) => {
            for prop in &o.properties {
                pattern_names(&prop.value, names);
            }
            if let Some(r) = &o.rest {
                pattern_names(&r.argument, names);
            }
        }
        js::BindingPattern::ArrayPattern(a) => {
            for el in a.elements.iter().flatten() {
                pattern_names(el, names);
            }
            if let Some(r) = &a.rest {
                pattern_names(&r.argument, names);
            }
        }
    }
}

/// `f` on every expression of `stmts`, as [`walk`] goes.
fn each_expr(stmts: &mut [Stmt], f: &mut dyn FnMut(&mut Expr) -> bool) {
    for s in stmts {
        match &mut s.kind {
            StmtKind::Bind { value, .. } | StmtKind::StateWrite { value, .. } | StmtKind::Expr(value) => walk(value, f),
            StmtKind::CollectionWrite { key, value, .. } => {
                walk(key, f);
                walk(value, f);
            }
            StmtKind::Delete { key, .. } => walk(key, f),
            StmtKind::Respond(args) => {
                for a in args {
                    walk(&mut a.value, f);
                }
            }
        }
        if let Some(a) = &mut s.after {
            walk(a, f);
        }
    }
}

/// `f` on `e`, then on each expression in it while `f` says to go on.
fn walk(e: &mut Expr, f: &mut dyn FnMut(&mut Expr) -> bool) {
    if !f(e) {
        return;
    }
    match &mut e.kind {
        ExprKind::Interpolated(parts) => {
            for p in parts {
                if let Part::Expr(x) = p {
                    walk(x, f);
                }
            }
        }
        ExprKind::Call { args, .. } | ExprKind::Method { args, .. } | ExprKind::Leaf { args, .. } => {
            for a in args {
                walk(&mut a.value, f);
            }
        }
        ExprKind::TextOrList { subject, args, .. } => {
            walk(subject, f);
            for a in args {
                walk(&mut a.value, f);
            }
        }
        ExprKind::Called { base, call, .. } => {
            walk(base, f);
            walk(call, f);
        }
        ExprKind::Field { base, .. } => walk(base, f),
        ExprKind::Index { base, key, .. } => {
            walk(base, f);
            walk(key, f);
        }
        ExprKind::Record { spread, fields } => {
            if let Some(s) = spread {
                walk(s, f);
            }
            for (_, v) in fields {
                walk(v, f);
            }
        }
        ExprKind::List(items) => {
            for i in items {
                walk(i, f);
            }
        }
        ExprKind::Not(x) | ExprKind::Truthy(x) | ExprKind::Paren(x) | ExprKind::Lambda { body: x, .. } => walk(x, f),
        ExprKind::Binary { lhs, rhs, .. } => {
            walk(lhs, f);
            walk(rhs, f);
        }
        ExprKind::If { cond, then, els } => {
            walk(cond, f);
            walk(then, f);
            if let Some(e) = els {
                walk(e, f);
            }
        }
        ExprKind::Match { subject, arms, els, .. } => {
            walk(subject, f);
            for a in arms {
                for p in &mut a.patterns {
                    walk(p, f);
                }
                walk(&mut a.value, f);
            }
            if let Some(e) = els {
                walk(e, f);
            }
        }
        ExprKind::Await { expires, shows, .. } => {
            for x in [expires, shows].into_iter().flatten() {
                walk(x, f);
            }
        }
        _ => {}
    }
}

/// How deep a state key's value may nest once written under conditions again and again: room for
/// a value as deep as a text may write one ([`nesting::MAX_NESTING`] levels, two to a level for
/// `-x`), and as many writes again.
const WRITTEN_DEPTH: usize = 4 * nesting::MAX_NESTING;

/// Whether `e` nests more than `levels` deep: walked no deeper than that, so asking costs no more
/// stack than `levels` do.
fn nests_past(e: &Expr, levels: usize) -> bool {
    let Some(below) = levels.checked_sub(1) else { return true };
    let past = |x: &Expr| nests_past(x, below);
    match &e.kind {
        ExprKind::Interpolated(parts) => parts.iter().any(|p| matches!(p, Part::Expr(x) if past(x))),
        ExprKind::Call { args, .. } | ExprKind::Method { args, .. } | ExprKind::Leaf { args, .. } => args.iter().any(|a| past(&a.value)),
        ExprKind::TextOrList { subject, args, .. } => past(subject) || args.iter().any(|a| past(&a.value)),
        ExprKind::Called { base, call, .. } => past(base) || past(call),
        ExprKind::Field { base: x, .. } | ExprKind::Not(x) | ExprKind::Truthy(x) | ExprKind::Paren(x) | ExprKind::Lambda { body: x, .. } => past(x),
        ExprKind::Index { base: a, key: b, .. } | ExprKind::Binary { lhs: a, rhs: b, .. } => past(a) || past(b),
        ExprKind::Record { spread, fields } => spread.as_deref().is_some_and(past) || fields.iter().any(|(_, v)| past(v)),
        ExprKind::List(items) => items.iter().any(past),
        ExprKind::If { cond, then, els } => past(cond) || past(then) || els.as_deref().is_some_and(past),
        ExprKind::Match { subject, arms, els, .. } => past(subject) || arms.iter().any(|a| a.patterns.iter().any(past) || past(&a.value)) || els.as_deref().is_some_and(past),
        ExprKind::Await { expires: Some(x), .. } => past(x),
        _ => false,
    }
}

/// Whether method `m` of a declared `kind` (a collection, folder or database) writes, as the run
/// commits: every other one of theirs reads.
fn writes_method(kind: &str, m: &str) -> bool {
    matches!((kind, m), ("collection", "put" | "delete") | ("folder", "put" | "delete" | "copy" | "create" | "create_copy") | ("database", "exec" | "insert" | "update" | "delete"))
}

/// Whether `x` is a read of the host's (core's `READS`): an item of a declared collection or a
/// file of a folder by name (`notes[k]`), or a method of one, or of a database, that reads
/// (`notes.list(…)`, `inbox.lines(…)`, `shop.one(…)`). `nouns`: the declared names, by kind.
/// Whether `e` reads a part with a plain `.` or `[…]` (not in a function written in it): a read
/// that fails where what it reads is missing (stage 3 step 4).
fn reads_a_part(e: &Expr) -> bool {
    let mut found = false;
    walk(&mut e.clone(), &mut |x| {
        found |= matches!(x.kind, ExprKind::Field { optional: false, .. } | ExprKind::Index { optional: false, .. } | ExprKind::Called { optional: false, built: false, .. });
        !found && !matches!(x.kind, ExprKind::Lambda { .. })
    });
    found
}

fn reads_here(x: &Expr, nouns: &HashMap<String, &'static str>) -> bool {
    match &x.kind {
        ExprKind::Index { base, .. } => matches!(&base.kind, ExprKind::Name(n) if matches!(nouns.get(n), Some(&("collection" | "folder")))),
        ExprKind::Method { receiver, method, .. } => match nouns.get(&receiver.text) {
            Some(&kind @ ("collection" | "folder" | "database")) => !writes_method(kind, &method.text),
            _ => false,
        },
        _ => false,
    }
}

/// Whether `x` is a step that can fail: a read of the host's ([`reads_here`], S2 step 4), a read
/// of a part written with a plain `.` or `[]` (stage 3 step 4), a leaf that can (core's
/// `fails_with`: `FAILS_WHEN_REACHED`, a throw's `fail` among them, and a read of a part written
/// as its leaf, `get(xs, i)`, but with `missing: "nothing"`), a call of a function of the flow's
/// with one in it (`failing`; one not read yet may), a `js()` function's (R199: it fails where its
/// body throws), another flow's action awaited (`calls`, the nouns its imports are called by:
/// core's `CALL_FAILS`, S2 2f), or a request (core's `call_failure`). Every step lower.rs places
/// with a failure (`caught`) is one, so a `try` around one is never refused as one where nothing
/// can fail (stage 3 step 4c).
fn can_fail_here(x: &Expr, defs: &HashMap<String, Def>, failing: &HashMap<String, bool>, calls: &HashSet<String>, reads: &HashMap<String, &'static str>, there: &There) -> bool {
    // A list's method whose function can fail gives that failure on (core's `Did`, S2 3): a
    // function written in place with a step that can fail in it, or one of the flow's by name.
    let function_fails = |a: &Arg| match &a.value.kind {
        ExprKind::Lambda { body, .. } => {
            let mut body = (**body).clone();
            let mut found = false;
            walk(&mut body, &mut |y| {
                found |= can_fail_here(y, defs, failing, calls, reads, there);
                !found
            });
            found
        }
        ExprKind::Name(n) => matches!(defs.get(n), Some(Def::Holon { .. })) && failing.get(n).copied().unwrap_or(true),
        _ => false,
    };
    let list_method = match &x.kind {
        ExprKind::TextOrList { args, .. } | ExprKind::Method { args, .. } | ExprKind::Leaf { args, .. } => args.iter().any(function_fails),
        _ => false,
    };
    if list_method {
        return true;
    }
    match &x.kind {
        _ if reads_here(x, reads) => true,
        // A read of a part, `a.b` or `a[k]`, fails off a value that is missing or null (stage 3
        // step 4), as a method's read of what it is called on does (`a.m()`, step 8); `a?.b`
        // never does, nor one off what is always there ([`There`]).
        ExprKind::Field { .. } | ExprKind::Index { .. } | ExprKind::Called { .. } => there.may_fail(x),
        // A calculation (step 6) or a comparison (step 5) that can't be made.
        ExprKind::Binary { op: BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div, .. } => true,
        ExprKind::Binary { .. } => compares_to_nothing(x),
        ExprKind::Method { receiver, .. } if calls.contains(&receiver.text) => holon_core::fails_once_run("flow_call"),
        // A request to a host fails where it got no answer, as JavaScript's `fetch` rejects
        // (core's `call_failure`): in a `try` its catch runs there, on its own line too (the
        // owner, 2026-11-25: "Yes, run the catch"; stage 3 step 4c).
        ExprKind::Method { receiver, .. } if receiver.text == "http" => true,
        ExprKind::Leaf { leaf, params, .. } => {
            let missing = params.iter().find(|(k, _)| k == "missing").map(|(_, v)| v.as_str());
            holon_core::fails_with(super::lower::alias(&leaf.text), missing, false)
        }
        ExprKind::Call { callee, .. } => match defs.get(&callee.text) {
            Some(Def::Holon { .. }) => failing.get(&callee.text).copied().unwrap_or(true),
            Some(Def::Js) => true,
            None => holon_core::fails_with(super::lower::alias(&callee.text), None, false),
        },
        _ => false,
    }
}

/// How many times `stmts` read `name`.
/// Whether `word` is written in `text` as a word of its own (not part of a longer name).
fn word_in(text: &str, word: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    text.match_indices(word).any(|(i, _)| !text[..i].ends_with(part) && !text[i + word.len()..].starts_with(part))
}

fn uses(stmts: &mut [Stmt], name: &str) -> usize {
    let mut n = 0;
    each_expr(stmts, &mut |e| {
        if matches!(&e.kind, ExprKind::Name(x) if x == name) {
            n += 1;
        }
        true
    });
    n
}

/// Whether a statement's `after` (what ties its call) reads `name`.
fn in_after(stmts: &[Stmt], name: &str) -> bool {
    let mut found = false;
    for s in stmts {
        if let Some(a) = &s.after {
            walk(&mut a.clone(), &mut |e| {
                found |= matches!(&e.kind, ExprKind::Name(x) if x == name);
                !found
            });
        }
    }
    found
}

/// Whether a `try`'s test reads `name`: `has_value(name)`.
fn tested(stmts: &mut [Stmt], name: &str) -> bool {
    let mut found = false;
    each_expr(stmts, &mut |e| {
        if let ExprKind::Leaf { leaf, args, .. } = &e.kind
            && leaf.text == "has_value"
            && args.iter().any(|a| matches!(&a.value.kind, ExprKind::Name(x) if x == name))
        {
            found = true;
        }
        true
    });
    found
}

/// `from` renamed `to`, where it is bound and where it is read.
fn rename(stmts: &mut [Stmt], from: &str, to: &str) {
    for s in stmts.iter_mut() {
        if let StmtKind::Bind { name, .. } = &mut s.kind
            && name.text == from
        {
            name.text = to.into();
        }
    }
    each_expr(stmts, &mut |e| rename_one(e, from, to));
}

fn rename_expr(e: &mut Expr, from: &str, to: &str) {
    walk(e, &mut |x| rename_one(x, from, to));
}

/// `e` renamed if it reads `from`; a function written in place whose parameter is `from` reads
/// its own.
fn rename_one(e: &mut Expr, from: &str, to: &str) -> bool {
    match &mut e.kind {
        ExprKind::Name(n) if n == from => {
            *n = to.into();
            true
        }
        ExprKind::Lambda { params, .. } => !params.iter().any(|p| p.text == from),
        _ => true,
    }
}

/// The first mistake JavaScript finds in `source`, a js() function as its engine is given it
/// ([`super::lower::js_source`]), before it runs any of it: an early error (ECMAScript §16), a
/// `let`, `const` or `class` declared twice, a parameter named twice in an arrow, a label inside
/// one of the same name. The function is read as the engine reads it, a classic script that is
/// strict only where it says `"use strict"` (fixtures/modules/js-engine: `context.eval` of
/// `(source)`), so `with` and `010` pass, as they do there. The place is a byte of `source`.
/// **Why:** the engine (Boa 0.22) compiles a `const` declared twice and runs it, where JavaScript
/// refuses the whole function; a js() body is held to JavaScript, so the flow refuses it here.
pub fn js_early_error(source: &str) -> Option<(u32, String)> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::script()).parse();
    // The redeclaration where a mistake is said at both names, else its one place.
    let at = |labels: &[oxc_span::LabeledSpan]| labels.iter().find(|l| l.primary()).or(labels.last()).map_or(0, |l| l.offset());
    if let Some(e) = parsed.diagnostics.errors().next() {
        return Some((at(&e.labels), e.message.to_string()));
    }
    let checked = oxc_semantic::SemanticBuilder::new().with_check_syntax_error(true).build(&parsed.program);
    checked.diagnostics.errors().next().map(|e| (at(&e.labels), e.message.to_string()))
}

/// Where a js() function's body starts in the engine's source: after its `(params) => {`.
pub fn js_body_offset(source: &str) -> u32 {
    source.find(") => {").map_or(0, |i| (i + ") => {".len()) as u32)
}

/// The text of a js() function's body (`inner`, between its braces) with every type written in
/// it replaced by spaces, so Boa, which runs JavaScript, reads the rest exactly where it was
/// (§7). What TypeScript would compile into code (an enum, a namespace, a parameter property)
/// can't be blanked, and is refused.
fn blank_types(src: &str, f: &js::Function, inner: oxc_span::Span) -> Result<String, (oxc_span::Span, String)> {
    struct Blanks {
        spans: Vec<oxc_span::Span>,
        refused: Option<(oxc_span::Span, String)>,
    }
    impl<'a> Visit<'a> for Blanks {
        fn visit_ts_type_annotation(&mut self, t: &js::TSTypeAnnotation<'a>) {
            self.spans.push(t.span);
        }
        fn visit_ts_type_parameter_declaration(&mut self, t: &js::TSTypeParameterDeclaration<'a>) {
            self.spans.push(t.span);
        }
        fn visit_ts_type_parameter_instantiation(&mut self, t: &js::TSTypeParameterInstantiation<'a>) {
            self.spans.push(t.span);
        }
        fn visit_ts_type_alias_declaration(&mut self, t: &js::TSTypeAliasDeclaration<'a>) {
            self.spans.push(t.span);
        }
        fn visit_ts_interface_declaration(&mut self, t: &js::TSInterfaceDeclaration<'a>) {
            self.spans.push(t.span);
        }
        fn visit_ts_as_expression(&mut self, t: &js::TSAsExpression<'a>) {
            self.spans.push(oxc_span::Span::new(t.expression.span().end, t.span.end));
            self.visit_expression(&t.expression);
        }
        fn visit_ts_satisfies_expression(&mut self, t: &js::TSSatisfiesExpression<'a>) {
            self.spans.push(oxc_span::Span::new(t.expression.span().end, t.span.end));
            self.visit_expression(&t.expression);
        }
        fn visit_ts_non_null_expression(&mut self, t: &js::TSNonNullExpression<'a>) {
            self.spans.push(oxc_span::Span::new(t.expression.span().end, t.span.end));
            self.visit_expression(&t.expression);
        }
        fn visit_ts_enum_declaration(&mut self, t: &js::TSEnumDeclaration<'a>) {
            self.refused.get_or_insert((t.span, "an enum compiles to code, which a js() body can't hold: use a record of constants".into()));
        }
        fn visit_ts_namespace_declaration(&mut self, t: &js::TSNamespaceDeclaration<'a>) {
            self.refused.get_or_insert((t.span, "a namespace compiles to code, which a js() body can't hold".into()));
        }
        fn visit_formal_parameter(&mut self, p: &js::FormalParameter<'a>) {
            if p.accessibility.is_some() || p.readonly {
                self.refused.get_or_insert((p.span, "a parameter property compiles to code, which a js() body can't hold".into()));
            }
            oxc_ast_visit::walk::walk_formal_parameter(self, p);
        }
    }
    let mut blanks = Blanks { spans: Vec::new(), refused: None };
    if let Some(body) = &f.body {
        blanks.visit_function_body(body);
    }
    if let Some(refused) = blanks.refused {
        return Err(refused);
    }
    let mut text: Vec<u8> = src.as_bytes()[inner.start as usize..inner.end as usize].to_vec();
    for s in blanks.spans {
        let (a, b) = ((s.start.max(inner.start) - inner.start) as usize, (s.end.min(inner.end) - inner.start) as usize);
        for byte in &mut text[a..b.max(a)] {
            // Spaces for what isn't a line break, so lines and columns stay; a character of
            // several bytes becomes as many spaces, which keeps the text valid UTF-8.
            if *byte != b'\n' && *byte != b'\r' {
                *byte = b' ';
            }
        }
    }
    Ok(String::from_utf8(text).expect("blanking keeps UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builder::Settings;
    use crate::composites::Names;
    use holon_core::MapResolver;

    /// What a flow deploys as: its name, its server unit's hash and its deploy settings.
    fn deployed(what: &str, lowered: R<Lowered>) -> (Option<String>, Option<String>, Option<Settings>) {
        let lowered = lowered.unwrap_or_else(|e| panic!("{what}: {e}"));
        let mut store = MapResolver::new();
        crate::text::restore(&lowered.doc, &mut store, &Names::new());
        let port = lowered.doc.server.as_ref().map(|s| s.port.clone()).unwrap_or_default();
        let server = crate::flow::derive_server(&lowered.doc.nodes, &lowered.doc.edges, &mut store, &port, lowered.doc.unit_settings());
        assert!(server.errors.is_empty(), "{what}: {:?}", server.errors);
        assert!(server.server_hash.is_some(), "{what}: no server unit");
        (lowered.name, server.server_hash, lowered.doc.server)
    }

    /// `ts` and `plain` deploy as the same flow, and fmt lays `ts` out as that flow.
    fn same_unit(what: &str, ts: &str, plain: &str) {
        assert_eq!(deployed(what, compile(ts)), deployed(&format!("{what}, plainly"), compile(plain)), "{what}");
        // And fmt lays it out, as the same flow (which it checks), once for good.
        let laid = super::super::format::format(ts).unwrap_or_else(|e| panic!("{what}: fmt: {e}\n{ts}"));
        assert_eq!(super::super::format::format(&laid).unwrap_or_else(|e| panic!("{what}: fmt again: {e}\n{laid}")), laid, "{what}: fmt again changed it");
    }

    /// **Guards:** a number literal is its value however it is spelled: `0.10`, `.1` and `1e-1`
    /// are one unit, `1e3`, `1_000` and `0x3e8` another, negated too, and a key `1e3` is the key
    /// `"1000"`, as in JavaScript.
    /// **Why:** the lowering kept a number as written, so `0.10` and `0.1` were two units, and fmt,
    /// which writes `0.1`, refused the first as "a mistake in fmt"; `({ 1e3: "a" })[1000]` was
    /// absent (audit R48, E5).
    /// **If it fails:** the spelling named lowers to another unit than JavaScript's own spelling
    /// of its value.
    #[test]
    fn a_number_is_its_value_however_it_is_spelled() {
        let text = |n: &str| format!("import {{ flow, route }} from \"holon\"\n\nflow(\"n\", {{ deployment: {{ port: 8000 }} }})\n\nroute.get(\"/n\", () => [{n}, -{n}, {{ {n}: \"key\" }}])\n");
        for (plain, spellings) in [
            ("0.1", &["0.10", ".1", "1e-1", "1E-1", "0.1_0"][..]),
            ("1000", &["1e3", "1E3", "1_000", "0x3e8", "0o1750", "0b1111101000", "1000.0", "1000.", "1e+3"]),
            ("0.5", &[".5", "5e-1", "0.50", "0.500_0"]),
            ("1e+21", &["1e21", "1000000000000000000000"]),
            ("1.5e-7", &["0.00000015", "15e-8"]),
        ] {
            for s in spellings {
                same_unit(&format!("{s} as {plain}"), &text(s), &text(plain));
            }
        }
        // `-0` is `0`, as core's values are: the two are equal.
        let alone = |n: &str| format!("import {{ flow, route }} from \"holon\"\n\nflow(\"n\", {{ deployment: {{ port: 8000 }} }})\n\nroute.get(\"/n\", () => {n})\n");
        same_unit("-0 as 0", &alone("-0"), &alone("0"));
    }

    /// Each construct, beside the same flow written plainly: a `const` a node, a ternary for an
    /// `if`, a leaf by its name. (The plain forms were `.holon`'s, written in TypeScript by the
    /// converter that went with it.)
    #[test]
    fn each_construct_lowers_as_its_plain_form() {
        let pairs = [
            (
                "guarded write",
                "import { flow, route } from \"holon\"\nimport notes from \"collection:notes\"\nflow(\"w\", { deployment: { port: 8000 } })\nroute.post(\"/n\", (req) => {\n  if (req.json.keep) notes[req.json.id] = req.json.text\n  return \"ok\"\n})\n",
                // The test read first, and the key and the value only where it holds: each read
                // there can fail (stage 3 step 4), and JavaScript reads them in that order.
                r#"import { flow, is_truthy, route } from "holon"
import notes from "collection:notes"

flow("w", { deployment: { port: 8000 } })

route.post("/n", (req) => {
  const keep = is_truthy(req.json.keep)
  notes[keep ? req.json.id : undefined] = keep ? req.json.text : undefined
  return "ok"
})
"#,
            ),
            (
                "function",
                "import { flow, route } from \"holon\"\nflow(\"s\", { deployment: { port: 8000 } })\nfunction slugify(text) {\n  const slug = text.toLowerCase().split(\" \").join(\"-\")\n  return slug\n}\nroute.post(\"/s\", (req) => ({ slug: slugify(req.json.title) }))\n",
                r#"import { flow, route } from "holon"

flow("s", { deployment: { port: 8000 } })

function slugify(text) {
  const slug = text.toLowerCase().split(" ").join("-")
  return slug
}

route.post("/s", (req) => ({ slug: slugify(req.json.title) }))
"#,
            ),
            (
                "function of several outputs",
                "import { flow, route } from \"holon\"\nflow(\"m\", { deployment: { port: 8000 } })\nconst split_name = (full) => {\n  const first = full.first\n  return { first, last: full.last }\n}\nroute.post(\"/m\", (req) => {\n  const { first, last } = split_name(req.json)\n  return { first, last }\n})\n",
                r#"import { flow, route } from "holon"

flow("m", { deployment: { port: 8000 } })

function split_name(full) {
  const first = full.first
  const last = full.last
  return { first, last }
}

route.post("/m", (req) => {
  const parts_1 = split_name(req.json)
  const first = parts_1.first
  const last = parts_1.last
  return { first, last }
})
"#,
            ),
            (
                "settings",
                "import { flow, every } from \"holon\"\nimport state from \"state\"\nflow(\"k\", { deployment: { keep: { runs: 5, days: 1 }, limits: { max_waiting_runs: 10, run_budget_minutes: 1 } } })\nevery(\"1m\", () => {\n  state.beats = (state.beats ?? 0) + 1\n})\n",
                r#"import { every, flow } from "holon"
import state from "state"

flow("k", { deployment: { keep: { runs: 5, days: 1 }, limits: { max_waiting_runs: 10, run_budget_minutes: 1 } } })

every("1m", () => {
  state.beats = (state.beats ?? 0) + 1
})
"#,
            ),
            (
                "defaults and constants",
                "import { flow, route } from \"holon\"\nflow(\"d\", { deployment: { port: 8000 } })\nconst limit = 50\nroute.get(\"/d\", ({ query }) => {\n  const { after = \"\", by } = query\n  return { after, by, limit }\n})\n",
                r#"import { default as default_, flow, route } from "holon"

flow("d", { deployment: { port: 8000 } })

const limit = 50

route.get("/d", (req) => {
  const after = default_(req.query.after, { value: "", type: "Text" })
  const by = req.query.by
  return { after, by, limit }
})
"#,
            ),
            (
                "a function returning an expression",
                "import { flow, route } from \"holon\"\nflow(\"o\", { deployment: { port: 8000 } })\nfunction slugify(text) {\n  return text.toLowerCase().split(\" \").join(\"-\")\n}\nroute.post(\"/s\", (req) => slugify(req.json.title))\n",
                r#"import { flow, route } from "holon"

flow("o", { deployment: { port: 8000 } })

function slugify(text) {
  const out = text.toLowerCase().split(" ").join("-")
  return out
}

route.post("/s", (req) => slugify(req.json.title))
"#,
            ),
            (
                "ports named after a leaf and a keyword",
                "import { flow, route } from \"holon\"\nflow(\"p\", { deployment: { port: 8000 } })\nconst total = (sum, json) => sum + json.extra\nroute.post(\"/t\", (req) => ({ total: total(req.json.sum, req.json), more: req.json.xs.map((sum) => sum + 1) }))\n",
                r#"import { flow, route } from "holon"

flow("p", { deployment: { port: 8000 } })

function total(sum, json) {
  const out = sum + json.extra
  return out
}

route.post("/t", (req) => ({
  total: total(req.json.sum, req.json),
  more: req.json.xs.map((sum) => sum + 1),
}))
"#,
            ),
            (
                "a flow's action called",
                "import { flow, route } from \"holon\"\nimport { charge } from \"flow:billing\"\nflow(\"c\", { deployment: { port: 8000 } })\nroute.post(\"/c\", async (req) => await charge(req.json))\n",
                r#"import { flow, route } from "holon"
import { charge } from "flow:billing"

flow("c", { deployment: { port: 8000 } })

route.post("/c", async (req) => await charge(req.json))
"#,
            ),
        ];
        for (what, ts, plain) in pairs {
            same_unit(what, ts, plain);
        }
    }

    /// Slice 2's statements, each beside the same flow written plainly: a `let` given a new value
    /// is a new name, branches join with ternaries, returns fold into one answer.
    /// A value that isn't a Boolean read as a condition is `is_truthy(…)`, and a status alone has an
    /// empty body. `try` and `throw` (§8): the try block's values each tested by
    /// `has_value(x)`, its writes tied to all of them having arrived, the catch's
    /// answer where they didn't; a throw a `fail`, nothing, where it is reached.
    #[test]
    fn each_statement_lowers_as_its_plain_form() {
        let pairs = [
            (
                "let, if and else if",
                r#"import { flow, route } from "holon"
flow("f", { deployment: { port: 8000 } })
route.post("/fee", (req) => {
  let fee = 0
  if (req.json.express) {
    fee = 5
  } else if (req.json.amount > 100) {
    fee = 2
  }
  return { fee }
})
"#,
                r#"import { flow, is_truthy, route } from "holon"

flow("f", { deployment: { port: 8000 } })

route.post("/fee", (req) => {
  const fee = 0
  const cond_1 = is_truthy(req.json.express)
  const fee_2 = 5
  const fee_3 = 2
  const fee_4 = (!cond_1 ? req.json.amount > 100 : undefined) ? fee_3 : fee
  const fee_5 = cond_1 ? fee_2 : !cond_1 ? fee_4 : fee
  return { fee: fee_5 }
})
"#,
            ),
            (
                "an early return",
                r#"import { flow, route, status } from "holon"
import state from "state"
flow("p", { deployment: { port: 8000 } })
route.post("/pay", (req) => {
  const amount = req.json.amount
  if (amount > 1000) return status(403, "too much")
  state.paid = amount
  return { paid: amount }
})
"#,
                r#"import { flow, route, status } from "holon"
import state from "state"

flow("p", { deployment: { port: 8000 } })

route.post("/pay", (req) => {
  const amount = req.json.amount
  const cond_1 = amount > 1000
  state.paid = !cond_1 ? amount : undefined
  return status(cond_1 ? 403 : !cond_1 ? 200 : undefined, cond_1 ? "too much" : !cond_1 ? { paid: amount } : undefined)
})
"#,
            ),
            (
                "the rest of destructuring, and changes in place",
                r#"import { flow, route } from "holon"
flow("o", { deployment: { port: 8000 } })
route.post("/order", (req) => {
  const { id, ...rest } = req.json
  const [first, ...others] = rest.items
  const tags = [...others, "new"]
  const order = { id, first }
  order.count = 2
  delete order.first
  tags.push("x")
  return { order, tags, rest }
})
"#,
                r#"import { append, flow, head, route, tail, without_field } from "holon"

flow("o", { deployment: { port: 8000 } })

route.post("/order", (req) => {
  const parts_1 = req.json
  const id = parts_1.id
  const rest = without_field(parts_1, { name: "id" })
  const parts_2 = rest.items
  const first = head(parts_2)
  const others = tail(parts_2)
  const tags = append(others, "new")
  const order = { id, first }
  const order_2 = { ...order, count: 2 }
  const order_3 = without_field(order_2, { name: "first" })
  const tags_2 = append(tags, "x")
  return { order: order_3, tags: tags_2, rest }
})
"#,
            ),
            (
                "updates",
                r#"import { flow, every } from "holon"
import state from "state"
flow("u", { deployment: { port: 8000 } })
every("1m", () => {
  let n = state.beats ?? 0
  n++
  n += 2
  state.beats = n
})
"#,
                r#"import { every, flow } from "holon"
import state from "state"

flow("u", { deployment: { port: 8000 } })

every("1m", () => {
  const n = state.beats ?? 0
  const n_2 = (n ?? 0) + 1
  const n_3 = n_2 + 2
  state.beats = n_3
})
"#,
            ),
            (
                "++ and -- as values: what they read or made, left to right, absent counted as 0",
                r#"import { flow, route } from "holon"
import state from "state"
import beats from "collection:beats"
import { now } from "holon:clock"
flow("v", { deployment: { port: 8000 } })
route.post("/v", (req) => {
  let i = 0
  const xs = [i++, i++, i, --i]
  beats[state.count++] = now
  return { xs, next: ++state.next }
})
"#,
                r#"import { flow, route } from "holon"
import state from "state"
import beats from "collection:beats"
import { now } from "holon:clock"

flow("v", { deployment: { port: 8000 } })

route.post("/v", (req) => {
  const i = 0
  const a = i ?? 0
  const i_2 = a + 1
  const b = i_2 ?? 0
  const i_3 = b + 1
  const c = (i_3 ?? 0) - 1
  const xs = [a, b, i_3, c]
  const count = state.count ?? 0
  state.count = count + 1
  beats[count] = now
  const next = (state.next ?? 0) + 1
  state.next = next
  return { xs, next }
})
"#,
            ),
            (
                "a swap, and var",
                r#"import { flow, route } from "holon"
flow("s", { deployment: { port: 8000 } })
route.post("/s", (req) => {
  var a = req.json.a;
  var b = req.json.b;
  [a, b] = [b, a];
  return { a, b }
})
"#,
                r#"import { flow, route } from "holon"

flow("s", { deployment: { port: 8000 } })

route.post("/s", (req) => {
  const a = req.json.a
  const b = req.json.b
  const a_2 = b
  const b_2 = a
  return { a: a_2, b: b_2 }
})
"#,
            ),
            (
                "an action started, which awaits an event",
                r#"import { flow, route, action, event } from "holon"
import state from "state"
flow("e", { deployment: { port: 8000 } })
route.post("/orders", (req) => {
  const started = order(req.json)
  return `/paid/${started.waiting.paid}`
})
export const order = action(async (input) => {
  const paid = await event("paid", { expires: "1d" })
  state.last_order = { ...input, paid_via: paid.method }
})
route.get("/paid/:token", () => "thanks", { resumes: "paid" })
"#,
                r#"import { action, event, flow, route } from "holon"
import state from "state"

flow("e", { deployment: { port: 8000 } })

route.post("/orders", (req) => {
  const started = order(req.json)
  return `/paid/${started.waiting.paid}`
})

export const order = action(async (input) => {
  const paid = await event("paid", { expires: "1d" })
  state.last_order = { ...input, paid_via: paid.method }
})

route.get("/paid/:token", () => "thanks", { resumes: "paid" })
"#,
            ),
            (
                "another flow's action started",
                r#"import { flow, route } from "holon"
import { charge } from "flow:billing"
flow("s", { deployment: { port: 8000 } })
route.post("/s", (req) => {
  const started = charge(req.json)
  return started.run
})
"#,
                r#"import { flow, route } from "holon"
import { charge } from "flow:billing"

flow("s", { deployment: { port: 8000 } })

route.post("/s", (req) => {
  const started = charge(req.json)
  return started.run
})
"#,
            ),
            (
                "a call under an if, read by nothing",
                r#"import { flow, route } from "holon"
import api from "host:api.example.com"
flow("g", { deployment: { port: 8000 } })
route.post("/ping", async (req) => {
  if (req.json.loud) {
    const sent = await api.post("/ping", { body: req.json })
  }
  if (req.json.twice) await api.post("/again", { body: req.json })
  return "ok"
})
"#,
                r#"import { flow, route } from "holon"
import example from "host:api.example.com"

flow("g", { deployment: { port: 8000 } })

route.post("/ping", async (req) => {
  let sent
  if ((req.json.loud ? true : undefined) !== undefined) {
    sent = await example.post("/ping", { body: req.json })
  }
  if ((req.json.twice ? true : undefined) !== undefined) {
    await example.post("/again", { body: req.json })
  }
  return "ok"
})
"#,
            ),
            (
                "a function's let, returned",
                r#"import { flow, route } from "holon"
flow("t", { deployment: { port: 8000 } })
function price(amount) {
  let fee = 1
  if (amount > 100) fee = 2
  return fee
}
route.post("/t", (req) => price(req.json.amount))
"#,
                r#"import { flow, route } from "holon"

flow("t", { deployment: { port: 8000 } })

function price(amount) {
  const fee_1 = 1
  const fee_2 = 2
  const fee = amount > 100 ? fee_2 : fee_1
  return fee
}

route.post("/t", (req) => price(req.json.amount))
"#,
            ),
            (
                "a value that isn't a Boolean, read as a condition",
                r#"import { flow, route, status } from "holon"
import state from "state"
flow("t", { deployment: { port: 8000 } })
route.post("/n", (req) => {
  if (req.json.s) {
    state.seen = req.json.s
  }
  const empty = !req.json.t
  return status(req.json.n > 1 ? 201 : 200, req.json.u ? { empty } : "none")
})
"#,
                r#"import { flow, is_truthy, route, status } from "holon"
import state from "state"

flow("t", { deployment: { port: 8000 } })

route.post("/n", (req) => {
  if (is_truthy(req.json.s)) {
    state.seen = req.json.s
  }
  const empty = !is_truthy(req.json.t)
  return status(req.json.n > 1 ? 201 : 200, is_truthy(req.json.u) ? { empty } : "none")
})
"#,
            ),
            (
                "&& and || in a condition",
                r#"import { flow, route } from "holon"
import state from "state"
flow("t", { deployment: { port: 8000 } })
route.post("/n", (req) => {
  if (req.json.a && (req.json.b || !req.json.c)) {
    state.seen = true
  }
  return "ok"
})
"#,
                r#"import { flow, is_truthy, route } from "holon"
import state from "state"

flow("t", { deployment: { port: 8000 } })

route.post("/n", (req) => {
  if (is_truthy(req.json.a) && (is_truthy(req.json.b) || !is_truthy(req.json.c))) {
    state.seen = true
  }
  return "ok"
})
"#,
            ),
            (
                "a status alone",
                r#"import { flow, route, status } from "holon"
flow("t", { deployment: { port: 8000 } })
route.post("/n", () => status(400))
"#,
                r#"import { flow, route, status } from "holon"

flow("t", { deployment: { port: 8000 } })

route.post("/n", () => status(400, ""))
"#,
            ),
            (
                "statuses alone, chosen by an if",
                r#"import { flow, route, status } from "holon"
flow("t", { deployment: { port: 8000 } })
route.post("/n", (req) => {
  if (req.json.x === 1) {
    return status(400)
  }
  return status(201)
})
"#,
                r#"import { flow, route, status } from "holon"

flow("t", { deployment: { port: 8000 } })

route.post("/n", (req) => {
  const cond_1 = req.json.x === 1
  return status(cond_1 ? 400 : !cond_1 ? 201 : undefined, "")
})
"#,
            ),
            (
                "try and catch",
                r#"import { flow, route, status } from "holon"
import notes from "collection:notes"
flow("t", { deployment: { port: 8000 } })
route.post("/n", (req) => {
  try {
    const note = JSON.parse(req.body)
    notes[note.id] = note
  } catch {
    return status(400, "not a note")
  }
  return status(201, "kept")
})
"#,
                // The block succeeds where none of its steps failed (stage 3 step 4c): the
                // parse, and `note.id` (a body of `null`, stage 3 step 4), each failure named in a
                // catch of its own. The read is made where the parse didn't fail, the write where
                // the first failure so far is none, and the answer chosen by the first failure
                // (one that finds nothing, a note with no `id`, is no failure).
                r#"import { coalesce, flow, has_value, route, status } from "holon"
import notes from "collection:notes"

flow("t", { deployment: { port: 8000 } })

route.post("/n", (req) => {
  let note
  let failure
  try {
    note = JSON.parse(req.body)
  } catch (e) {
    failure = e
  }
  const parsed = !has_value(failure)
  const guard = !has_value(failure) ? true : undefined
  const guard_2 = (parsed ? parsed : undefined) ? guard : undefined
  let id
  let failure_2
  if (guard_2 !== undefined) {
    try {
      id = note.id
    } catch (e) {
      failure_2 = e
    }
  }
  notes[guard ? (parsed ? id : undefined) : undefined] = !has_value(coalesce(failure, failure_2))
    ? note
    : undefined
  const ok = !has_value(coalesce(failure, failure_2))
  return status(!(ok ?? false) ? 400 : 201, !(ok ?? false) ? "not a note" : "kept")
})
"#,
            ),
            (
                "a throw in a route",
                r#"import { flow, route } from "holon"
flow("t", { deployment: { port: 8000 } })
route.post("/n", (req) => {
  if (req.json.n > 10) throw new Error("too many")
  return { n: req.json.n }
})
"#,
                r#"import { fail, flow, route } from "holon"

flow("t", { deployment: { port: 8000 } })

route.post("/n", (req) => {
  const cond_1 = req.json.n > 10
  return cond_1 ? fail("too many") : !cond_1 ? { n: req.json.n } : undefined
})
"#,
            ),
            (
                "a throw in a function of several outputs",
                r#"import { flow, route } from "holon"
flow("t", { deployment: { port: 8000 } })
function order(o) {
  if (o.n > 10) throw new Error("too many")
  return { id: o.id, n: o.n }
}
route.post("/n", (req) => {
  const { id, n } = order(req.json)
  return { id, n }
})
"#,
                r#"import { fail, flow, route } from "holon"

flow("t", { deployment: { port: 8000 } })

function order(o, trigger) {
  const compare = o.n > 10
  const guard = compare ? true : undefined
  let fail_2
  if (guard !== undefined) {
    fail_2 = fail("too many")
  }
  const id = compare ? fail_2 : !compare ? o.id : undefined
  const n = compare ? fail_2 : !compare ? o.n : undefined
  return { id, n }
}

route.post("/n", (req) => order(req.json))
"#,
            ),
        ];
        for (what, ts, plain) in pairs {
            same_unit(what, ts, plain);
        }
    }

    /// What slice 2 refuses (§12), each saying what to write instead.
    #[test]
    fn a_refusal_says_what_to_write() {
        let refused = [
            ("route.post(\"/\", (req) => {\n  switch (req.json.op) {\n    case \"a\":\n      notes[req.json.id] = 1\n    case \"b\":\n      notes[req.json.id] = 2\n  }\n  return 1\n})\n", "7:5: a case runs on into the next: end it with break or return"),
            ("route.post(\"/\", (req) => {\n  if (req.json.a) {\n    break\n  }\n  return 1\n})\n", "7:5: break ends a case, last in it"),
            ("route.post(\"/\", (req) => {\n  const xs = [1]\n  const ys = xs\n  ys.push(2)\n  return ys\n})\n", "8:3: \"ys\" is held elsewhere too (by another name, a record or a write), which a change in place would change behind it: copy it first, const copy = [...ys] or { ...ys }"),
            ("route.post(\"/\", (req) => {\n  let a = 1;\n  [notes[req.json.id]] = [a]\n  return a\n})\n", "7:4: a pattern that writes is refused: bind the name, then write it"),
            ("route.post(\"/\", (req) => {\n  notes[req.json.id] = req.json\n  return notes[req.json.id]\n})\n", "7:10: notes is read after this run writes to it, and a write is made when the run ends: use the value written"),
            ("route.post(\"/\", (req) => {\n  return 1\n  notes[req.json.id] = 2\n})\n", "7:3: nothing after a return runs: remove it"),
            ("route.post(\"/\", (req) => {\n  const n = 1\n  n = 2\n  return n\n})\n", "7:3: \"n\" is a const: declare it with let to give it a new value"),
            ("route.post(\"/\", (req) => {\n  req = 2\n  return 1\n})\n", "6:3: \"req\" is a parameter, which stays what it was passed: give the new value a name of its own"),
            ("route.post(\"/\", (req) => {\n  const xs = [1]\n  xs.sort()\n  return xs\n})\n", "7:3: sort changes the list in place, which a flow's list doesn't: write the new list, xs = xs.toSorted()"),
            ("route.post(\"/\", (req) => {\n  const xs = [1]\n  xs.fill(0)\n  return xs\n})\n", "7:3: fill changes the list in place, which a flow's list doesn't: write the new list, xs = [...xs].fill(…)"),
            ("route.post(\"/\", (req) => {\n  const xs = [1]\n  xs.pop()\n  return xs\n})\n", "7:3: pop changes the list in place, which a flow's list doesn't: its last item is xs.at(-1), the rest xs.slice(0, -1)"),
            ("route.post(\"/\", (req) => {\n  const xs = [1]\n  xs.shift()\n  return xs\n})\n", "7:3: shift changes the list in place, which a flow's list doesn't: its first item is xs.at(0), the rest xs.slice(1)"),
            ("route.post(\"/\", (req) => {\n  const xs = [1]\n  xs.unshift(0)\n  return xs\n})\n", "7:3: unshift changes the list in place, which a flow's list doesn't: the new list is [x, ...xs]"),
            ("route.post(\"/\", (req) => {\n  const xs = [1]\n  xs.splice(0, 1)\n  return xs\n})\n", "7:3: splice changes the list in place, which a flow's list doesn't: the new list is xs.toSpliced(…), the items it takes out xs.slice(start, start + count)"),
            ("route.post(\"/\", (req) => {\n  const xs = [1]\n  return xs.push(2)\n})\n", "7:10: push changes the list in place, which a flow's list doesn't: the new list is [...xs, x]"),
            ("route.post(\"/\", (req) => {\n  const xs = [3, 1]\n  const s = xs.sort()\n  return [s, xs]\n})\n", "8:14: \"xs\" is read after xs.sort(…) changed it in place: use the list sort gave, or write xs.toSorted() and keep \"xs\" as it was"),
            ("route.post(\"/\", (req) => {\n  const xs = [3, 1]\n  const ys = xs\n  return ys.reverse()\n})\n", "8:10: \"ys\" is held elsewhere too (by another name, a record or a write), which reverse would change in place behind it: write ys.toReversed()"),
            ("route.post(\"/\", (req) => req.json.xs.sort())\n", "5:26: sort would change req.json.xs in place, and what holds it with it: write req.json.xs.toSorted()"),
            ("route.post(\"/\", (req) => req.json.rows.map((row) => row.sort()))\n", "5:53: \"row\" is a parameter, which sort would change in place for whoever passed it too: write row.toSorted()"),
            ("route.post(\"/\", (req) => req.json.xs.keys())\n", "5:38: xs.keys() is an iterator, which a flow has none of: [...xs.keys()] is the list"),
            ("route.post(\"/\", (req) => req.json.xs.flat(req.json.n))\n", "5:43: flat's depth is a number written in place, or Infinity: xs.flat(2)"),
            ("route.post(\"/\", (req) => req.json.xs.includes(1, 2, 3))\n", "5:26: includes takes the item and where to start from, if not the start: xs.includes(x, i)"),
            ("route.post(\"/\", (req) => req.json.s.match(\"a\"))\n", "5:37: match takes a regular expression, which a flow has none of yet: do it in a js() function"),
            ("route.post(\"/\", (req) => req.json.s.replace(/a/g, \"b\"))\n", "5:45: a regular expression, which a flow has none of yet: replace takes a text, or do it in a js() function"),
            ("route.post(\"/\", (req) => req.json.s.replaceAll(\"a\", (m) => m))\n", "5:53: replaceAll takes the replacement as a text, where $& is the match: a function in its place is done in a js() function"),
            ("route.post(\"/\", (req) => req.json.s.normalize(req.json.f))\n", "5:47: normalize's form is \"NFC\", \"NFD\", \"NFKC\" or \"NFKD\", written in place"),
            ("route.post(\"/\", (req) => req.json.s.localeCompare(req.json.t))\n", "5:37: a flow has no locale: a < b ? -1 : a > b ? 1 : 0 compares in code units"),
            ("route.post(\"/\", (req) => req.json.s.toLocaleUpperCase(\"tr\"))\n", "5:37: a flow has no locale: toUpperCase() and toLowerCase() use Unicode's own mappings"),
            ("route.post(\"/\", (req) => req.json.s.padStart())\n", "5:26: padStart is written s.padStart(n), or s.padStart(n, fill)"),
            ("route.post(\"/\", (req) => escape(req.json.s))\n", "5:26: escape is JavaScript's legacy form, which a flow doesn't read: encodeURIComponent(s)"),
            ("route.post(\"/\", (req) => String.raw(req.json.s))\n", "5:33: String.raw is a tag, written before a template: String.raw`a\\n${x}`"),
            ("route.post(\"/\", (req) => String.trim(req.json.s))\n", "5:33: String.trim isn't one a flow has: String.fromCharCode(…), String.fromCodePoint(…) and String.raw`…` are"),
            ("route.post(\"/\", (req) => tag`a${req.json.s}`)\n", "5:26: a tag before a template calls a function, which a flow does only for String.raw`…`: write the call, f(`…`)"),
            ("route.post(\"/\", (req) => req.json.xs.map((x) => x * 2).reduce((a, b) => a + b))\n", "5:26: reduce without a start reads the list twice, its first item and the rest: name it first, const xs = …, or give the start, xs.reduce(f, start)"),
            ("route.post(\"/\", (req) => Array.from({ length: 3 }))\n", "5:26: Array.from({ length: n }) has n items that are undefined, which a flow has none of: Array.from({ length: n }, (_, i) => …)"),
            ("route.post(\"/\", (req) => {\n  switch (req.json.op) {\n    case req.json.other:\n      return 1\n  }\n  return 2\n})\n", "7:10: a case is a literal: a number, a text, true or false; to test a condition, use if"),
            ("route.post(\"/\", (req) => {\n  if (req.json.a) return status(200, 1)\n  return 2 ?? status(400)\n})\n", "7:10: this answer is 400 when its body is absent, and the one on line 6 is 404: say it the same for both"),
            ("route.post(\"/\", (req) => {\n  const n = req.json.n++\n  return n\n})\n", "6:13: \"req\" is a parameter, which a change in place would change for whoever passed it too: copy it first, const copy = { ...req }"),
            ("route.post(\"/\", (req) => {\n  let i = 0\n  const n = req.json.a ? i++ : 0\n  return n\n})\n", "7:26: ++ in a part that may not run (after ?, &&, || or ??) isn't taken: give it a statement of its own before, n++, and read n"),
            ("route.post(\"/\", (req) => {\n  let i = 0\n  return req.json.xs.map((x) => i--)\n})\n", "7:33: -- in a function written in place isn't taken: it would change what is outside it once for each item"),
            ("route.post(\"/\", (req) => {\n  state.n++\n  notes[state.n++] = 1\n  return 1\n})\n", "7:9: state.n is changed again in this run, and a state key reads as the run began, so this change would count from there: change it once"),
            ("route.post(\"/\", (req) => {\n  state[req.json.k] = 1\n  return 1\n})\n","6:3: a state key is a name: state.hits = …; a key computed is a collection's, notes[k] = …"),
            ("route.post(\"/\", (req) => {\n  try {\n    notes[req.json.id] = 1\n  } catch ({ message }) {\n    return message\n  }\n  return 1\n})\n", "8:12: catch takes a name, catch (e): e.name and e.message are what failed"),
            ("route.post(\"/\", (req) => {\n  try {\n    notes[req.json.id] = 1\n  } catch {\n    state.failed = 1\n  } finally {\n    return 2\n  }\n})\n", "10:13: a finally holds writes and calls: a return or a throw in it comes in a later slice"),
            ("route.post(\"/\", (req) => {\n  try {\n    state.n = 1\n  } catch {\n    state.n = 2\n  }\n  return 1\n})\n", "6:3: nothing in this try can fail, so its catch never runs: write its statements without it"),
            ("route.post(\"/\", (req) => {\n  if (req.json.bad) throw \"bad\"\n  return 1\n})\n", "6:27: a throw throws new Error(message): the message goes to the run's log"),
            ("route.post(\"/\", (req) => {\n  if (req.json.bad) throw new Error()\n  return 1\n})\n", "6:27: new Error takes its message: throw new Error(\"…\")"),
            ("route.post(\"/\", (req) => {\n  try {\n    switch (req.json.op) {\n      case \"a\":\n        return JSON.parse(req.body)\n    }\n  } catch {\n    return 2\n  }\n  return 1\n})\n", "7:5: a switch that returns, inside try, comes in a later slice: set a let in it, and return after the try"),
        ];
        let head = "import { flow, route, status } from \"holon\"\nimport notes from \"collection:notes\"\nimport state from \"state\"\nflow(\"f\", { deployment: { port: 8000 } })\n";
        let mut wrong = Vec::new();
        for (body, expected) in refused {
            let got = parse(&format!("{head}{body}")).map(|_| ()).map_err(|e| e.to_string());
            if got.as_ref().err().map(String::as_str) != Some(expected) {
                wrong.push(format!("{body:?}\n  => {got:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// An action called without `await` is started, and one awaited is called, as a JavaScript
    /// async function runs to its first `await` before it hands back its promise (the note's §9).
    /// What can't be is refused, saying what to write.
    #[test]
    fn an_action_not_awaited_is_started() {
        let head = "import { flow, route, action, event } from \"holon\"\nimport { charge } from \"flow:billing\"\nflow(\"f\", { deployment: { port: 8000 } })\nexport const pay = action(async (order) => {\n  const paid = await event(\"paid\", { expires: \"1h\" })\n  return paid.method\n})\n";
        let refused = [
            ("route.post(\"/\", async (req) => await pay(req.json))\n", "await pay(…) would wait for this flow's own action to end, which a flow can't yet: start it without await, const started = pay(x)"),
            ("route.post(\"/\", async (req) => {\n  const paid = await event(\"paid\", { expires: \"1h\" })\n  return paid.method\n})\n", ROUTE_WAITS),
            ("route.post(\"/\", (req) => charge(req.json, 2))\n", "an action is sent one value: charge({ … }), a record for more"),
        ];
        for (body, expected) in refused {
            let e = parse(&format!("{head}{body}")).map(|_| ()).unwrap_err().to_string();
            assert!(e.contains(expected), "{body}\n  => {e}");
        }
        let e = parse("import { flow, start } from \"holon\"\nflow(\"f\", { deployment: { port: 8000 } })\n").map(|_| ()).unwrap_err().to_string();
        assert!(e.contains(START_IS_A_CALL), "{e}");
        // Started, the flow's own as another's; awaited, another's is called.
        let started = parse(&format!("{head}route.post(\"/\", (req) => pay(req.json).waiting.paid)\n")).unwrap_or_else(|e| panic!("{e}"));
        let called = parse(&format!("{head}route.post(\"/\", async (req) => (await charge(req.json)).answer)\n")).unwrap_or_else(|e| panic!("{e}"));
        let leaves = |file: &File| format!("{file:?}");
        assert!(leaves(&started).contains("\"start\""), "{started:?}");
        assert!(leaves(&called).contains("Method"), "{called:?}");
    }

    /// Guards: an action waits on a line of its own, at the top of its body (a return before the
    /// first wait may answer, none between two), and an
    /// `if (x !== undefined)` past a wait tests a value made after it; a state key written before
    /// a wait and after it is read, written once, after it.
    /// Why: what is written after a wait is asked for once it is answered (its writes and calls
    /// are tied to it), so a run waits at one point after another, the same for every run. A wait
    /// in a branch, a `try` or an expression has no such point, and an `if` on a value there before
    /// the wait is answered would let what it holds go early.
    /// If it fails: a refusal's words changed (keep them saying what to write), or a shape now
    /// reads that the tie can't hold: refuse it again rather than tie it partly.
    #[test]
    fn a_wait_stands_alone_and_what_follows_tests_values_made_after_it() {
        let head = "import { flow, action, event } from \"holon\"\nimport state from \"state\"\nflow(\"f\", { deployment: { port: 8000 } })\n";
        let wait = "await event(\"paid\", { expires: \"1h\" })";
        let past = "past a wait, if (x !== undefined) waits for a value made after it";
        let refused = [
            format!("export const pay = action(async (order) => {{\n  if (order.now) {{\n    const paid = {wait}\n    state.m = paid.method\n  }}\n}})\n"),
            // A return between two waits: the second would hold to the first.
            format!("export const pay = action(async (order) => {{\n  const paid = {wait}\n  if (paid.expired ?? false) return 1\n  const sent = await event(\"sent\", {{ expires: \"1h\" }})\n  return sent.method\n}})\n"),
            format!("export const pay = action(async (order) => {{\n  try {{\n    const paid = {wait}\n    state.m = paid.method\n  }} catch {{\n    state.m = \"failed\"\n  }}\n}})\n"),
            format!("export const pay = action(async (order) => {{\n  let paid = {wait}\n  return paid.method\n}})\n"),
            format!("export const pay = action(async (order) => ({wait}).method)\n"),
        ];
        for body in &refused {
            let e = parse(&format!("{head}{body}")).map(|_| ()).unwrap_err().to_string();
            assert!(e.contains(WAIT_ALONE), "{body}\n  => {e}");
        }
        let early = [
            // A read written after the wait is made as the run begins.
            format!("export const pay = action(async (order) => {{\n  const paid = {wait}\n  const n = state.n\n  if (n !== undefined) {{\n    state.m = n\n  }}\n}})\n"),
            // What was sent is there from the start.
            format!("export const pay = action(async (order) => {{\n  const paid = {wait}\n  if (order.n !== undefined) {{\n    state.m = order.n\n  }}\n}})\n"),
        ];
        for body in &early {
            let e = parse(&format!("{head}{body}")).map(|_| ()).unwrap_err().to_string();
            assert!(e.contains(past), "{body}\n  => {e}");
        }
        for body in [
            format!("export const pay = action(async (order) => {{\n  const paid = {wait}\n  if (paid.method !== undefined) {{\n    state.m = paid.method\n  }}\n}})\n"),
            format!("export const pay = action(async (order) => {{\n  state.m = \"asked\"\n  const paid = {wait}\n  state.m = paid.method ?? \"paid\"\n}})\n"),
            // A return before the first wait answers without it, and both waits after it.
            format!("export const pay = action(async (order) => {{\n  if (order.now) return 1\n  const paid = {wait}\n  return paid.method\n}})\n"),
            format!("export const pay = action(async (order) => {{\n  if (order.now) return 1\n  const paid = {wait}\n  const sent = await event(\"sent\", {{ expires: \"1h\" }})\n  return [paid.method, sent.method]\n}})\n"),
        ] {
            parse(&format!("{head}{body}")).unwrap_or_else(|e| panic!("{body}\n  => {e}"));
        }
    }

    /// **Guards:** an action's answer before its first wait is a row of `if (test) return value`
    /// (or `return` alone; `{ return value }` the same) right above the wait, its tests and values
    /// over what the run has; anything may be written above the row. Every other shape there is
    /// refused at check, naming the row, and so is a state key written above the row and again
    /// past the wait. Two writes of one key past the row are the flow of the last alone, as
    /// without the row.
    /// **Why:** the step view, explain and both editors show a flow by its printed text, and the
    /// printer writes those returns in that one form (print.rs `early_answers`): a flow taken in
    /// another shape would have no text to be shown by (R7, owner 2026-11-20).
    /// **If it fails:** a refused shape now reads (refuse it again, or first teach the printer to
    /// write it back as written), or a refusal's words changed.
    #[test]
    fn an_answer_before_the_first_wait_is_a_row_right_above_it() {
        let head = "import { flow, action, event } from \"holon\"\nimport state from \"state\"\nimport orders from \"collection:orders\"\nimport updates from \"channel:updates\"\nimport hooks from \"host:hooks.example\"\nflow(\"f\", { deployment: { port: 8000 } })\nfunction big(o) {\n  return o.amount > 100\n}\n";
        let action = |above: &str, after: &str| format!("{head}export const pay = action(async (order) => {{\n{above}  const paid = await event(\"paid\", {{ expires: \"1h\" }})\n{after}}})\n");
        let answer = "  return paid.method\n";
        let again = "state.m is written above the returns before the action's first wait and again after the wait";
        let refused = [
            ("an else", action("  if (order.skip) return 1\n  else updates.send({ id: order.id })\n", answer), EARLY_FORM),
            ("an else in blocks", action("  if (order.skip) {\n    return 1\n  } else {\n    updates.send({ id: order.id })\n  }\n", answer), EARLY_FORM),
            ("an if inside another", action("  if (order.skip) {\n    if (order.now) return 1\n  }\n", answer), EARLY_FORM),
            ("a block holding more than the return", action("  if (order.skip) {\n    updates.send({ id: order.id })\n    return 1\n  }\n", answer), EARLY_FORM),
            ("a switch", action("  switch (order.kind) {\n    case \"a\":\n      return 1\n    default:\n      break\n  }\n", answer), EARLY_FORM),
            ("a try", action("  try {\n    if (order.skip) return 1\n  } catch {\n    updates.send({ id: order.id })\n  }\n", answer), EARLY_FORM),
            ("a throw", action("  if (order.bad) throw new Error(\"bad order\")\n", answer), EARLY_THROW),
            ("a throw in a block", action("  if (order.bad) {\n    throw new Error(\"bad order\")\n  }\n", answer), EARLY_THROW),
            ("a throw after a return", action("  if (order.skip) return 1\n  if (order.bad) throw new Error(\"bad order\")\n", answer), EARLY_THROW),
            ("a block around the row", action("  {\n    if (order.skip) return 1\n  }\n", answer), EARLY_FORM),
            ("a send between", action("  if (order.skip) return 1\n  updates.send({ id: order.id })\n", answer), EARLY_BETWEEN),
            ("a binding between", action("  if (order.skip) return 1\n  const n = order.amount + 1\n", answer), EARLY_BETWEEN),
            ("a function in the test", action("  if (big(order)) return 1\n", answer), EARLY_ASKS),
            ("state in the test", action("  if (state.closed ?? false) return 1\n", answer), EARLY_ASKS),
            ("a collection in the value", action("  if (order.skip) return orders.get(order.id)\n", answer), EARLY_ASKS),
            ("a request in the test", action("  if (hooks.get(\"/open\").status !== 200) return 1\n", answer), EARLY_ASKS),
            ("a key written above and after", action("  state.m = \"asked\"\n  if (order.skip) return 1\n", "  state.m = paid.method\n  return paid.method\n"), again),
        ];
        let mut wrong = Vec::new();
        for (case, ts, why) in &refused {
            match parse(ts) {
                Ok(_) => wrong.push(format!("{case}: taken")),
                Err(e) if !e.message.contains(why) || (*why != again && !e.message.contains(EARLY_ROW)) => wrong.push(format!("{case}: {e}")),
                Err(_) => {}
            }
        }
        let taken = [
            ("a sure test", action("  if (order.skip ?? false) return \"skipped\"\n", answer)),
            ("a record", action("  if (order.amount > 100) return { id: order.id, held: true }\n", answer)),
            ("a return alone", action("  if (order.skip) return\n", "  state.m = paid.method\n")),
            ("a block holding the return", action("  if (order.skip) {\n    return 1\n  }\n", answer)),
            ("three in a row", action("  if (order.skip) return\n  if (order.amount > 100) return \"big\"\n  if (order.amount < 0) return { refused: order.id }\n", answer)),
            ("what asks, above", action("  const known = orders.get(order.id)\n  const open = hooks.get(\"/open\")\n  const huge = big(order)\n  updates.send({ id: order.id })\n  state.asked = order.id\n  if (known.closed ?? false) return known\n  if (open.status !== 200 || huge) return 1\n", answer)),
            ("a key above, another after", action("  state.first = order.id\n  if (order.skip) return 1\n", "  state.m = paid.method\n  return paid.method\n")),
            // A test the text names (used nowhere else, or read again past the wait), and one
            // written out twice: print.rs's table prints each back as written.
            ("a named test", action("  const big = order.amount > 100\n  if (big) return \"needs review\"\n", answer)),
            ("a named test read again past the wait", action("  const big = order.amount > 100\n  if (big) return \"needs review\"\n", "  return { big, method: paid.method }\n")),
            ("the same test written twice", action("  if (order.amount > 100) return \"needs review\"\n", "  return { big: order.amount > 100, method: paid.method }\n")),
        ];
        for (case, ts) in &taken {
            if let Err(e) = parse(ts) {
                wrong.push(format!("{case}: refused: {e}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        // A key written twice past the row: the last write, as without the row.
        same_unit("a key written twice past the row", &action("  if (order.skip) return 1\n", "  state.m = order.id\n  state.m = paid.method\n  return paid.method\n"), &action("  if (order.skip) return 1\n", "  state.m = paid.method\n  return paid.method\n"));
    }

    fn holon_of(ts: &str) -> HolonDef {
        let file = parse(ts).unwrap_or_else(|e| panic!("{e}"));
        file.items.into_iter().find_map(|i| if let Item::Holon(h) = i { Some(h) } else { None }).expect("a function")
    }

    /// A function may be `async` and await what it sends, as a handler does, and it is the same
    /// unit as without: the `await` adds nothing yet (the L4's slice 7). It never waits, and `map`
    /// and `reduce` take no `async` function.
    #[test]
    fn an_async_function_is_the_function_without_it() {
        let head = "import { flow, route } from \"holon\"\nimport hooks from \"host:hooks.example\"\nflow(\"a\", { deployment: { port: 8000 } })\n";
        let written = |asy: &str, aw: &str| {
            format!(
                "{head}{asy}function send(text) {{\n  const sent = {aw}hooks.post(\"/x\", {{ body: text }})\n  return sent.status\n}}\nconst ping = {asy}(path) => {aw}hooks.get(path)\nroute.post(\"/a\", {asy}(req) => {{\n  const s = {aw}send(req.body)\n  return {{ s, p: ({aw}ping(\"/ping\")).status }}\n}})\n"
            )
        };
        same_unit("async function", &written("async ", "await "), &written("", ""));

        let head = "import { flow, route, event } from \"holon\"\nimport { charge } from \"flow:billing\"\nflow(\"f\", { deployment: { port: 8000 } })\n";
        let refused = [
            ("async function w(x) {\n  const paid = await event(\"paid\", { expires: \"1h\" })\n  return paid.method ?? x\n}\nroute.post(\"/\", async (req) => await w(req.json))\n", FUNCTION_WAITS),
            ("function w(x) {\n  return event(\"paid\") ?? x\n}\nroute.post(\"/\", (req) => w(req.json))\n", FUNCTION_WAITS),
            ("async function c(x) {\n  const r = await charge(x)\n  return r.answer\n}\nroute.post(\"/\", async (req) => await c(req.json))\n", "calling another flow's action is a handler's, so await charge(…) in the route or action"),
            ("route.post(\"/\", (req) => req.json.xs.map(async (x) => x + 1))\n", "map's function isn't async"),
            ("route.post(\"/\", (req) => req.json.xs.filter(async (x) => x > 1))\n", "filter's function isn't async"),
            ("async function inc(x) {\n  return x + 1\n}\nroute.post(\"/\", (req) => req.json.xs.map(inc))\n", "map's function isn't async"),
            ("function* g(x) {\n  return x + 1\n}\nroute.post(\"/\", (req) => g(req.json))\n", "a function computes: no generator"),
        ];
        for (body, expected) in refused {
            let e = parse(&format!("{head}{body}")).map(|_| ()).unwrap_err().to_string();
            assert!(e.contains(expected), "{body}\n  => {e}");
        }
    }

    fn written(t: &TypeExpr) -> String {
        match t.args.as_slice() {
            [] => t.name.clone(),
            args => format!("{}<{}>", t.name, args.iter().map(written).collect::<Vec<_>>().join(", ")),
        }
    }

    #[test]
    fn a_parameters_type_is_its_ports_type() {
        let h = holon_of(
            "import { flow } from \"holon\"\nflow(\"t\", { deployment: { port: 8000 } })\ntype Item = { price: number }\ntype Items = Item[]\ninterface Order { items: Items }\ntype Count = number\n\
             function cost(items: Items, tax: number | undefined, names: Array<string>, pair: [Count, boolean], o: Order, x: unknown, b: Uint8Array): number {\n  return tax\n}\n",
        );
        let types: Vec<String> = h.inputs.iter().map(|p| written(p.ty.as_ref().expect("typed"))).collect();
        assert_eq!(types, ["List<Record>", "Number", "List<Text>", "Product<Number, Boolean>", "Record", "Any", "Bytes"]);
        assert_eq!(h.outputs.iter().map(|p| written(p.ty.as_ref().unwrap())).collect::<Vec<_>>(), ["Number"]);
        let refused = parse("import { flow } from \"holon\"\nflow(\"t\", { deployment: { port: 8000 } })\ntype A = B\ntype B = A\nfunction f(a: A) {\n  return a\n}\n").unwrap_err();
        assert!(refused.message.contains("names itself"), "{refused}");
        let union = parse("import { flow } from \"holon\"\nflow(\"t\", { deployment: { port: 8000 } })\nfunction f(a: number | string) {\n  return a\n}\n").unwrap_err();
        assert_eq!(union.to_string(), "3:15: a union of different shapes is refused for now (the note's fork 19): give the port one type, or none");
    }

    /// Boa runs JavaScript: a js() body's types are spaces where they were, so its lines and
    /// columns are the text's.
    #[test]
    fn a_js_bodys_types_are_blanked_in_place() {
        let file = parse("import { flow, js } from \"holon\"\nflow(\"j\", { deployment: { port: 8000 } })\nconst f = js(function out(a: number) {\n  const b: number = a as number\n  return b!\n})\n").unwrap();
        let Some(Item::Js(j)) = file.items.first() else { panic!("a js holon") };
        assert_eq!(j.body, "\n  const b         = a          \n  return b \n");
        assert_eq!((j.name.text.as_str(), j.outputs[0].name.text.as_str()), ("f", "out"));
        assert_eq!(j.inputs[0].ty.as_ref().map(written).as_deref(), Some("Number"));
        let e = parse("import { flow, js } from \"holon\"\nflow(\"j\", { deployment: { port: 8000 } })\nconst f = js(function out(a) {\n  enum E { A }\n  return a\n})\n").unwrap_err();
        assert_eq!(e.to_string(), "4:3: an enum compiles to code, which a js() body can't hold: use a record of constants");
    }

    /// A duration ending in a character of more than one byte is refused, where it once panicked
    /// between that character's bytes (in the editor's wasm, the whole editor).
    #[test]
    fn a_duration_ending_in_any_character_is_read_or_refused() {
        assert_eq!(duration("5m"), Some(300.0));
        for text in ["1é", "é", "5😀", ""] {
            assert_eq!(duration(text), None, "{text}");
        }
        assert!(parse("import { flow, every } from \"holon\"\nflow(\"k\")\nevery(\"1é\", () => 1)\n").is_err());
    }

    fn mistake(body: &str) -> String {
        let head = "import { flow, route } from \"holon\"\nimport notes from \"collection:notes\"\nflow(\"f\", { deployment: { port: 8000 } })\n";
        parse(&format!("{head}{body}")).map(|_| ()).unwrap_err().to_string()
    }

    /// What a later slice brings is refused where it is written, saying so.
    #[test]
    fn a_mistake_names_its_line_and_column() {
        assert_eq!(mistake("route.get(\"/\", () => {\n  let n\n  return n\n})\n"), "6:10: \"n\" has no value here: give it one first, let n = …");
        assert_eq!(mistake("route.get(\"/\", (req) => fetch(req.query.u))\n"), "4:25: unknown function \"fetch\": define it at the top level, or import the leaf from \"holon\"");
        assert_eq!(mistake("route.fetch(\"/\", () => 1)\n"), "4:7: route has no \"fetch\": get, post, put, patch, delete or websocket");
        assert_eq!(mistake("route.get(\"/\", () => 1, { log: \"loud\" })\n"), "4:32: log is \"strict\", \"lazy\" or \"unrecorded\"");
        assert_eq!(mistake("route.get(\"/\", () => {\n  notes = 1\n  return 1\n})\n"), "5:3: \"notes\" is imported, and stays what it is: give a value of its own a name of its own");
        let unknown = parse("import x from \"npm:left-pad\"\n").unwrap_err();
        assert!(unknown.to_string().starts_with("1:15: \"npm:left-pad\" isn't something a flow imports"), "{unknown}");
        let syntax = parse("import { flow } from \"holon\"\nflow(\"f\", {\n").unwrap_err();
        assert_eq!(syntax.span.start.line, 3, "{syntax}");
        assert!(parse("import { route } from \"holon\"\nroute.get(\"/\", () => 1)\n").unwrap_err().message.starts_with("a flow says what it is first"));
    }

    /// **Guards:** a js() body JavaScript refuses before it runs is refused by the flow, at its
    /// line in the text, one row for each kind of early error; what a classic script that isn't
    /// strict takes (`with`, `010`) passes, as the engine reads it, and a `"use strict"` body is
    /// held to strict mode; a valid body passes. Each row says what the engine (Boa 0.22) does on
    /// its own, and `holon check` says each refusal once.
    /// **Why:** a js() body declaring `const a` twice passed `holon check` and deploy and answered,
    /// where JavaScript refuses the whole function: Boa 0.22 lets it through.
    /// **If it fails:** the row named is refused where JavaScript runs it, passes where JavaScript
    /// refuses it, is said at another line, or is said twice by `holon check`.
    #[test]
    fn a_js_body_javascript_refuses_before_it_runs_is_refused() {
        // (the body, the line of the body it is refused at or None, whether the engine refuses it)
        let rows: [(&str, Option<u32>, bool); 10] = [
            ("const a = n\n  const a = n + 1\n  return a", Some(2), false),
            ("let a = n\n  let a = 2\n  return a", Some(2), false),
            ("let a = n\n  var a = 1\n  return a", Some(2), false),
            ("class A {}\n  class A {}\n  return n", Some(2), false),
            ("const f = (x, x) => x\n  return f(n, n)", Some(1), true),
            ("a: {\n    a: {\n      break a\n    }\n  }\n  return n", Some(2), true),
            ("\"use strict\"\n  return 010", Some(2), true),
            ("with ({ n }) {\n    return n\n  }", None, false),
            ("return 010", None, false),
            ("const a = n\n  return a + 1", None, false),
        ];
        // The body's first line is line 6 of the text.
        let text = |body: &str| format!("import {{ flow, js, route }} from \"holon\"\n\nflow(\"j\", {{ deployment: {{ port: 8000 }} }})\n\nconst f = js(function body(n) {{\n  {body}\n}})\n\nroute.get(\"/j\", () => f(1))\n");
        let mut engine = Vec::new();
        for (body, line, _) in rows {
            let src = text(body);
            match (compile(&src), line) {
                (Ok(_), None) => {}
                (Err(e), Some(l)) => {
                    assert!(e.message.starts_with("JavaScript refuses this function before it runs: "), "{body:?}: refused otherwise: {e}");
                    assert_eq!(e.span.start.line, 5 + l, "{body:?}: said at another line: {e}");
                    let report = crate::commands::check("j.holon.ts", &src);
                    assert_eq!(report.err.iter().filter(|m| m.contains("JavaScript") || m.contains("js \"body\"")).count(), 1, "{body:?}: said other than once: {:#?}", report.err);
                }
                (Ok(_), Some(_)) => panic!("{body:?}: JavaScript refuses it, the flow takes it"),
                (Err(e), None) => panic!("{body:?}: JavaScript runs it, the flow refuses it: {e}"),
            }
            let source = format!("(n) => {{\n  {body}\n}}");
            engine.push((body, holon_module::compile_js(&source).is_err()));
        }
        let expected: Vec<(&str, bool)> = rows.iter().map(|(b, _, boa)| (*b, *boa)).collect();
        assert_eq!(engine, expected, "what the engine refuses on its own");
    }

    /// **Guards:** a key written twice in one object is refused at the second, in one sentence,
    /// wherever a text writes an object: in every sample, each object's first key written again
    /// right after it, as written, quoted and as a computed text, is refused there and nowhere
    /// else; a number in any spelling and a top-level const as a computed key are the key they
    /// stand for. A spread and a computed key from a value are not refused: the last one wins
    /// when the flow runs (`merge`, `insert`), as in JavaScript.
    /// **Why:** two `limits` on the flow line were both taken, though JavaScript keeps the last;
    /// TypeScript refuses the text (its error 1117). Each reader had its own check or none (a
    /// websocket's blocks and a document call's record had one, the flow line, options and
    /// records none).
    /// **If it fails:** it names the sample, the object's line and the spelling, and what the
    /// reader said instead of the sentence, or where it said it.
    #[test]
    fn a_key_written_twice_is_refused_wherever_an_object_is_written() {
        /// Where a piece of the text starts and ends.
        type Range = (u32, u32);
        /// The first property of each object in `src` whose key is written: where it starts and
        /// ends, its key, and where its value is when it is a plain `key: value` (`None`
        /// otherwise: a method, a getter, a shorthand).
        #[derive(Default)]
        struct Firsts(Vec<(u32, u32, String, Option<Range>)>);
        impl<'a> Visit<'a> for Firsts {
            fn visit_object_expression(&mut self, o: &js::ObjectExpression<'a>) {
                let first = o.properties.iter().find_map(|p| match p {
                    js::ObjectPropertyKind::ObjectProperty(p) if !p.computed => {
                        let key = match &p.key {
                            js::PropertyKey::StaticIdentifier(i) => i.name.to_string(),
                            js::PropertyKey::StringLiteral(s) => s.value.to_string(),
                            js::PropertyKey::NumericLiteral(n) => number_text(n),
                            _ => return None,
                        };
                        let plain = p.kind == js::PropertyKind::Init && !p.method && !p.shorthand;
                        Some((p.span.start, p.span.end, key, plain.then_some((p.value.span().start, p.value.span().end))))
                    }
                    _ => None,
                });
                self.0.extend(first);
                oxc_ast_visit::walk::walk_object_expression(self, o);
            }
        }
        let (mut objects, mut tried) = (0, 0);
        for sample in crate::samples::samples() {
            let src = sample.text;
            let allocator = Allocator::default();
            let parsed = Parser::new(&allocator, src, SourceType::ts()).parse();
            let mut firsts = Firsts::default();
            firsts.visit_program(&parsed.program);
            for (start, end, key, value) in firsts.0 {
                objects += 1;
                let written = &src[start as usize..end as usize];
                let mut spellings = vec![("as written", written.to_string())];
                if let Some((vs, ve)) = value {
                    let value = &src[vs as usize..ve as usize];
                    spellings.push(("quoted", format!("{key:?}: {value}")));
                    spellings.push(("computed", format!("[{key:?}]: {value}")));
                }
                for (how, copy) in spellings {
                    tried += 1;
                    let text = format!("{}, {copy}{}", &src[..end as usize], &src[end as usize..]);
                    let at = Lines::new(&text).pos(end + 2);
                    let line = Lines::new(src).pos(start).line;
                    let what = format!("{}, the object on line {line}, its key {key:?} written again {how}", sample.name);
                    match parse(&text) {
                        Ok(_) => panic!("{what}: taken"),
                        Err(e) => {
                            assert_eq!(e.message, key_twice(&key, line, at.line), "{what}");
                            assert_eq!(e.span.start, at, "{what}: said elsewhere");
                        }
                    }
                }
            }
        }
        assert!(objects > 300, "the samples write {objects} objects: the walk missed them");
        println!("{objects} objects, {tried} texts refused");

        // Each spelling of one key; what is known only when the flow runs is left to it. An action
        // alone, so the flow line holds no settings and the table reads the same whatever form
        // those take.
        let action = |top: &str, body: &str| format!("import {{ action, flow }} from \"holon\"\n\nflow(\"k\")\n{top}\nexport const t = action((x) => {body})\n");
        for (top, body, said) in [
            ("", "({ a: 1, a: 2 })", Some("key \"a\" is written twice on line 5: keep the one you mean")),
            ("", "({ a: 1, \"a\": 2 })", Some("key \"a\" is written twice on line 5: keep the one you mean")),
            ("", "({ 1: \"x\", \"1\": \"y\" })", Some("key \"1\" is written twice on line 5: keep the one you mean")),
            ("", "({ 0x10: \"x\", 16: \"y\" })", Some("key \"16\" is written twice on line 5: keep the one you mean")),
            ("", "({ [`a`]: 1, a: 2 })", Some("key \"a\" is written twice on line 5: keep the one you mean")),
            ("const K = \"a\"", "({ [K]: 1, a: 2 })", Some("key \"a\" is written twice on line 5: keep the one you mean")),
            ("", "({\n  \"content-type\": \"a\",\n  status: 1,\n  \"content-type\": \"b\",\n})", Some("key \"content-type\" is written twice on lines 6 and 8: keep the one you mean")),
            ("", "({ a: { b: 1 }, c: { b: 2 } })", None),
            ("", "({ ...x, id: 2 })", None),
            ("", "({ [x.id]: 1, a: 2 })", None),
            ("const K = \"a\"", "{\n  const k = K\n  return { [k]: 1, a: 2 }\n}", None),
        ] {
            let text = action(top, body);
            match (compile(&text), said) {
                (Err(e), Some(said)) => assert_eq!(e.message, said, "{body}"),
                (Ok(_), None) => {}
                (Ok(_), Some(said)) => panic!("{body}: taken, not refused with {said:?}"),
                (Err(e), None) => panic!("{body}: refused: {e}"),
            }
        }
    }
}

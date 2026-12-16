//! The source formatter: a `.holon.ts` text as `holon fmt` writes it (docs/L4s/typescript-syntax-L4.md
//! §13). The layout is Prettier's, as Oxfmt writes it (`oxc_formatter`): two spaces, double
//! quotes, no semicolons, 100 columns, a list that doesn't fit broken one item to a line with a
//! trailing comma, a chain of calls that doesn't fit broken one call to a line, every comment kept
//! and a blank line where the text had one. A `js()` body is laid out like the rest. Before it, fmt
//! rewrites `var` to `const` (or `let` where it is assigned again) and `==` to `===`, outside a
//! `js()` body, where JavaScript gives them meanings of their own. An object's key keeps its
//! quotes as written, and parentheses around a side that holds the same operator stay, `(a + b) +
//! c` or `a && (b && c)`: in a flow they make two nodes and not one (docs/LANGUAGE.md §5.6), where
//! Prettier would take them out or nest the side the other way.
//!
//! The text must compile, and what fmt writes is the same: the same program but for its layout,
//! the same flow but for its `js()` bodies' text, and every comment. It checks each before it
//! answers.

use std::collections::BTreeSet;

use oxc_allocator::Allocator;
use oxc_ast::ast as js;
use oxc_ast_visit::{Visit, VisitMut, walk, walk_mut};
use oxc_formatter::{JsFormatOptions, QuoteProperties, Semicolons};
use oxc_formatter_core::LineWidth;
use oxc_parser::{ParseOptions, Parser};
use oxc_span::{ContentEq, GetSpan, SourceType};

use super::ast::{Pos, Span};
use super::lower::{LowerError, Lowered};
use super::{nesting, ts};

/// The width a line is laid out to.
const WIDTH: u16 = 100;

/// `src` laid out as `holon fmt` writes it, or why it can't be: the mistake that keeps it from
/// compiling, said at its place. Counted for its nesting first, then laid out on a stack with room
/// for it, whatever thread fmt is called on: Oxfmt's formatter, the parses and the walks recurse
/// once for each level, and in a debug build a level of the layout takes tens of KiB (chess, the
/// largest sample, needs about 1.2 MiB, more than the 1 MiB a Windows program's main thread has).
pub fn format(src: &str) -> Result<String, LowerError> {
    let src = src.replace("\r\n", "\n");
    nesting::check(&src)?;
    nesting::on_deep_stack(|| formatted(&src).map(|f| f.out))
}

/// What fmt lays out: the text laid out, the same with each `js()` body as written, and the flow
/// that one lowers to.
struct Formatted {
    out: String,
    kept: String,
    read: Lowered,
}

/// Each distinct text is lowered once: the laid-out text is often the text as given, and a text
/// with no `js()` body is the same with its bodies as written. A lowering is a pure function of
/// its text, so a reading reused is the reading made again, and every check below sees what it
/// saw when each text was read on its own.
fn formatted(src: &str) -> Result<Formatted, LowerError> {
    let before = ts::compile(src)?;
    laid_out_in_time(src)?;
    let rewritten = rewrite(src)?;
    let out = laid_out_keeping_groups(&rewritten)?;
    // Laid out, a text can nest a level or two deeper than it was written: fmt puts parentheses
    // around what it breaks over lines (`return (…)`), after a `**`, around a sign after a sign.
    if nesting::check(&out).is_err() {
        let at = nesting::deepest_at(src);
        let message = format!("laid out as fmt writes it, with the parentheses it adds, this would nest more than {} levels deep: name a part of it, with a const or a function", nesting::MAX_NESTING);
        return Err(LowerError { span: Span { start: at, end: at }, message });
    }
    let wrong =|e: LowerError| mistake(format!("fmt wrote a text that doesn't compile ({e}), so it leaves this one as it is: a mistake in fmt"));
    let laid = if out == src { None } else { Some(ts::compile(&out).map_err(wrong)?) };
    if !same_program(&rewritten, &out) {
        return Err(mistake("fmt's layout would change the code, so it leaves the text as it is: a mistake in fmt".into()));
    }
    // A `js()` body's text is its node's identity, so the flow is compared with each body as written.
    let kept = with_bodies(&out, src);
    let after = if kept == src {
        None
    } else if kept == out {
        laid
    } else {
        Some(ts::compile(&kept).map_err(wrong)?)
    };
    let after_read = after.as_ref().unwrap_or(&before);
    if before.name != after_read.name || unplaced(&before.doc) != unplaced(&after_read.doc) {
        return Err(mistake("fmt's layout would change what this flow does, so it leaves the text as it is: a mistake in fmt".into()));
    }
    if comments(src) != comments(&out) {
        return Err(mistake("fmt's layout would lose a comment, so it leaves the text as it is: a mistake in fmt".into()));
    }
    Ok(Formatted { out, kept, read: after.unwrap_or(before) })
}

/// `src` laid out as fmt does, but each `js()` body as written: a canvas printed as text
/// (lang/print.rs), whose bodies are its nodes' identity, so the text lowers to the same units.
/// With it, the flow that text lowers to, which fmt read to check it: the printer's reading back.
pub fn format_keeping_bodies(src: &str) -> Result<(String, Lowered), LowerError> {
    let src = src.replace("\r\n", "\n");
    nesting::check(&src)?;
    nesting::on_deep_stack(|| formatted(&src).map(|f| (f.kept, f.read)))
}

/// How far fmt's layout may nest what it lays out more than once, each in the one before: a
/// call's arguments and a template's `${…}` a level each, and a function written in place with a
/// value for its body (`xs.map((x) => …)`) two. A function's block (`{ … }`) starts again: what
/// is in it is laid out once. Oxfmt lays a call's arguments out again for each way it tries to
/// break them, and each of these is laid out again inside it, so its time is about doubled at each
/// level, and more for a function: `f(f(…))` 22 deep took a second, `xs.map((x) => String(…))`
/// six deep 2.5 s and seven past half a minute, while `holon check` reads either in a tenth of a
/// second (audit R17). At the bound the slowest form takes a few tenths of a second, release; the
/// samples' most is 7 (tidewheel's).
pub(crate) const MAX_LAYOUT_NESTING: usize = 20;

/// `src` refused, at the place it passes [`MAX_LAYOUT_NESTING`], if its calls, templates and
/// functions written in place nest further than fmt can lay out in time. The editor's Format, the
/// language server's and the canvas printed as text each ask fmt, as the command line does.
fn laid_out_in_time(src: &str) -> Result<(), LowerError> {
    match layout_nesting(src).1 {
        None => Ok(()),
        Some(at) => {
            let at = nesting::pos(src.as_bytes(), at as usize);
            let message = format!("fmt can't lay this out in time: calls, templates and functions written in place nest more than {MAX_LAYOUT_NESTING} in each other here (a function counts twice): name a part of it, with a const or a function");
            Err(LowerError { span: Span { start: at, end: at }, message })
        }
    }
}

/// How far `src` nests, as fmt's layout counts it ([`MAX_LAYOUT_NESTING`]), and the byte where it
/// first nests past the bound, if it does.
pub(crate) fn layout_nesting(src: &str) -> (usize, Option<u32>) {
    #[derive(Default)]
    struct Weigh {
        /// How far the node being read is nested, as the layout counts it.
        weight: usize,
        /// The furthest so far.
        most: usize,
        /// Where the text first nests past the bound.
        past: Option<u32>,
    }
    impl Weigh {
        fn within(&mut self, more: usize, at: u32, read: impl FnOnce(&mut Weigh)) {
            self.weight += more;
            self.most = self.most.max(self.weight);
            if self.weight > MAX_LAYOUT_NESTING && self.past.is_none() {
                self.past = Some(at);
            }
            read(self);
            self.weight -= more;
        }
    }
    impl<'a> Visit<'a> for Weigh {
        fn visit_call_expression(&mut self, c: &js::CallExpression<'a>) {
            self.visit_expression(&c.callee);
            if !c.arguments.is_empty() {
                self.within(1, c.span.start, |w| c.arguments.iter().for_each(|a| w.visit_argument(a)));
            }
        }
        fn visit_new_expression(&mut self, n: &js::NewExpression<'a>) {
            self.visit_expression(&n.callee);
            if !n.arguments.is_empty() {
                self.within(1, n.span.start, |w| n.arguments.iter().for_each(|a| w.visit_argument(a)));
            }
        }
        fn visit_template_literal(&mut self, t: &js::TemplateLiteral<'a>) {
            if !t.expressions.is_empty() {
                self.within(1, t.span.start, |w| walk::walk_template_literal(w, t));
            }
        }
        fn visit_arrow_function_body(&mut self, b: &js::ArrowFunctionBody<'a>) {
            match b {
                js::ArrowFunctionBody::FunctionBody(_) => walk::walk_arrow_function_body(self, b),
                _ => self.within(2, b.span().start, |w| walk::walk_arrow_function_body(w, b)),
            }
        }
        fn visit_function_body(&mut self, b: &js::FunctionBody<'a>) {
            let outer = std::mem::take(&mut self.weight);
            walk::walk_function_body(self, b);
            self.weight = outer;
        }
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, src, SourceType::ts()).parse();
    let mut weigh = Weigh::default();
    weigh.visit_program(&parsed.program);
    (weigh.most, weigh.past)
}

/// The layout, with no check that it is the same flow.
fn laid_out(src: &str) -> Result<String, LowerError> {
    let allocator = Allocator::default();
    let options = JsFormatOptions {
        line_width: LineWidth::try_from(WIDTH).expect("a width oxc takes"),
        semicolons: Semicolons::AsNeeded,
        quote_properties: QuoteProperties::Preserve,
        ..JsFormatOptions::default()
    };
    let laid = oxc_formatter::format(&allocator, src, SourceType::ts(), options).map_err(|e| mistake(e.message.to_string()))?;
    laid.print().map(|p| p.into_code()).map_err(|e| mistake(format!("fmt can't lay this text out ({e:?}): a mistake in fmt")))
}

/// An operator whose operands a flow reads as written nested: `+`, `*`, `&&` and `||`, whose chain
/// is one variadic node (`a + b + c` one `add`, lower.rs), and `??`, a `fallback` on each.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Op {
    Add,
    Mul,
    And,
    Or,
    Coalesce,
}

fn op_of(e: &js::Expression) -> Option<Op> {
    match e {
        js::Expression::BinaryExpression(b) => match b.operator {
            js::BinaryOperator::Addition => Some(Op::Add),
            js::BinaryOperator::Multiplication => Some(Op::Mul),
            _ => None,
        },
        js::Expression::LogicalExpression(l) => Some(match l.operator {
            js::LogicalOperator::And => Op::And,
            js::LogicalOperator::Or => Op::Or,
            js::LogicalOperator::Coalesce => Op::Coalesce,
        }),
        _ => None,
    }
}

/// A side of an [`Op`] in parentheses that hold the same operator, `(a + b)` of `(a + b) + c`:
/// where its parentheses close, and where the `!` after them is, if one is (`(a + b)! + c`).
#[derive(Debug)]
struct Grouped {
    closes: usize,
    bang: Option<usize>,
}

/// `src`'s grouped sides in order, outside its `js()` bodies.
fn grouped(src: &str) -> Vec<Grouped> {
    #[derive(Default)]
    struct Found(Vec<Grouped>);
    impl Found {
        fn side(&mut self, e: &js::Expression, op: Option<Op>) {
            let Some(op) = op else { return };
            let (paren, bang) = match e {
                js::Expression::TSNonNullExpression(n) => (&n.expression, Some(n.span.end as usize - 1)),
                e => (e, None),
            };
            let js::Expression::ParenthesizedExpression(p) = paren else { return };
            let mut inner = &p.expression;
            while let js::Expression::ParenthesizedExpression(q) = inner {
                inner = &q.expression;
            }
            if op_of(inner) == Some(op) {
                self.0.push(Grouped { closes: p.span.end as usize, bang });
            }
        }
    }
    impl<'a> Visit<'a> for Found {
        fn visit_expression(&mut self, e: &js::Expression<'a>) {
            match e {
                js::Expression::BinaryExpression(b) => {
                    self.side(&b.left, op_of(e));
                    self.side(&b.right, op_of(e));
                }
                js::Expression::LogicalExpression(l) => {
                    self.side(&l.left, op_of(e));
                    self.side(&l.right, op_of(e));
                }
                _ => {}
            }
            walk::walk_expression(self, e);
        }
        fn visit_call_expression(&mut self, c: &js::CallExpression<'a>) {
            match js_function(c) {
                Some(_) => c.arguments.iter().skip(1).for_each(|a| self.visit_argument(a)),
                None => walk::walk_call_expression(self, c),
            }
        }
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, src, SourceType::ts()).parse();
    let mut found = Found::default();
    found.visit_program(&parsed.program);
    found.0
}

/// `src` laid out as Prettier does, but for the parentheses around a side that holds the same
/// operator: `(a + b) + c` and `a && (b && c)` are two `add`s and two `and`s in a flow, where
/// `a + b + c` is one with three inputs, the author saying "two" (docs/LANGUAGE.md §5.6), and
/// `a ?? (b ?? c)` is another graph than `a ?? b ?? c`. Prettier, for whom each pair is one
/// JavaScript, takes the first's out and writes the others as `a && b && c`. So each is laid out
/// with a `!` after it, which keeps it, and the `!` is taken out after; a `!` the text wrote
/// stays. Where the two layouts' sides don't pair up, the plain layout, which fmt's checks then
/// refuse. Not in a `js()` body, laid out as Prettier lays JavaScript out.
fn laid_out_keeping_groups(src: &str) -> Result<String, LowerError> {
    let sides = grouped(src);
    if sides.iter().all(|s| s.bang.is_some()) {
        return laid_out(src);
    }
    let mut marked = src.to_string();
    // From the end of the text, so each place is where it was (an outer side comes first in
    // order but closes after the sides inside it); a space after, so `!` and a `=` next to it
    // don't make `!=`.
    let mut closes: Vec<usize> = sides.iter().filter(|s| s.bang.is_none()).map(|s| s.closes).collect();
    closes.sort_unstable();
    for at in closes.into_iter().rev() {
        marked.insert_str(at, "! ");
    }
    let laid = laid_out(&marked)?;
    let after = grouped(&laid);
    let bangs: Option<Vec<usize>> = (after.len() == sides.len()).then(|| sides.iter().zip(&after).filter(|(s, _)| s.bang.is_none()).map(|(_, a)| a.bang).collect()).flatten();
    let Some(mut bangs) = bangs.filter(|b| b.iter().all(|&at| laid.as_bytes().get(at) == Some(&b'!'))) else {
        return laid_out(src);
    };
    bangs.sort_unstable();
    let mut out = laid;
    for at in bangs.into_iter().rev() {
        out.remove(at);
    }
    Ok(out)
}

/// `src` with its `var`s and `==`s rewritten, outside its `js()` bodies.
fn rewrite(src: &str) -> Result<String, LowerError> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, src, SourceType::ts()).parse();
    if let Some(e) = parsed.diagnostics.errors().next() {
        return Err(mistake(e.message.to_string()));
    }
    let mut writes = Writes::default();
    writes.visit_program(&parsed.program);
    let mut r = Rewrites { src, comments: &parsed.program.comments, writes: &writes.0, edits: Vec::new() };
    r.visit_program(&parsed.program);
    r.edits.sort_by_key(|e| e.0);
    let mut out = src.to_string();
    for (at, len, with) in r.edits.into_iter().rev() {
        out.replace_range(at..at + len, with);
    }
    Ok(out)
}

/// Whether two texts are one program but for layout: the same tree, without places, comments or
/// parentheses, literals by their values (`'a'` is `"a"`), and without the empty statements in a
/// list of statements, which do nothing in JavaScript and which a flow skips (ts.rs). Fmt writes
/// one where a statement begins a block with `(`, `[` or a backtick: `{ (a || b).c() }` is laid
/// out `{ ;(a || b).c() }`, the `;` keeping it from joining a line before it, as Prettier does
/// without semicolons. A statement's own body (`if (x);`, `for (;;);`, a label's) is not a list,
/// and an empty one there still counts.
fn same_program(a: &str, b: &str) -> bool {
    struct Unemptied;
    impl<'a> VisitMut<'a> for Unemptied {
        fn visit_statements(&mut self, list: &mut oxc_allocator::Vec<'a, js::Statement<'a>>) {
            list.retain(|s| !matches!(s, js::Statement::EmptyStatement(_)));
            walk_mut::walk_statements(self, list);
        }
    }
    let options = || ParseOptions { preserve_parens: false, ..ParseOptions::default() };
    let (x, y) = (Allocator::default(), Allocator::default());
    let mut p = Parser::new(&x, a, SourceType::ts()).with_options(options()).parse();
    let mut q = Parser::new(&y, b, SourceType::ts()).with_options(options()).parse();
    if p.diagnostics.errors().next().is_some() || q.diagnostics.errors().next().is_some() {
        return false;
    }
    Unemptied.visit_program(&mut p.program);
    Unemptied.visit_program(&mut q.program);
    p.program.content_eq(&q.program)
}

/// `out` with each `js()` function as `src` wrote it: the two are one program, so their functions
/// pair up in order.
fn with_bodies(out: &str, src: &str) -> String {
    let mut text = out.to_string();
    for (o, s) in functions(out).into_iter().zip(functions(src)).rev() {
        text.replace_range(o, &src[s]);
    }
    text
}

/// Where each `js()` function is in `src`, in order.
fn functions(src: &str) -> Vec<std::ops::Range<usize>> {
    #[derive(Default)]
    struct Found(Vec<std::ops::Range<usize>>);
    impl<'a> Visit<'a> for Found {
        fn visit_call_expression(&mut self, c: &js::CallExpression<'a>) {
            match js_function(c) {
                Some(f) => {
                    self.0.push(f.span.start as usize..f.span.end as usize);
                    c.arguments.iter().skip(1).for_each(|a| self.visit_argument(a));
                }
                None => walk::walk_call_expression(self, c),
            }
        }
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, src, SourceType::ts()).parse();
    let mut found = Found::default();
    found.visit_program(&parsed.program);
    found.0
}

/// The function a `js(function name(…) { … }, …)` call is passed.
fn js_function<'b, 'a>(c: &'b js::CallExpression<'a>) -> Option<&'b js::Function<'a>> {
    let js::Expression::Identifier(callee) = &c.callee else { return None };
    let mut first = c.arguments.first()?.as_expression()?;
    while let js::Expression::ParenthesizedExpression(p) = first {
        first = &p.expression;
    }
    match first {
        js::Expression::FunctionExpression(f) if callee.name == "js" => Some(&**f),
        _ => None,
    }
}

/// The text's comments in order, each as written but for the spaces around its lines, which a
/// layout indents.
fn comments(src: &str) -> Vec<String> {
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, src, SourceType::ts()).parse();
    let trimmed = |c: &str| c.lines().map(str::trim).collect::<Vec<_>>().join("\n");
    parsed.program.comments.iter().map(|c| trimmed(&src[c.span.start as usize..c.span.end as usize])).collect()
}

/// A flow document without where in the text each node was written, which a layout moves.
fn unplaced(doc: &crate::builder::FlowDocument) -> serde_json::Value {
    fn strip(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(m) => {
                if m.get("source").is_some_and(|s| s.get("line").is_some()) {
                    m.remove("source");
                }
                m.values_mut().for_each(strip);
            }
            serde_json::Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    let mut v = serde_json::to_value(doc).unwrap_or_default();
    strip(&mut v);
    v
}

fn mistake(message: String) -> LowerError {
    let at = Pos { line: 1, col: 1 };
    LowerError { span: Span { start: at, end: at }, message }
}

/// The names the text assigns again (`x = …`, `x++`, `({ x } = …)`): a `var` among them is a `let`.
#[derive(Default)]
struct Writes(BTreeSet<String>);

impl<'a> Visit<'a> for Writes {
    fn visit_simple_assignment_target(&mut self, it: &js::SimpleAssignmentTarget<'a>) {
        if let js::SimpleAssignmentTarget::AssignmentTargetIdentifier(id) = it {
            self.0.insert(id.name.to_string());
        }
        walk::walk_simple_assignment_target(self, it);
    }

    fn visit_assignment_target_property_identifier(&mut self, it: &js::AssignmentTargetPropertyIdentifier<'a>) {
        self.0.insert(it.binding.name.to_string());
        walk::walk_assignment_target_property_identifier(self, it);
    }
}

/// The rewrites, as edits to the text: where, how many bytes, and what instead.
struct Rewrites<'s> {
    src: &'s str,
    comments: &'s [oxc_ast::Comment],
    writes: &'s BTreeSet<String>,
    edits: Vec<(usize, usize, &'static str)>,
}

impl Rewrites<'_> {
    /// Where the operator between two operands is: past spaces, parentheses and comments.
    fn operator(&self, from: u32, to: u32) -> Option<usize> {
        let mut at = from;
        while at < to {
            if let Some(c) = self.comments.iter().find(|c| c.span.start == at) {
                at = c.span.end;
                continue;
            }
            let rest = &self.src[at as usize..to as usize];
            if rest.starts_with("==") || rest.starts_with("!=") {
                return Some(at as usize);
            }
            at += rest.chars().next().map_or(1, |c| c.len_utf8() as u32);
        }
        None
    }
}

impl<'a> Visit<'a> for Rewrites<'_> {
    fn visit_call_expression(&mut self, c: &js::CallExpression<'a>) {
        // A `js()` body is JavaScript, where `var` and `==` mean what they do there.
        if js_function(c).is_some() {
            c.arguments.iter().skip(1).for_each(|a| self.visit_argument(a));
            return;
        }
        walk::walk_call_expression(self, c);
    }

    fn visit_variable_declaration(&mut self, v: &js::VariableDeclaration<'a>) {
        if v.kind == js::VariableDeclarationKind::Var && self.src[v.span.start as usize..].starts_with("var") {
            let mut names = Vec::new();
            v.declarations.iter().for_each(|d| bound(&d.id, &mut names));
            let assigned = names.iter().any(|n| self.writes.contains(n));
            let kind = if assigned || v.declarations.iter().any(|d| d.init.is_none()) { "let" } else { "const" };
            self.edits.push((v.span.start as usize, 3, kind));
        }
        walk::walk_variable_declaration(self, v);
    }

    fn visit_binary_expression(&mut self, b: &js::BinaryExpression<'a>) {
        let strict = match b.operator {
            js::BinaryOperator::Equality => Some("==="),
            js::BinaryOperator::Inequality => Some("!=="),
            _ => None,
        };
        if let Some(with) = strict
            && let Some(at) = self.operator(b.left.span().end, b.right.span().start)
        {
            self.edits.push((at, 2, with));
        }
        walk::walk_binary_expression(self, b);
    }
}

/// The names a binding pattern binds.
fn bound(p: &js::BindingPattern, out: &mut Vec<String>) {
    match p {
        js::BindingPattern::BindingIdentifier(id) => out.push(id.name.to_string()),
        js::BindingPattern::ObjectPattern(o) => {
            o.properties.iter().for_each(|p| bound(&p.value, out));
            if let Some(r) = &o.rest {
                bound(&r.argument, out);
            }
        }
        js::BindingPattern::ArrayPattern(a) => {
            a.elements.iter().flatten().for_each(|p| bound(p, out));
            if let Some(r) = &a.rest {
                bound(&r.argument, out);
            }
        }
        js::BindingPattern::AssignmentPattern(a) => bound(&a.left, out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// fmt's own layout of `src`, which must be what it already is.
    fn kept(src: &str) {
        let out = format(src).unwrap_or_else(|e| panic!("{e}\n{src}"));
        assert_eq!(out, src, "fmt changed it");
    }

    fn becomes(src: &str, expected: &str) {
        let out = format(src).unwrap_or_else(|e| panic!("{e}\n{src}"));
        assert_eq!(out, expected);
        assert_eq!(format(&out).unwrap(), out, "fmt is not idempotent on its own output");
    }

    const HEAD: &str = "import { flow, js, respond, route } from \"holon\"\nimport state from \"state\"\n\nflow(\"f\", { deployment: { port: 8000 } })\n";

    /// **Guards:** a statement that begins with `(`, `[`, a backtick, `+`, `-` or `/`, first in a
    /// block or after another statement, in a `js()` body and in a handler: fmt lays it out, fmt
    /// again gives the same text, and what it writes compiles, or fmt answers the refusal the text
    /// itself gets, never "a mistake in fmt". In a `js()` body fmt leaves on disk a `;` before the
    /// one that begins a block with `(`, `[` or a backtick, as Prettier does without semicolons;
    /// in a handler no such statement is one a flow takes (alone it is refused, after a line it
    /// reads as part of that line, as in JavaScript). And the comparison still sees an empty
    /// statement that is a statement's body: `if (x);` is not `if (x) y()`.
    /// **Why:** fmt wrote `{ ;(out[id] = …).push(line) }` for a js() body, and its own check read
    /// the `;` as one more statement: fmt, `holon check` and deploy refused the text as "a mistake
    /// in fmt".
    /// **If it fails:** the row named is one fmt refuses as its own mistake, writes differently a
    /// second time, or writes as a text that doesn't compile.
    #[test]
    fn a_statement_fmt_guards_with_a_semicolon_is_the_same_program() {
        let starts = ["(out.a = out.a || []).push(n)", "[a, b] = [b, a]", "`${s}x`.trim()", "+n", "-n", "/x/.test(s)"];
        let handlers = ["(state.count = 1)", "[state.a, state.b] = [1, 2]", "`a`.trim()", "+state.count", "-state.count", "/x/.test(req.json.s)"];
        let js_body = |st: &str, first: bool| {
            let body = if first { format!("  if (n) {{\n    {st}\n  }}") } else { format!("  b = n\n  {st}") };
            format!("{HEAD}\nconst g = js(function grouped(n, s) {{\n  const out = {{}}\n  let a = 1\n  let b = 2\n{body}\n  return a + b\n}})\n\nroute.post(\"/c\", (req) => g(req.json.n, req.json.s))\n")
        };
        let handler = |st: &str, first: bool| {
            let body = if first { format!("  if (req.json.a) {{\n    {st}\n  }}") } else { format!("  state.n = 2\n  {st}") };
            format!("{HEAD}\nroute.post(\"/c\", (req) => {{\n{body}\n  return 1\n}})\n")
        };
        let mut laid = 0;
        for (place, stmts, text) in [("a js() body", starts, &js_body as &dyn Fn(&str, bool) -> String), ("a handler", handlers, &handler)] {
            for st in stmts {
                for first in [true, false] {
                    let src = text(st, first);
                    let row = format!("{st:?} {} in {place}", if first { "first in a block" } else { "after a statement" });
                    match (ts::compile(&src), format(&src)) {
                        (Ok(_), Ok(out)) => {
                            ts::compile(&out).unwrap_or_else(|e| panic!("{row}: fmt wrote a text that doesn't compile: {e}\n{out}"));
                            assert_eq!(format(&out).unwrap_or_else(|e| panic!("{row}: fmt refuses its own text: {e}\n{out}")), out, "{row}: fmt writes it differently a second time");
                            laid += usize::from(place != "a handler");
                        }
                        (Err(e), Err(f)) => assert_eq!(e.message, f.message, "{row}: fmt answers otherwise than the compile"),
                        (Ok(_), Err(f)) => panic!("{row}: fmt refuses a text that compiles: {f}\n{src}"),
                        (Err(e), Ok(_)) => panic!("{row}: fmt lays out a text that doesn't compile: {e}\n{src}"),
                    }
                }
            }
        }
        // All but `/x/` after a line, which JavaScript reads as a division of that line.
        assert_eq!(laid, 11, "every js() row JavaScript reads is laid out");
        // What fmt leaves on disk for a js() body: the `;`, and fmt keeps it.
        let body = |guard: &str| format!("{HEAD}\nconst g = js(function grouped(n) {{\n  const out = {{}}\n  if (n) {{\n    {guard}(out.a = out.a || []).push(n)\n  }}\n  return out\n}})\n\nroute.post(\"/c\", (req) => g(req.json.n))\n");
        becomes(&body(""), &body(";"));
        // A canvas printed as text keeps each body as written, guard or none.
        assert_eq!(format_keeping_bodies(&body("")).unwrap().0, body(""));
        assert_eq!(format_keeping_bodies(&body(";")).unwrap().0, body(";"));
        // A statement's own body still counts.
        assert!(same_program("function f() {\n  ;g()\n}", "function f() {\n  g()\n}"));
        assert!(!same_program("if (x);", "if (x) y()"));
        assert!(!same_program("if (x);", "if (x) {}"));
        assert!(!same_program("for (;;);", "for (;;) {}"));
        assert!(!same_program("a: ;", "a: {}"));
    }


    /// **Guards:** fmt formats every text that compiles: three operands under two operators, in
    /// each way parentheses group them (a group inside a group too), as a value and as a
    /// condition, with numbers spelled as fmt
    /// rewrites them (`0.10`, `1E3`, `.5`, `5.`). What it writes is the same flow, which fmt checks
    /// before it answers, and fmt keeps it as it is.
    /// **Why:** an ordinary text was refused as "a mistake in fmt": Prettier takes out the
    /// parentheses of `((1 + 1) + 1)`, which in a flow break a chain, and rewrites `0.10` as
    /// `0.1`, which lowered as written (audit R54, R48).
    /// **If it fails:** the text named is one fmt can't write as the same flow, or one it writes
    /// differently a second time.
    #[test]
    fn fmt_formats_every_text_that_compiles() {
        let ops = ["+", "*", "-", "&&", "||", "??", "<", "==="];
        let values = ["req.json.a", "0.10", "req.json.b", "1E3", ".5", "1_000", "5.", "req.json.c", "1.50e+2", "0x10"];
        let mut value = values.iter().cycle();
        let mut compiled = 0;
        for (i, a) in ops.iter().enumerate() {
            for (j, b) in ops.iter().enumerate() {
                for shape in 0..7 {
                    let (x, y, z) = (value.next().unwrap(), value.next().unwrap(), value.next().unwrap());
                    let e = match shape {
                        0 => format!("{x} {a} {y} {b} {z}"),
                        1 => format!("({x} {a} {y}) {b} {z}"),
                        2 => format!("{x} {a} ({y} {b} {z})"),
                        3 => format!("(({x} {a} {y}) {b} {z})"),
                        4 => format!("({x} {a} (({y}) {b} {z}))"),
                        // A side in parentheses inside another.
                        5 => format!("(({x} {a} {y}) {a} {z}) {b} {x}"),
                        _ => format!("{x} {b} ({y} {a} ({z} {a} {x}))"),
                    };
                    let body = if (i + j) % 2 == 0 { format!("  const n = {e}\n  return n") } else { format!("  if ({e}) {{\n    state.count = 1\n  }}\n  return \"ok\"") };
                    let src = format!("{HEAD}\nroute.post(\"/c\", (req) => {{\n{body}\n}})\n");
                    if ts::compile(&src).is_err() {
                        continue;
                    }
                    compiled += 1;
                    let out = format(&src).unwrap_or_else(|e| panic!("{e}\n{src}"));
                    assert_eq!(format(&out).unwrap_or_else(|e| panic!("fmt again: {e}\n{out}")), out, "fmt is not idempotent on its own output");
                }
            }
        }
        assert!(compiled > 150, "only {compiled} of the texts compiled: the sweep reads too few");
    }

    /// **Guards:** fmt keeps the parentheses that break a chain, `(a + b) + c`, two `add`s in a
    /// flow where `a + b + c` is one with three inputs, which Prettier would take out; in a `js()`
    /// body, JavaScript, it takes them out as Prettier does.
    /// **Why:** without them the text lowered to other units, and fmt refused it (audit R54).
    /// **If it fails:** fmt took out parentheses the author wrote to say "two", put them where
    /// none were, or kept them in a `js()` body.
    #[test]
    fn parentheses_that_break_a_chain_stay() {
        let route = |body: &str| format!("{HEAD}\nroute.post(\"/c\", (req) => {{\n{body}\n}})\n");
        kept(&route("  const n = (req.json.a + 1) + 2\n  return n"));
        kept(&route("  return ((req.json.a * 2) * 3) * 4"));
        kept(&route("  return req.json.a + (req.json.b + 1)"));
        kept(&route("  return req.json.a && (req.json.b && req.json.c)"));
        kept(&route("  return req.json.a ?? (req.json.b ?? 0)"));
        kept(&route("  return (req.json.a + 1)! + 2"));
        kept(&route("  return ((req.json.a + 1)! + 2) + 3"));
        kept(&route("  if ((req.json.a && req.json.b) && req.json.c) {\n    state.count = 1\n  }\n  return (req.json.a || req.json.b) || req.json.c"));
        becomes(&route("  const n = ((1 + 1) + 1)\n  return n"), &route("  const n = (1 + 1) + 1\n  return n"));
        becomes(&route("  return (req.json.a * 2) + 1"), &route("  return req.json.a * 2 + 1"));
        becomes(&route("  return req.json.a+(req.json.b+1)===2"), &route("  return req.json.a + (req.json.b + 1) === 2"));
        becomes(
            &format!("{HEAD}\nconst total = js(function sum(a, b, c) {{\n  return (a + b) + c\n}})\n\nroute.post(\"/c\", (req) => total((req.json.a + 1) + 2, 2, 3))\n"),
            &format!("{HEAD}\nconst total = js(function sum(a, b, c) {{\n  return a + b + c\n}})\n\nroute.post(\"/c\", (req) => total((req.json.a + 1) + 2, 2, 3))\n"),
        );
    }

    /// A flow written any which way, every construct a handler holds, as fmt lays it out: quotes,
    /// spaces, `;` and blank lines made canonical (one blank line kept where the text had any),
    /// `var` and `==` rewritten but kept in a `js()` body, which is laid out like the rest and keeps
    /// a `#` in it (a colour, a private field) and its comments; every comment where it was (one
    /// inside an expression laid out with it); a long call hugging its last object, a long chain
    /// broken one call to a line after its head (the reads before the first call,
    /// `req.query.title`), a short one kept; a handler's options after its function breaking its
    /// arguments one to a line; an object the text broke kept broken, and a key's quotes kept.
    /// `HOLON_BLESS=1` writes the layout again, for a change to fmt's.
    #[test]
    fn a_flow_written_any_which_way() {
        let messy = include_str!("../../tests/fmt/messy.holon.ts");
        if std::env::var_os("HOLON_BLESS").is_some() {
            let laid = format(messy).unwrap_or_else(|e| panic!("{e}"));
            std::fs::write(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fmt/messy.laid.holon.ts"), laid).unwrap();
        }
        becomes(messy, include_str!("../../tests/fmt/messy.laid.holon.ts"));
    }
}

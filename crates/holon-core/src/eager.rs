//! The evaluator as it was before lazy choices (docs/L4s/lazy-choices-L4.md): every child
//! evaluated, in one topological pass, with no one to answer a request, a read or a waiting
//! point. Kept only as the oracle the lazy evaluator is checked against: for every unit and
//! input, [`crate::eval`] must give what [`eval_eager`] gives. Not for running flows.

use crate::eval::topo_order;
use crate::hash::parse_hash;
use crate::value_hash::{nests_within, MAX_VALUE_DEPTH};
use crate::{primitives, Edge, Hash, Param, Resolver, Unit, UnitBody, Value, BOUNDARY, VARIADIC};
use std::collections::BTreeMap;

/// Every output of `unit` on `inputs`, evaluating every node.
pub fn eval_eager(unit: &Unit, inputs: &[Option<Value>], resolver: &impl Resolver) -> Vec<Option<Value>> {
    // A `json_parse` with a reviver keeps it, for a function that does something (`json`).
    let inputs = if crate::takes_trigger(unit) && inputs.len() == unit.inputs.len() && !reviver(unit) { &inputs[..inputs.len() - 1] } else { inputs };
    match &unit.body {
        // A higher-order leaf placed with an output `did`: what its function's applications made
        // at their Effect outputs, in order, up to and with the first that fails (eval.rs's
        // `Did`). Each such leaf keeps its own, so a list inside a function keeps what its own
        // function makes.
        UnitBody::Primitive { name } if crate::PASSES_EXTRA.contains(&name.as_str()) => {
            let did_at = unit.outputs.iter().position(|p| p.name == crate::DID);
            // Its function's first failure, where it is placed with `failed` (eval.rs's `Did`); a
            // `json_parse`'s own (a text that isn't JSON) first, and a JSON leaf whose function
            // failed makes no value (eval.rs's `json_out`).
            let failed_at = unit.outputs.iter().position(|p| p.name == crate::FAILED);
            MADE.with(|m| m.borrow_mut().push((did_at.is_some() || failed_at.is_some()).then(Made::default)));
            let answer = primitive(name, unit, inputs, resolver);
            let made = MADE.with(|m| m.borrow_mut().pop()).flatten();
            let mut outs = failing(name, unit, inputs, answer);
            if let Some(mut made) = made {
                if let Some(at) = failed_at {
                    match made.failure.take() {
                        Some(f) if name.starts_with("json_") => {
                            outs[at] = Some(f);
                            outs[0] = None;
                        }
                        Some(f) => outs[at] = Some(f),
                        None if name == "json_parse" => {}
                        None => outs[at] = None,
                    }
                }
                if let Some(at) = did_at {
                    outs[at] = (!made.items.is_empty()).then_some(Value::List(made.items));
                }
            }
            outs
        }
        UnitBody::Primitive { name } => failing(name, unit, inputs, primitive(name, unit, inputs, resolver)),
        UnitBody::Composite { children, edges } => composite(children, edges, unit.outputs.len(), inputs, resolver),
        UnitBody::Module { bytes } => crate::eval::run_module_outputs(bytes, unit, inputs, resolver, &mut crate::NoObserver).0,
    }
}

/// A leaf's outputs for its value `answer`: one for each it declares, and for a leaf that can fail
/// ([`crate::CAN_FAIL`]) its failure on its `failed` output where it failed, as eval.rs gives it:
/// a pure one's by its own rule ([`crate::Failing`]), on what it was handed and gave; a
/// `json_parse` with a reviver by what its text parses to, whatever its function gives. A call, or
/// a read of the host's, is answered by nobody here, so it never fails.
fn failing(name: &str, unit: &Unit, inputs: &[Option<Value>], answer: Option<Value>) -> Vec<Option<Value>> {
    let mut outs = vec![None; unit.outputs.len().max(1)];
    // A throw, reached, fails with what it was handed (eval.rs's `Body::Fail`).
    if name == "fail" {
        if let Some(at) = crate::catalog::failed_output(unit) {
            outs[at] = Some(crate::thrown(inputs.first().and_then(Option::as_ref)));
        }
        return outs;
    }
    if let (Some(at), Some(rule)) = (crate::catalog::failed_output(unit), crate::failing(name)) {
        // A reviver's parse is handed its trigger too, last; reached, as here (held otherwise).
        let given = if reviver(unit) && inputs.len() == unit.inputs.len() && crate::takes_trigger(unit) { &inputs[..inputs.len() - 1] } else { inputs };
        let given: Vec<Option<&Value>> = given.iter().map(Option::as_ref).collect();
        outs[at] = match reviver(unit) {
            false => rule.failure(&unit.params, &given, answer.as_ref()),
            true if given.iter().any(Option::is_none) => rule.failure(&unit.params, &given, None),
            // Its text, parsed: a text that isn't JSON gives nothing, its failure; what isn't a
            // text gives nothing and doesn't fail (eval.rs's `eval_json`).
            true => match given.first() {
                Some(Some(Value::Text(t))) => rule.failure(&unit.params, &given, crate::json::parse(t).as_ref()),
                _ => None,
            },
        };
    }
    outs[0] = answer;
    outs
}

/// Whether `unit` is a `json_parse` with a reviver.
fn reviver(unit: &Unit) -> bool {
    matches!(&unit.body, UnitBody::Primitive { name } if name == "json_parse") && unit.params.iter().any(|p| p.name() == "fn" && p.value().is_some_and(|f| !f.is_empty()))
}

fn primitive(name: &str, unit: &Unit, inputs: &[Option<Value>], resolver: &impl Resolver) -> Option<Value> {
    match name {
        "map" => map(inputs, &unit.params, resolver),
        "fold" => fold(inputs, &unit.params, resolver),
        "any" | "all" | "filter" | "find" | "find_index" | "find_last" | "find_last_index" => test(name, inputs, &unit.params, resolver),
        "sort_by" => sort_by(inputs, &unit.params, resolver),
        "group_by" => group_by(inputs, &unit.params, resolver),
        "json_parse" | "json_stringify" if unit.params.iter().any(|p| p.name() == "fn" && p.value().is_some_and(|f| !f.is_empty())) => json(name, inputs, unit, resolver),
        // The leaves that ask the host: nobody answers here.
        _ if crate::ASKS_HOST.contains(&name) => None,
        _ if crate::SOURCED.contains(&name) => crate::sourced_value(unit, resolver.sourced(unit)),
        "coalesce" => inputs.iter().flatten().next().cloned(),
        // JavaScript's `&&` and `||`: in order, to the input that decides (one that counts as false
        // for `and`, as true for `or`) or the last, passed on whatever its kind: what follows it
        // may be absent. An absent one counts as false: it decides an `and`, absent.
        "and" | "or" => {
            let decides = name == "or";
            for (p, v) in inputs.iter().enumerate() {
                let last = p + 1 == inputs.len();
                match v {
                    None if !decides || last => return None,
                    Some(x) if crate::lists::truthy(x) == decides || last => return Some(x.clone()),
                    None | Some(_) => {}
                }
            }
            None
        }
        _ => {
            if VARIADIC.contains(&name) && inputs.iter().any(Option::is_none) {
                return None;
            }
            let present: Vec<&Value> = inputs.iter().flatten().collect();
            primitives::compute(name, &present, &unit.params)
        }
    }
}

fn composite(children: &[Hash], edges: &[Edge], n_outputs: usize, inputs: &[Option<Value>], resolver: &impl Resolver) -> Vec<Option<Value>> {
    let n = children.len();
    let mut resolved: Vec<&Unit> = Vec::with_capacity(n);
    for h in children {
        match resolver.resolve(h) {
            Some(u) => resolved.push(u),
            None => return vec![None; n_outputs],
        }
    }
    let mut incoming: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
    for e in edges {
        incoming.insert((e.to_child, e.to_port), (e.from_child, e.from_port));
    }
    let Some(order) = topo_order(n, edges) else { return vec![None; n_outputs] };
    let mut scratch: Vec<Vec<Option<Value>>> = vec![Vec::new(); n];
    let output_of = |scratch: &[Vec<Option<Value>>], fc: u32, fp: u32| scratch.get(fc as usize).and_then(|o| o.get(fp as usize)).cloned().flatten();
    for ci in order {
        let child = resolved[ci];
        let k = child.inputs.len();
        let gathered: Vec<Option<Value>> = (0..k)
            .map(|p| match incoming.get(&(ci as u32, p as u32)) {
                Some(&(BOUNDARY, fp)) => inputs.get(fp as usize).cloned().flatten(),
                Some(&(fc, fp)) => output_of(&scratch, fc, fp),
                None => None,
            })
            .collect();
        // Held back as the evaluator holds it (`eval::held`, the one rule).
        let holds_back = matches!(&child.body, UnitBody::Primitive { name } if crate::eval::holds_back(name));
        let held = crate::eval::held(holds_back, child.inputs.iter().map(|p| p.name.as_str()), |p| incoming.contains_key(&(ci as u32, p as u32)), |p| gathered[p].is_some());
        scratch[ci] = if held { vec![None; child.outputs.len()] } else { eval_eager(child, &gathered, resolver) };
    }
    (0..n_outputs as u32)
        .map(|op| match incoming.get(&(BOUNDARY, op)) {
            Some(&(BOUNDARY, fp)) => inputs.get(fp as usize).cloned().flatten(),
            Some(&(fc, fp)) => output_of(&scratch, fc, fp),
            None => None,
        })
        .collect()
}

/// What a higher-order leaf placed with `did` keeps of its function's applications.
#[derive(Default)]
struct Made {
    items: Vec<Value>,
    /// Whether an application failed: what those after it make isn't kept, as eval.rs applies
    /// none after it.
    stopped: bool,
    /// The first failure an application gave at its function's `failed` output, naming its item
    /// where the leaf applies its function to each item of a list (eval.rs's `Did::failed`).
    failure: Option<Value>,
}

thread_local! {
    /// One entry per higher-order leaf being evaluated, innermost last: what it keeps, or none
    /// where it is placed without `did`.
    static MADE: std::cell::RefCell<Vec<Option<Made>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The function a `map`/`fold` applies, applied to the item at `place` in the list (none for a
/// comparator, a reviver or a replacer, given no one item): its one output; or, where the leaf
/// hands out what it makes, its first, its Effect outputs after it kept in order.
fn apply(unit: &Unit, args: &[Option<Value>], resolver: &impl Resolver, place: Option<usize>) -> Option<Value> {
    let mut outs = eval_eager(unit, args, resolver);
    let ports: Vec<usize> = unit.outputs.iter().enumerate().skip(1).filter(|(_, p)| p.ty == crate::Type::Effect).map(|(i, _)| i).collect();
    // A function that can fail: its failure taken, the first kept, nothing made after it.
    let failed_at = unit.outputs.iter().position(|p| p.name == crate::FAILED);
    let failed = failed_at.and_then(|at| outs.get_mut(at).and_then(Option::take));
    let kept = MADE.with(|m| {
        let mut m = m.borrow_mut();
        let Some(Some(made)) = m.last_mut() else { return false };
        let failed_here = failed.is_some() && !made.stopped;
        if let Some(f) = failed
            && made.failure.is_none()
        {
            made.failure = Some(match place {
                Some(place) => crate::failed_at_item(f, place),
                None => f,
            });
        }
        if ports.is_empty() {
            made.stopped |= failed_here;
            return failed_at.is_some();
        }
        if !made.stopped {
            made.items.extend(ports.iter().filter_map(|&p| outs.get_mut(p).and_then(Option::take)));
            made.stopped = failed_here;
        }
        true
    });
    // A function that does something (it takes a trigger) answers at its first output, the others
    // its calls' answers (eval.rs's `at_answer`).
    if kept || unit.inputs.last().is_some_and(|p| p.name == crate::TRIGGER) {
        return outs.into_iter().next().flatten();
    }
    if outs.len() == 1 { outs.pop().unwrap() } else { None }
}

fn function<'r>(params: &[Param], resolver: &'r impl Resolver) -> Option<&'r Unit> {
    let hex = params.iter().find(|p| p.name() == "fn").and_then(|p| p.value())?;
    resolver.resolve(&parse_hash(hex)?)
}

fn map(inputs: &[Option<Value>], params: &[Param], resolver: &impl Resolver) -> Option<Value> {
    let Some(Some(Value::List(xs))) = inputs.first() else { return None };
    let extra = &inputs[1..];
    if extra.iter().any(Option::is_none) {
        return None;
    }
    let unit = function(params, resolver)?;
    let out: Vec<Option<Value>> = xs.iter().enumerate().map(|(k, x)| apply(unit, &[&[Some(x.clone())][..], extra].concat(), resolver, Some(k))).collect();
    // Each result a level down, as eval.rs's `map` puts it.
    let out = out.into_iter().map(|v| v.filter(|v| nests_within(v, MAX_VALUE_DEPTH - 1)));
    out.collect::<Option<Vec<Value>>>().map(Value::List)
}

fn fold(inputs: &[Option<Value>], params: &[Param], resolver: &impl Resolver) -> Option<Value> {
    let Some(Some(init)) = inputs.first() else { return None };
    let Some(Some(Value::List(xs))) = inputs.get(1) else { return None };
    let extra = inputs.get(2..).unwrap_or_default();
    if extra.iter().any(Option::is_none) {
        return None;
    }
    let unit = function(params, resolver)?;
    let mut acc = init.clone();
    // A fold names no item: the list it walks isn't always the one written (eval.rs's
    // `Asks::names`).
    for x in xs {
        acc = apply(unit, &[&[Some(acc), Some(x.clone())][..], extra].concat(), resolver, None)?;
    }
    Some(acc)
}

/// The function's answer for the item at `place`, read as JavaScript's ToBoolean; none when it
/// gives none.
fn passes(unit: &Unit, place: usize, x: &Value, extra: &[Option<Value>], resolver: &impl Resolver) -> Option<bool> {
    apply(unit, &[&[Some(x.clone())][..], extra].concat(), resolver, Some(place)).map(|v| crate::lists::truthy(&v))
}

/// `any`, `all`, `filter` and the `find` family, each stopping where it decides.
fn test(name: &str, inputs: &[Option<Value>], params: &[Param], resolver: &impl Resolver) -> Option<Value> {
    let Some(Some(Value::List(xs))) = inputs.first() else { return None };
    let extra = &inputs[1..];
    if extra.iter().any(Option::is_none) {
        return None;
    }
    let unit = function(params, resolver)?;
    let pass = |k: usize, x: &Value| passes(unit, k, x, extra, resolver);
    Some(match name {
        "filter" => {
            // Every item applied, as eval.rs's `filter` applies them past one that gives nothing.
            let answers: Vec<Option<bool>> = xs.iter().enumerate().map(|(k, x)| pass(k, x)).collect();
            let answers: Vec<bool> = answers.into_iter().collect::<Option<_>>()?;
            Value::List(xs.iter().zip(answers).filter(|(_, keep)| *keep).map(|(x, _)| x.clone()).collect())
        }
        "any" | "all" => {
            let decides = name == "any";
            for (k, x) in xs.iter().enumerate() {
                if pass(k, x)? == decides {
                    return Some(Value::Boolean(decides));
                }
            }
            Value::Boolean(!decides)
        }
        _ => {
            let backward = matches!(name, "find_last" | "find_last_index");
            let positions: Vec<usize> = if backward { (0..xs.len()).rev().collect() } else { (0..xs.len()).collect() };
            for k in positions {
                if pass(k, &xs[k])? {
                    return Some(if matches!(name, "find" | "find_last") { xs[k].clone() } else { Value::Number(k as f64) });
                }
            }
            if matches!(name, "find" | "find_last") {
                return None;
            }
            Value::Number(-1.0)
        }
    })
}

/// `sort_by`, through the same pinned merge sort.
fn sort_by(inputs: &[Option<Value>], params: &[Param], resolver: &impl Resolver) -> Option<Value> {
    let Some(Some(Value::List(xs))) = inputs.first() else { return None };
    let extra = &inputs[1..];
    if extra.iter().any(Option::is_none) {
        return None;
    }
    let unit = function(params, resolver)?;
    let order = crate::lists::merge_sort(xs.len(), |a, b| match apply(unit, &[&[Some(xs[a].clone()), Some(xs[b].clone())][..], extra].concat(), resolver, None) {
        Some(Value::Number(n)) => Ok(n > 0.0),
        _ => Err(()),
    })
    .ok()?;
    Some(Value::List(order.into_iter().map(|k| xs[k].clone()).collect()))
}

/// `group_by`: every item's key, then the groups, each item a level down.
fn group_by(inputs: &[Option<Value>], params: &[Param], resolver: &impl Resolver) -> Option<Value> {
    let Some(Some(list @ Value::List(xs))) = inputs.first() else { return None };
    if !nests_within(list, MAX_VALUE_DEPTH - 1) {
        return None;
    }
    let extra = &inputs[1..];
    if extra.iter().any(Option::is_none) {
        return None;
    }
    let unit = function(params, resolver)?;
    // Every item applied, as eval.rs's `group_by` applies them past one that gives nothing.
    let keys: Vec<Option<Value>> = xs.iter().enumerate().map(|(k, x)| apply(unit, &[&[Some(x.clone())][..], extra].concat(), resolver, Some(k))).collect();
    let keys: Vec<Value> = keys.into_iter().collect::<Option<_>>()?;
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (x, key) in xs.iter().zip(keys) {
        let Value::Text(key) = key else { return None };
        groups.entry(key).or_default().push(x.clone());
    }
    Some(Value::Record(groups.into_iter().map(|(k, xs)| (k, Value::List(xs))).collect()))
}

/// `json_parse` with a reviver, `json_stringify` with a replacer: the same walks, each application
/// the function of the key and the value.
fn json(name: &str, inputs: &[Option<Value>], leaf: &Unit, resolver: &impl Resolver) -> Option<Value> {
    let params = &leaf.params[..];
    let Some(Some(first)) = inputs.first() else { return None };
    let unit = function(params, resolver)?;
    // A parse's trigger, its reach last, is handed on only to a function that takes one.
    let reached = name == "json_parse" && leaf.inputs.last().is_some_and(|p| p.name == crate::TRIGGER) && inputs.len() == leaf.inputs.len();
    let reach = reached && unit.inputs.last().is_none_or(|p| p.name != crate::TRIGGER);
    let extra = if reach { &inputs[1..inputs.len() - 1] } else { &inputs[1..] };
    if extra.iter().any(Option::is_none) {
        return None;
    }
    let param = |k: &str| params.iter().find(|p| p.name() == k).and_then(|p| p.value()).unwrap_or("");
    let mut answer = |key: &str, value: &Value| Ok::<_, ()>(apply(unit, &[&[Some(Value::Text(key.to_string())), Some(value.clone())][..], extra].concat(), resolver, None));
    if name == "json_parse" {
        let Value::Text(text) = first else { return None };
        return crate::json::revive(crate::json::parse(text)?, &mut answer).ok()?.filter(|v| nests_within(v, MAX_VALUE_DEPTH));
    }
    if !param("keys").is_empty() {
        return None;
    }
    let replaced = crate::json::replace(first, &mut answer).ok()??;
    crate::json::stringify_laid_out(&replaced, &crate::json::Layout { gap: crate::json::gap(param("indent")), keys: None }).map(Value::Text)
}

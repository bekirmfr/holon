// A module call that runs and can't give its value gives its failure (S2 step 5).
//
// **Marks:** docs/engineering/components/holon-module.md#2
//
// **Guards:** every way the engine ends a call without an answer (its own fuel, its memory, a
// trap, an answer that isn't a list of values, one holding an effect, a module it won't run, a
// budget that doesn't read) gives, on a module placed with `failed` last, `{name: "Error",
// message}` whose message is the call's fixed words, the kind, and the engine's own account; an
// answer gives its value and no failure. Every kind the engine names is one `MODULE_KINDS` lists,
// and every kind listed but the js body's own (`threw`, built by the `js()` call) is made here.
//
// **If it fails:** the row names the ending: `RunError::kind` names it another kind, or
// `run_module_outputs` gives the failure on one ending and not another.

use holon_core::{eval, MapResolver, Param, Port, Type, Unit, UnitBody, Value, CALL_PARAM, FAILED, MODULE_KINDS, TRIGGER};
use holon_module::WithEngine;

/// A module whose `run` is `body` (its params `$ptr $len`, its answer an i64), with one page.
fn module(body: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module
        (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 1024)
        (func (export "run") (param $ptr i32) (param $len i32) (result i64) {body}))"#
    ))
    .unwrap()
}

/// `run` answers its own input.
const ECHO: &str = "(i64.or (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32)) (i64.extend_i32_u (local.get $len)))";

/// `bytes` placed with one input, a trigger, its answer and `failed`, under `params`.
fn placed(bytes: Vec<u8>, params: &[(&str, &str)]) -> Unit {
    let any = |name: &str| Port { name: name.into(), ty: Type::Any };
    Unit {
        body: UnitBody::Module { bytes },
        params: params.iter().map(|(k, v)| Param::frozen(*k, *v)).collect(),
        inputs: vec![any("x"), any(TRIGGER)],
        outputs: vec![any("out"), any(FAILED)],
    }
}

fn message(v: &Option<Value>) -> Option<String> {
    match v {
        Some(Value::Record(r)) if r.get("name") == Some(&Value::Text("Error".into())) => match r.get("message") {
            Some(Value::Text(m)) => Some(m.clone()),
            _ => None,
        },
        _ => None,
    }
}

#[test]
fn a_module_call_that_gives_no_answer_gives_its_failure_of_each_kind() {
    let n = Value::Number(1.0);
    let effect = Value::Effect { sink: "store_write:balance".into(), payload: Box::new(n.clone()) };
    let import = wat::parse_str(r#"(module (import "env" "now" (func (result i64))) (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 0)
        (func (export "run") (param i32 i32) (result i64) i64.const 0))"#)
    .unwrap();
    // (what, unit, its input, the message's start; none for an answer)
    let rows: Vec<(&str, Unit, Value, Option<&str>)> = vec![
        ("an answer", placed(module(ECHO), &[]), n.clone(), None),
        ("its own fuel", placed(module("(loop (br 0)) (i64.const 0)"), &[("fuel", "10000")]), n.clone(), Some("the module call failed (fuel): out of fuel (10000 instructions)")),
        ("its own fuel, a js call", placed(module("(loop (br 0)) (i64.const 0)"), &[("fuel", "10000"), (CALL_PARAM, "js")]), n.clone(), Some("the js call failed (fuel): out of fuel (10000 instructions)")),
        (
            "its memory",
            placed(module("(drop (memory.grow (i32.const 1000))) (i64.const 0)"), &[("fuel", "1000000"), ("memory", "1048576")]),
            n.clone(),
            Some("the module call failed (memory): out of memory (1048576 bytes)"),
        ),
        ("a trap", placed(module("unreachable"), &[]), n.clone(), Some("the module call failed (trap): the module trapped: ")),
        ("an answer past its memory", placed(module("i64.const 0xffffffff"), &[]), n.clone(), Some("the module call failed (answer): the module's answer isn't a list of values: ")),
        ("an answer holding an effect", placed(module(ECHO), &[]), effect, Some("the module call failed (effect): its answer holds an effect")),
        ("a module it won't run", placed(import, &[]), n.clone(), Some("the module call failed (refused): ")),
        ("a budget that doesn't read", placed(module(ECHO), &[("fuel", "0")]), n.clone(), Some("the module call failed (refused): the module's fuel must be a positive whole number")),
    ];
    let store = MapResolver::new();
    let with = WithEngine::new(&store, holon_module::shared());
    let mut made = Vec::new();
    for (what, unit, input, said) in rows {
        let outs = eval(&unit, &[Some(input.clone()), Some(Value::Boolean(true))], &with).into_vec();
        match said {
            None => assert_eq!(outs, vec![Some(input), None], "{what}"),
            Some(start) => {
                assert!(outs[0].is_none(), "{what}: a value besides its failure: {outs:?}");
                let m = message(&outs[1]).unwrap_or_else(|| panic!("{what}: no failure: {outs:?}"));
                assert!(m.starts_with(start), "{what}: {m}");
                made.push(m.split_once('(').and_then(|(_, k)| k.split_once(')')).map(|(k, _)| k.to_string()).unwrap());
            }
        }
    }
    let listed: Vec<&str> = MODULE_KINDS.iter().map(|(k, _)| *k).collect();
    for kind in &made {
        assert!(listed.contains(&kind.as_str()), "{kind} isn't in MODULE_KINDS");
    }
    for kind in listed.iter().filter(|k| **k != "threw") {
        assert!(made.iter().any(|m| m == kind), "no row makes a failure of kind {kind}");
    }
}

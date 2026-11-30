//! Each kind of step's shape: what [`crate::validate`] holds a step of that kind to, written as a
//! line of text with a short fingerprint, for every leaf of the catalog. Two builds whose catalog
//! gives every leaf the same shape print the same lines; a change to a leaf that `validate` would
//! refuse a step built before it for changes that leaf's line.
//!
//! What a leaf's shape holds is what `validate`'s per-leaf check reads (validate.rs
//! `leaf_port_mistakes`, `family_mistakes`, and the sink rule of a composite's wiring), from the
//! same sources it reads them from: its catalog entry's inputs and outputs, by name and type
//! ([`crate::interface_of`]); whether it takes more inputs ([`crate::VARIADIC`]) and hands extras
//! on ([`crate::PASSES_EXTRA`]); whether its ports take a literal's type ([`LITERAL_TYPED`]);
//! whether it is a sink ([`SINKS`]); and each family parameter's values ([`crate::FAMILIES`]).
//!
//! What it doesn't hold: the rules `validate` applies to every step alike (how types fit, a
//! composite's wiring, a module's sections, how an added input is named). A change to one of those
//! changes no line here, though it may refuse steps built before it.

use crate::{Type, Unit};

/// The leaves whose ports take the type their frozen `type` names (validate.rs, `literal_type`).
pub const LITERAL_TYPED: &[&str] = &["const", "default"];

/// The leaves whose payload is data, never an effect: an `Effect`-typed value isn't wired into one
/// but at its trigger (validate.rs).
pub const SINKS: &[&str] = &["egress", "store_write", "http_request", "http_stream", "flow_call", "flow_start", "collection_put", "channel_send", "mail_send", "queue_send", "log"];

/// The format of [`step_shapes`]' lines, said on its first line: changed when what a line holds
/// changes, so two lists of different formats aren't compared line by line.
pub const SHAPES_FORMAT: u32 = 1;

/// A type as a shape writes it: `Number`, `List<Text>`, `Product<Number,Text>`.
fn type_text(ty: &Type) -> String {
    let all = |ts: &[Type]| ts.iter().map(type_text).collect::<Vec<_>>().join(",");
    match ty {
        Type::Number => "Number".into(),
        Type::Boolean => "Boolean".into(),
        Type::Text => "Text".into(),
        Type::List(t) => format!("List<{}>", type_text(t)),
        Type::Product(ts) => format!("Product<{}>", all(ts)),
        Type::Sum(ts) => format!("Sum<{}>", all(ts)),
        Type::Effect => "Effect".into(),
        Type::Any => "Any".into(),
        Type::Record => "Record".into(),
        Type::Bytes => "Bytes".into(),
    }
}

/// Leaf `name`'s shape, `entry` being its catalog entry and `families` each family parameter of
/// the catalog with its values: what [`crate::validate`] holds a step of it to.
pub(crate) fn shape_text(name: &str, entry: &Unit, families: &[(&str, &str, &[&str])]) -> String {
    let ports = |ps: &[crate::Port]| ps.iter().map(|p| format!("{}:{}", p.name, type_text(&p.ty))).collect::<Vec<_>>().join(",");
    let mut shape = format!("in({}) out({})", ports(&entry.inputs), ports(&entry.outputs));
    for (flag, on) in [("variadic", crate::VARIADIC.contains(&name)), ("passes-extra", crate::PASSES_EXTRA.contains(&name)), ("literal-typed", LITERAL_TYPED.contains(&name)), ("sink", SINKS.contains(&name))] {
        if on {
            shape.push(' ');
            shape.push_str(flag);
        }
    }
    for (_, param, values) in families.iter().filter(|(leaf, ..)| *leaf == name) {
        shape.push_str(&format!(" {param}={}", values.join("|")));
    }
    shape
}

/// A shape's fingerprint: the first 16 hex digits of its BLAKE3 hash.
pub fn shape_fingerprint(shape: &str) -> String {
    crate::hex(&blake3::hash(shape.as_bytes()).as_bytes()[..8])
}

/// Leaf `name`'s shape as this build's catalog gives it, none for a name that is no leaf.
pub fn step_shape(name: &str) -> Option<String> {
    crate::interface_of(name).map(|entry| shape_text(name, &entry, crate::FAMILIES))
}

/// Every leaf's shape, one line each, sorted by name: `name fingerprint shape`, after a first line
/// naming the format (`holon-step-shapes 1`).
pub fn step_shapes() -> String {
    let mut names: Vec<&str> = crate::GENESIS.to_vec();
    names.sort_unstable();
    names.dedup();
    let mut out = format!("holon-step-shapes {SHAPES_FORMAT}\n");
    for name in names {
        let Some(shape) = step_shape(name) else { continue };
        out.push_str(&format!("{name} {} {shape}\n", shape_fingerprint(&shape)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{interface_of, next_port_name, validate, MapResolver, Param, Port, GENESIS};

    /// The steps of leaf `name` a build before a change to its entry could have made, each that
    /// change: every input and output renamed, retyped, left out; one more input and output.
    fn variants(entry: &Unit) -> Vec<(String, Unit)> {
        let mut out = Vec::new();
        for outputs in [false, true] {
            let ports = |u: &Unit| if outputs { u.outputs.clone() } else { u.inputs.clone() };
            let with = |ps: Vec<Port>| {
                let mut u = entry.clone();
                if outputs {
                    u.outputs = ps;
                } else {
                    u.inputs = ps;
                }
                u
            };
            let which = if outputs { "output" } else { "input" };
            let have = ports(entry);
            for i in 0..have.len() {
                let mut renamed = have.clone();
                renamed[i].name = format!("{}_was", renamed[i].name);
                out.push((format!("{which} {i} renamed"), with(renamed)));
                for ty in [Type::Number, Type::Text, Type::Bytes, Type::Record, Type::Any, Type::Effect, Type::list_any()] {
                    if ty != have[i].ty {
                        let mut retyped = have.clone();
                        retyped[i].ty = ty.clone();
                        out.push((format!("{which} {i} typed {}", type_text(&ty)), with(retyped)));
                    }
                }
                let mut left = have.clone();
                left.remove(i);
                out.push((format!("{which} {i} left out"), with(left)));
            }
            let mut more = have.clone();
            let names: Vec<&str> = have.iter().map(|p| p.name.as_str()).collect();
            more.push(Port { name: next_port_name(&names), ty: have.first().map_or(Type::Any, |p| p.ty.clone()) });
            out.push((format!("one more {which}"), with(more)));
        }
        out
    }

    /// **Guards:** a step of any leaf that [`validate`] refuses, made as a build with another entry
    /// for that leaf would have made it (each port renamed, retyped, left out, one more), is one
    /// whose leaf's shape that other build prints otherwise: so a change to a leaf's entry that
    /// would pause a flow using it shows in that leaf's line. And a family parameter's value that
    /// isn't one of its values: the build that took it lists its values otherwise.
    ///
    /// **Why:** the list says which flows an update would pause, and is only worth that if every
    /// change `validate` refuses a step for shows in it; it is generated from the catalog, never
    /// written by hand, so this holds it to what `validate` reads, leaf by leaf.
    ///
    /// **If it fails:** the leaf and the change: `validate` reads something of that leaf the shape
    /// doesn't write; add it to [`shape_text`] from where `validate` reads it.
    #[test]
    fn every_change_validate_refuses_a_step_for_changes_its_leafs_shape() {
        let store = MapResolver::new();
        let mut unseen = Vec::new();
        let mut refused = 0;
        for name in GENESIS {
            let entry = interface_of(name).expect("a leaf's entry");
            assert_eq!(validate(&entry, &store), Ok(()), "{name}'s own entry passes");
            let shape = shape_text(name, &entry, crate::FAMILIES);
            for (change, step) in variants(&entry) {
                if validate(&step, &store).is_ok() {
                    continue;
                }
                refused += 1;
                // The step a build whose entry for `name` is `step` made passes there; its shape:
                if shape_text(name, &step, crate::FAMILIES) == shape {
                    unseen.push(format!("{name}: {change}"));
                }
            }
            for (leaf, param, values) in crate::FAMILIES.iter().filter(|(leaf, ..)| leaf == name) {
                let mut step = entry.clone();
                step.params.retain(|p| p.name() != *param);
                step.params.push(Param::frozen(*param, "not_one_of_them"));
                assert!(validate(&step, &store).is_err(), "{leaf}'s {param} isn't checked");
                refused += 1;
                let more: Vec<&str> = values.iter().copied().chain(["not_one_of_them"]).collect();
                let other: Vec<(&str, &str, &[&str])> = crate::FAMILIES.iter().map(|(l, p, v)| if (l, p) == (leaf, param) { (*l, *p, &more[..]) } else { (*l, *p, *v) }).collect();
                if shape_text(name, &entry, &other) == shape {
                    unseen.push(format!("{name}: {param} takes another value"));
                }
            }
        }
        assert!(refused > 1000, "only {refused} changes were refused: the variants aren't reaching validate");
        assert!(unseen.is_empty(), "{} changes validate refuses a step for leave its leaf's shape as it was:\n{}", unseen.len(), unseen.join("\n"));
    }

    /// **Guards:** the list is every leaf once, sorted, each line its name, its shape's fingerprint
    /// and its shape, after the format line; and it is the same each time it is made.
    #[test]
    fn the_list_is_every_leaf_once_in_order() {
        let list = step_shapes();
        assert_eq!(list, step_shapes());
        let mut lines = list.lines();
        assert_eq!(lines.next(), Some(format!("holon-step-shapes {SHAPES_FORMAT}").as_str()));
        let names: Vec<&str> = lines
            .map(|l| {
                let mut parts = l.splitn(3, ' ');
                let (name, fp, shape) = (parts.next().unwrap(), parts.next().unwrap(), parts.next().unwrap());
                assert_eq!(fp, shape_fingerprint(shape), "{name}'s fingerprint");
                assert_eq!(Some(shape.to_string()), step_shape(name));
                name
            })
            .collect();
        let mut want: Vec<&str> = GENESIS.to_vec();
        want.sort_unstable();
        want.dedup();
        assert_eq!(names, want);
    }
}

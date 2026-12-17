//! The flow line's `deployment` block (docs/L4s/one-deploy-plan.md §3.2): what a flow (the class)
//! says of its deployments (its instances). Each value is a default, a first deploy's starting
//! value, with an optional floor (`min`, on a limit or the runs kept) and the author's reason.
//!
//! A limit is written in the text under a name that ends in its unit (`request_timeout_seconds:
//! 45`); the server, `holon.toml`, grants and floors keep their own names and units
//! (`request_timeout_ms`, milliseconds; bytes). This module is the one table between them: the
//! block is kept by the server's names and units, with the unit each limit was written in, so
//! `holon fmt` gives back what the author chose.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The longest reason, in characters: one line, shown quoted beside the value.
pub const REASON_MAX: usize = 200;

/// The block, by the server's names and in the server's units.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct Deployment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<Setting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<Keep>,
    /// By the server's name (`request_timeout_ms`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub limits: BTreeMap<String, Setting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_origins: Option<Origins>,
}

/// `keep: { runs, days }`: the limits `keep_runs` and `keep_run_days`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct Keep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<Setting>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub days: Option<Setting>,
}

/// One value: its default, its floor, either or both, and why; in the server's unit, with the unit
/// it was written in when that is another.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The unit the text wrote it in (`seconds`), when not the server's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
}

impl Setting {
    /// What a first deploy starts from: the default, or the floor where it gives none.
    pub fn starting(&self) -> Option<u64> {
        self.default.or(self.min)
    }
}

/// `allowed_origins`: the web pages whose scripts may call the flow's routes (CORS), or `"*"`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct Origins {
    pub default: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A floor the flow sets on its deployments: a limit (`keep_runs`, `keep_run_days` for keep's) at
/// least `min`, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Floor {
    pub limit: String,
    pub min: u64,
    pub reason: Option<String>,
    /// The unit the text wrote it in, to say it so.
    pub unit: Option<String>,
}

impl Deployment {
    /// As the server unit's `deployment` param keeps it: JSON, its keys in a fixed order (the
    /// structs' fields, the limits sorted), whatever serde_json's map keeps.
    pub fn param(&self) -> String {
        serde_json::to_string(self).expect("a deployment block is JSON")
    }

    /// Read back from a server unit's `deployment` param; `None` if it isn't one.
    pub fn from_param(text: &str) -> Option<Deployment> {
        serde_json::from_str(text).ok()
    }

    /// The limits a first deploy starts from, by the server's names: each value's default, or its
    /// floor where it gives none.
    pub fn starting_limits(&self) -> BTreeMap<String, u64> {
        self.settings().filter_map(|(name, s)| s.starting().map(|n| (name, n))).collect()
    }

    /// Its floors, by the server's limit names.
    pub fn floors(&self) -> Vec<Floor> {
        self.settings().filter_map(|(limit, s)| s.min.map(|min| Floor { limit, min, reason: s.reason.clone(), unit: s.unit.clone() })).collect()
    }

    /// What it says of `limit` (a host's name), as a person reads it beside the deployment's value:
    /// `default 45 s, at least 30 s: "the bank answers in up to 25 s"`; `None` where it says nothing.
    pub fn says(&self, limit: &str) -> Option<String> {
        let (_, s) = self.settings().find(|(k, _)| k == limit)?;
        let unit = s.unit.as_deref();
        let mut parts = Vec::new();
        parts.extend(s.default.map(|n| format!("default {}", show(limit, unit, n))));
        parts.extend(s.min.map(|n| format!("at least {}", show(limit, unit, n))));
        let reason = s.reason.as_ref().map(|r| format!(": {r:?}")).unwrap_or_default();
        Some(format!("{}{reason}", parts.join(", ")))
    }

    /// Its floor on `limit`, if it sets one.
    pub fn floor(&self, limit: &str) -> Option<u64> {
        self.settings().find(|(k, _)| k == limit).and_then(|(_, s)| s.min)
    }

    /// A block of defaults alone, from a document's settings as a canvas or an older text keeps
    /// them (a port, the limits by the server's names, the origins): each limit in the largest
    /// unit it is a whole number of (`run_budget_ms` 60000 is `run_budget_minutes: 1`); a
    /// module's limit, which a `js()` function says, left out. `None` when it says nothing.
    pub fn of_defaults(port: Option<u64>, limits: &serde_json::Map<String, serde_json::Value>, origins: Option<&str>) -> Option<Deployment> {
        let bare = |n: u64, unit: Option<&str>| Setting { default: Some(n), unit: unit.map(str::to_string), ..Setting::default() };
        let limit = |name: &str| limits.get(name).and_then(serde_json::Value::as_u64);
        let keep = Keep { runs: limit("keep_runs").map(|n| bare(n, None)), days: limit("keep_run_days").map(|n| bare(n, None)) };
        let d = Deployment {
            port: port.map(|p| bare(p, None)),
            keep: Some(keep).filter(|k| k.runs.is_some() || k.days.is_some()),
            limits: self::limits()
                .filter_map(|name| {
                    let n = limit(name)?;
                    Some((name.to_string(), bare(n, fitting_unit(name, n))))
                })
                .collect(),
            allowed_origins: origins.map(|o| o.split(|c: char| c.is_whitespace() || c == ',').filter(|o| !o.is_empty()).map(str::to_string).collect::<Vec<_>>()).filter(|o| !o.is_empty()).map(|default| Origins { default, reason: None }),
        };
        (d != Deployment::default()).then_some(d)
    }

    /// The default port, if it gives one.
    /// `block` with `port` as its port's default (its reason kept), or no port where `port` is
    /// none; none when nothing is left. The one rule for the port a flow's settings hold beside
    /// its block (a canvas's port field), wherever the block is written: in the unit
    /// (`flow::flow_unit_of`) and in the text (`Settings::block`).
    pub fn with_port(block: Option<&Deployment>, port: Option<u64>) -> Option<Deployment> {
        let mut d = block.cloned().unwrap_or_default();
        match port {
            Some(p) => d.port.get_or_insert_with(Setting::default).default = Some(p),
            None => d.port = None,
        }
        (d != Deployment::default()).then_some(d)
    }

    pub fn port(&self) -> Option<u64> {
        self.port.as_ref().and_then(|p| p.default)
    }

    /// Each limit it says (keep's as `keep_runs` and `keep_run_days`), by the server's name.
    pub fn settings(&self) -> impl Iterator<Item = (String, &Setting)> {
        let keep = self.keep.as_ref();
        let kept = [("keep_runs", keep.and_then(|k| k.runs.as_ref())), ("keep_run_days", keep.and_then(|k| k.days.as_ref()))];
        kept.into_iter().filter_map(|(n, s)| s.map(|s| (n.to_string(), s))).chain(self.limits.iter().map(|(n, s)| (n.clone(), s)))
    }

    /// As the flow line writes it, on one line: `{ port: 8080, limits: { request_timeout_seconds:
    /// { default: 45, min: 30, reason: "…" } } }`, each limit under its name in the unit it was
    /// written in.
    pub fn text(&self) -> String {
        let mut fields = Vec::new();
        if let Some(p) = &self.port {
            fields.push(format!("port: {}", value_text(p, |n| n.to_string())));
        }
        if let Some(k) = &self.keep {
            let mut kept = Vec::new();
            kept.extend(k.runs.as_ref().map(|s| format!("runs: {}", value_text(s, |n| n.to_string()))));
            kept.extend(k.days.as_ref().map(|s| format!("days: {}", value_text(s, |n| n.to_string()))));
            fields.push(format!("keep: {{ {} }}", kept.join(", ")));
        }
        if !self.limits.is_empty() {
            let limits: Vec<String> = self
                .limits
                .iter()
                .map(|(name, s)| {
                    let unit = s.unit.as_deref();
                    format!("{}: {}", written_name(name, unit), value_text(s, |n| from_server(name, unit, n).map_or(n.to_string(), |n| n.to_string())))
                })
                .collect();
            fields.push(format!("limits: {{ {} }}", limits.join(", ")));
        }
        if let Some(o) = &self.allowed_origins {
            let list = format!("[{}]", o.default.iter().map(|o| quote(o)).collect::<Vec<_>>().join(", "));
            fields.push(format!("allowed_origins: {}", match &o.reason {
                None => list,
                Some(r) => format!("{{ default: {list}, reason: {} }}", quote(r)),
            }));
        }
        format!("{{ {} }}", fields.join(", "))
    }
}

/// A value as written: bare when it is a default alone, else `{ default, min, reason }`.
fn value_text(s: &Setting, number: impl Fn(u64) -> String) -> String {
    match (s.default, &s.min, &s.reason) {
        (Some(d), None, None) => number(d),
        _ => {
            let mut parts = Vec::new();
            parts.extend(s.default.map(|d| format!("default: {}", number(d))));
            parts.extend(s.min.map(|m| format!("min: {}", number(m))));
            parts.extend(s.reason.as_ref().map(|r| format!("reason: {}", quote(r))));
            format!("{{ {} }}", parts.join(", "))
        }
    }
}

fn quote(s: &str) -> String {
    serde_json::to_string(s).expect("a string is JSON")
}

// ── units ────────────────────────────────────────────────────────────────────────────────────

/// Lengths of time, each in milliseconds.
const DURATIONS: &[(&str, u64)] = &[("ms", 1), ("seconds", 1000), ("minutes", 60_000)];
/// Sizes, each in bytes.
const SIZES: &[(&str, u64)] = &[("bytes", 1), ("kib", 1 << 10), ("mib", 1 << 20), ("gib", 1 << 30)];

/// The units a limit may be written in, each with its size in the server's unit.
type Units = &'static [(&'static str, u64)];

/// A server limit's family of units: the name without its unit, the units it may be written in,
/// and the server's own. `None` for a count (`max_requests`), written as the server names it.
fn family(limit: &str) -> Option<(&str, Units, &'static str)> {
    if limit == "max_memory" {
        return Some((limit, SIZES, "bytes"));
    }
    [(DURATIONS, "ms"), (DURATIONS, "seconds"), (SIZES, "bytes")]
        .into_iter()
        .find_map(|(units, own)| limit.strip_suffix(own).and_then(|b| b.strip_suffix('_')).map(|base| (base, units, own)))
}

fn factor(units: &[(&str, u64)], unit: &str) -> u64 {
    units.iter().find(|(u, _)| *u == unit).map_or(1, |(_, f)| *f)
}

/// What a person reads for each limit, wherever one is named on screen: the server's sentences
/// (floors.rs, settingscmd.rs, grants.rs), the terminal's Settings, and the browser through the
/// wasm. One table, so a limit is never named two ways. No unit: the value said beside it has its
/// own (`show`).
pub const LIMIT_LABELS: [(&str, &str); 39] = [
    ("connect_timeout_ms", "connect timeout"),
    ("request_timeout_ms", "request timeout"),
    ("claim_wait_ms", "wait for its state"),
    ("commit_wait_ms", "wait to save its state"),
    ("run_budget_ms", "run budget"),
    ("clock_run_budget_ms", "run budget, clock"),
    ("max_requests", "calls out per run"),
    ("per_host_concurrency", "calls at once to one host"),
    ("max_request_bytes", "request body size"),
    ("max_response_bytes", "response size"),
    ("max_header_bytes", "header size"),
    ("max_redirects", "redirects followed"),
    ("max_steps", "steps between calls out"),
    ("max_fuel", "JavaScript instructions between calls out"),
    ("max_memory", "memory between calls out"),
    ("max_await_seconds", "longest wait"),
    ("max_waiting_runs", "runs waiting at once"),
    ("max_waiting_bytes", "waiting runs' size, in all"),
    ("max_concurrent_runs", "runs answered at once"),
    ("max_call_depth", "flows calling flows, deep"),
    ("inline_file_bytes", "file read whole"),
    ("max_file_read_bytes", "file reads per run"),
    ("max_file_write_bytes", "file writes per run"),
    ("max_files_per_run", "files per run"),
    ("max_served_bytes", "file a route answers with"),
    ("max_db_rows", "database rows per read"),
    ("max_db_read_bytes", "database read size"),
    ("db_statement_ms", "database statement time"),
    ("max_db_statements", "database statements per run"),
    ("max_pack_bytes", "pack size"),
    ("max_packs_per_run", "packs per run"),
    ("channel_keep", "packs a channel keeps"),
    ("channel_buffer", "packs a subscriber may fall behind"),
    ("max_subscribers", "subscribers per channel"),
    ("max_websockets", "WebSocket connections open"),
    ("max_message_bytes", "WebSocket message size"),
    ("messages_per_second", "WebSocket messages a second, each"),
    ("keep_runs", "newest runs kept"),
    ("keep_run_days", "days runs are kept"),
];

/// `limit` (a host's name) as a person reads it (`LIMIT_LABELS`); a name the table lacks as it is.
pub fn label(limit: &str) -> &str {
    LIMIT_LABELS.iter().find(|(n, _)| *n == limit).map_or(limit, |(_, l)| *l)
}

/// The limits the block takes, by the server's names: every limit a flow can set but keep's (said
/// by `keep`) and a module's (said by a `js()` function's own options).
pub fn limits() -> impl Iterator<Item = &'static str> {
    crate::LIMIT_NAMES.iter().copied().filter(|n| !n.starts_with("keep_") && !n.starts_with("module_"))
}

/// Every name the text may write a limit under, each with the server's and its unit (`None`
/// for the server's own): `request_timeout_seconds` is `request_timeout_ms` in seconds. A limit
/// takes its own unit and the larger ones.
pub fn written_names() -> Vec<(String, &'static str, Option<&'static str>)> {
    let mut out = Vec::new();
    for limit in limits() {
        match family(limit) {
            None => out.push((limit.to_string(), limit, None)),
            // Its own unit and the larger ones: a smaller one would take values the server can't
            // keep (`max_await_ms: 1500`).
            Some((base, units, own)) => {
                for (unit, _) in units.iter().filter(|(_, f)| *f >= factor(units, own)) {
                    out.push((format!("{base}_{unit}"), limit, Some(*unit).filter(|u| *u != own)));
                }
            }
        }
    }
    out
}

/// What the text's name stands for: the server's limit and the unit (`None` for the server's own).
pub fn read_name(written: &str) -> Option<(&'static str, Option<&'static str>)> {
    written_names().into_iter().find(|(w, _, _)| w == written).map(|(_, limit, unit)| (limit, unit))
}

/// The name a limit is written under in a unit (`None` for the server's own).
pub fn written_name(limit: &str, unit: Option<&str>) -> String {
    match family(limit) {
        Some((base, _, own)) => format!("{base}_{}", unit.unwrap_or(own)),
        None => limit.to_string(),
    }
}

/// A value written in `unit` as the server keeps it; `None` if it isn't a whole number of the
/// server's unit, or is too large.
pub fn to_server(limit: &str, unit: Option<&str>, value: u64) -> Option<u64> {
    let Some((_, units, own)) = family(limit) else { return Some(value) };
    let (from, to) = (factor(units, unit.unwrap_or(own)), factor(units, own));
    let product = value.checked_mul(from)?;
    product.is_multiple_of(to).then_some(product / to)
}

/// A server's value in the unit it was written in; `None` if it isn't a whole number of it.
pub fn from_server(limit: &str, unit: Option<&str>, value: u64) -> Option<u64> {
    let Some((_, units, own)) = family(limit) else { return Some(value) };
    let (from, to) = (factor(units, own), factor(units, unit.unwrap_or(own)));
    let product = value.checked_mul(from)?;
    product.is_multiple_of(to).then_some(product / to)
}

/// The largest unit a server's value is a whole number of, among those the text takes for it
/// (`None` for the server's own, or a count): 60000 ms is 1 minute, 1500 ms stays ms, 0 stays.
pub fn fitting_unit(limit: &str, value: u64) -> Option<&'static str> {
    let (_, units, own) = family(limit)?;
    if value == 0 {
        return None;
    }
    let least = factor(units, own);
    units.iter().rev().filter(|(_, f)| *f >= least).find(|(u, _)| from_server(limit, Some(u), value).is_some()).map(|(u, _)| *u).filter(|u| *u != own)
}

/// A server's value said in a person's words, in the unit it was written in where it is a whole
/// number of it: `45 s`, `5 MiB`, `500`.
pub fn show(limit: &str, unit: Option<&str>, value: u64) -> String {
    let Some((_, _, own)) = family(limit) else { return value.to_string() };
    let (n, unit) = match from_server(limit, unit, value) {
        Some(n) => (n, unit.unwrap_or(own)),
        None => (value, own),
    };
    let word = match unit {
        "ms" => "ms",
        "seconds" => "s",
        "minutes" => "min",
        "bytes" => "bytes",
        "kib" => "KiB",
        "mib" => "MiB",
        _ => "GiB",
    };
    format!("{n} {word}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_limit_a_deployment_takes_has_one_plain_label_of_its_own() {
        let named: Vec<&str> = LIMIT_LABELS.iter().map(|(n, _)| *n).collect();
        let takes: Vec<&str> = crate::LIMIT_NAMES.iter().copied().filter(|n| !n.starts_with("module_")).collect();
        assert_eq!(named, takes, "one label for each limit a deployment takes, in LIMIT_NAMES's order");
        let mut labels: Vec<&str> = LIMIT_LABELS.iter().map(|(_, l)| *l).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), LIMIT_LABELS.len(), "no two limits read alike");
        assert!(LIMIT_LABELS.iter().all(|(n, l)| !l.contains('_') && !l.contains("(") && l != n), "a label is words, with no unit");
        assert_eq!(label("request_timeout_ms"), "request timeout");
    }

    #[test]
    fn a_block_of_defaults_writes_each_limit_in_the_largest_unit_it_is_whole_in() {
        assert_eq!((fitting_unit("run_budget_ms", 60_000), fitting_unit("run_budget_ms", 50_000), fitting_unit("run_budget_ms", 1500)), (Some("minutes"), Some("seconds"), None));
        assert_eq!((fitting_unit("max_request_bytes", 5 << 20), fitting_unit("max_memory", 1 << 30), fitting_unit("max_requests", 60), fitting_unit("run_budget_ms", 0)), (Some("mib"), Some("gib"), None, None));
        let limits = serde_json::json!({ "keep_runs": 5, "request_timeout_ms": 50_000, "run_budget_ms": 60_000, "max_requests": 3, "module_fuel": 9 });
        let d = Deployment::of_defaults(Some(8168), limits.as_object().unwrap(), Some("https://a.example https://b.example")).unwrap();
        assert_eq!(d.text(), r#"{ port: 8168, keep: { runs: 5 }, limits: { max_requests: 3, request_timeout_seconds: 50, run_budget_minutes: 1 }, allowed_origins: ["https://a.example", "https://b.example"] }"#);
        assert_eq!(d.starting_limits().get("run_budget_ms"), Some(&60_000));
        assert_eq!(Deployment::of_defaults(None, &serde_json::Map::new(), Some("")), None);
    }

    #[test]
    fn every_written_name_reads_back_and_every_limit_has_one_in_its_own_unit() {
        let names = written_names();
        for (written, limit, unit) in &names {
            assert_eq!(read_name(written), Some((*limit, *unit)), "{written}");
            assert_eq!(&written_name(limit, *unit), written);
            assert_eq!(names.iter().filter(|(w, _, _)| w == written).count(), 1, "{written} is one limit's");
        }
        for limit in limits() {
            assert!(names.iter().any(|(_, l, u)| *l == limit && u.is_none()) || limit == "max_memory", "{limit}");
        }
        assert_eq!(read_name("request_timeout_seconds"), Some(("request_timeout_ms", Some("seconds"))));
        assert_eq!(read_name("max_memory_mib"), Some(("max_memory", Some("mib"))));
        assert_eq!(read_name("max_memory"), None, "a size takes its unit in the text");
        assert_eq!(read_name("max_await_ms"), None, "smaller than the server keeps it");
        assert_eq!(read_name("max_await_minutes"), Some(("max_await_seconds", Some("minutes"))));
        assert_eq!(read_name("max_requests"), Some(("max_requests", None)));
    }

    #[test]
    fn a_value_goes_to_the_servers_unit_and_back_only_whole() {
        for (limit, unit, written, server) in [
            ("request_timeout_ms", Some("seconds"), 45, Some(45_000)),
            ("request_timeout_ms", Some("minutes"), 2, Some(120_000)),
            ("request_timeout_ms", None, 1500, Some(1500)),
            ("max_await_seconds", Some("minutes"), 2, Some(120)),
            ("max_await_seconds", Some("ms"), 1500, None),
            ("max_request_bytes", Some("mib"), 5, Some(5 << 20)),
            ("max_memory", Some("gib"), 1, Some(1 << 30)),
            ("max_requests", None, 60, Some(60)),
            ("max_request_bytes", Some("gib"), u64::MAX, None),
        ] {
            assert_eq!(to_server(limit, unit, written), server, "{limit} {unit:?} {written}");
            if let Some(s) = server {
                assert_eq!(from_server(limit, unit, s), Some(written));
            }
        }
        assert_eq!(show("request_timeout_ms", Some("seconds"), 45_000), "45 s");
        assert_eq!(show("request_timeout_ms", Some("seconds"), 1500), "1500 ms");
        assert_eq!(show("max_request_bytes", Some("mib"), 5 << 20), "5 MiB");
        assert_eq!(show("max_requests", None, 60), "60");
    }

    #[test]
    fn the_param_is_the_same_text_whatever_the_order_it_was_built_in() {
        let mut a = Deployment::default();
        a.limits.insert("run_budget_ms".into(), Setting { default: Some(60_000), unit: Some("seconds".into()), ..Default::default() });
        a.limits.insert("max_requests".into(), Setting { default: Some(5), min: Some(2), reason: Some("why".into()), ..Default::default() });
        a.keep = Some(Keep { days: Some(Setting { min: Some(90), ..Default::default() }), ..Default::default() });
        let text = a.param();
        assert_eq!(Deployment::from_param(&text), Some(a.clone()));
        assert_eq!(text, r#"{"keep":{"days":{"min":90}},"limits":{"max_requests":{"default":5,"min":2,"reason":"why"},"run_budget_ms":{"default":60000,"unit":"seconds"}}}"#);
        assert_eq!(a.starting_limits().into_iter().collect::<Vec<_>>(), [("keep_run_days".to_string(), 90), ("max_requests".into(), 5), ("run_budget_ms".into(), 60_000)]);
        assert_eq!(a.floors().iter().map(|f| (f.limit.as_str(), f.min)).collect::<Vec<_>>(), [("keep_run_days", 90), ("max_requests", 2)]);
        assert_eq!(a.text(), r#"{ keep: { days: { min: 90 } }, limits: { max_requests: { default: 5, min: 2, reason: "why" }, run_budget_seconds: 60 } }"#);
        assert_eq!(a.says("max_requests").as_deref(), Some(r#"default 5, at least 2: "why""#));
        assert_eq!(a.says("run_budget_ms").as_deref(), Some("default 60 s"));
        assert_eq!(a.says("keep_run_days").as_deref(), Some("at least 90"));
        assert_eq!((a.says("max_steps"), a.floor("keep_run_days"), a.floor("run_budget_ms")), (None, Some(90), None));
    }
}

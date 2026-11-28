//! The engine for module bodies (docs/L4s/wasm-module-L4.md §5): runs a WebAssembly module with
//! no imports under a fuel and memory budget, values crossing in core's own encoding.
//!
//! **Marks:** docs/engineering/components/holon-module.md#5
//!
//! Core knows a module as `UnitBody::Module { bytes }` and asks `Resolver::run_module` to run
//! one; this crate is the answer, kept out of core so core's purity-by-dependency argument holds.
//! One implementation, compiled twice: native for the server (`holon`) and the language
//! (`holon-author`), and wasm32 for the editor's bridge (`holon-wasm`), so design mode runs the
//! real module under the real budget. The editor's bundle carries the engine, and the js node's
//! engine module with it (`JS_ENGINE`, about 3 MB), whether or not a flow places a module.
//!
//! ## The ABI (§3)
//!
//! - The module exports `memory`, `alloc(len: i32) -> i32` and `run(ptr: i32, len: i32) -> i64`.
//! - The engine encodes the inputs as one `List` with `encode_value`, writes it at `alloc(len)`,
//!   calls `run`, and reads the answer at the pointer in the result's high 32 bits, of the
//!   length in its low 32 bits. The answer decodes as one `List` of outputs, one per declared
//!   port; an optional's `none` (`Sum { arm: 1, Unit }`) is an absent output, `some(x)` is `x`.
//! - No JSON, no second format: the one encoding that defines a value's identity defines the ABI,
//!   and a module written in Rust can use `holon-core` itself on the other side.
//!
//! ## Totality and determinism
//!
//! Fuel is metered by `wasmi` (`Config::consume_fuel`); memory growth is answered by a limiter
//! that refuses past the budget. Running out of either, a trap, an answer that doesn't decode:
//! each is a [`RunError`] and, through the hook, an absent output. A module with imports never
//! runs: `validate_module` is asked first, so the engine itself enforces the admission rule. A
//! fresh `Store` per call keeps calls independent; compiled modules are cached by their bytes'
//! hash, which is a cost, not a state.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

use holon_core::{decode_value, encode_value, validate_module, Hash, ModuleError, ModuleFailed, ModuleLimits, ModuleRun, Resolver, Unit, Value};
use wasmi_core::LimiterError;
use wasmi::{Config, CustomFuelCosts, Engine as Wasmi, Linker, Module, ResourceLimiter, Store, TrapCode};

/// Holon's JavaScript engine module (docs/L4s/js-node-L4.md §4), as built and committed in
/// `fixtures/modules/js-engine/`: a module unit with no imports whose interface is
/// `engine(source: Text, args: List<Any>) -> (result: Record)`. The `js` statement places it.
pub const JS_ENGINE: &[u8] = include_bytes!("../../../fixtures/modules/js-engine/js-engine.wasm");

/// A `js` node's fuel when its text names none. Measured (tests/js_engine.rs, `what_a_call_costs`):
/// a fresh realm and a compiled one-line function cost about 12M instructions under the
/// interpreter, an edit-distance search over eight words 41M, a loop of a hundred thousand
/// iterations 271M. So the module default (10M) can never run a body, and 200M runs real
/// request-sized work with room; a heavier body says `fuel 500M`, up to the host's ceiling.
pub const JS_DEFAULT_FUEL: u64 = 200_000_000;
/// A `js` node's memory when its text names none: the module default (16 MiB). A realm ends
/// at about 2 MiB.
pub const JS_DEFAULT_MEMORY: u64 = holon_core::DEFAULT_MODULE_MEMORY;

/// Why a module didn't answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunError {
    /// Not admitted: imports, a missing export, a bad budget, not WebAssembly.
    NotAModule(ModuleError),
    /// The engine refused the binary (its own validation, past the sections core reads).
    Compile(String),
    /// It couldn't be instantiated (a start function trapped, say).
    Instantiate(String),
    /// It ran past its fuel.
    OutOfFuel { fuel: u64 },
    /// It asked for memory past its budget.
    OutOfMemory { memory: u64 },
    /// It trapped: an unreachable, a bounds violation, a division by zero…
    Trap(String),
    /// It answered bytes that aren't a list of values in core's encoding.
    BadOutput(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::NotAModule(e) => write!(f, "{e}"),
            RunError::Compile(e) => write!(f, "the engine refused the module: {e}"),
            RunError::Instantiate(e) => write!(f, "the module couldn't start: {e}"),
            RunError::OutOfFuel { fuel } => write!(f, "out of fuel ({fuel} instructions)"),
            RunError::OutOfMemory { memory } => write!(f, "out of memory ({memory} bytes)"),
            RunError::Trap(e) => write!(f, "the module trapped: {e}"),
            RunError::BadOutput(e) => write!(f, "the module's answer isn't a list of values: {e}"),
        }
    }
}

impl std::error::Error for RunError {}

impl RunError {
    /// Its kind, as a module call's failure names it (`holon_core::MODULE_KINDS`).
    pub fn kind(&self) -> &'static str {
        match self {
            RunError::NotAModule(_) | RunError::Compile(_) | RunError::Instantiate(_) => "refused",
            RunError::OutOfFuel { .. } => "fuel",
            RunError::OutOfMemory { .. } => "memory",
            RunError::Trap(_) => "trap",
            RunError::BadOutput(_) => "answer",
        }
    }
}

/// What a call cost: the fuel it burned, and the linear memory it ended with (bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cost {
    pub fuel: u64,
    pub memory: u64,
}

/// The memory budget, as `wasmi` asks it on every `memory.grow`: refuses past the limit, and
/// remembers that it did so the failure that follows can be named.
struct Budget {
    bytes: usize,
    refused: bool,
}

impl ResourceLimiter for Budget {
    fn memory_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> Result<bool, LimiterError> {
        let ok = desired <= self.bytes;
        if !ok {
            self.refused = true;
        }
        Ok(ok)
    }
    fn table_growing(&mut self, _current: usize, desired: usize, _maximum: Option<usize>) -> Result<bool, LimiterError> {
        // A table holds references, not bytes; the same count as a generous cap.
        Ok(desired <= 1 << 20)
    }
    fn instances(&self) -> usize {
        1
    }
    fn tables(&self) -> usize {
        4
    }
    fn memories(&self) -> usize {
        1
    }
}

/// The engine: one `wasmi` engine with fuel metering on, and the modules it has compiled.
/// `Send + Sync`, so one serves a whole server ([`shared`]).
pub struct Engine {
    wasmi: Wasmi,
    compiled: Mutex<BTreeMap<Hash, Module>>,
}

/// The one engine a process needs: built on first use, kept for its life. A compiled module is
/// then compiled once per process, whichever run asks for it.
pub fn shared() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(Engine::new)
}

impl Default for Engine {
    fn default() -> Self {
        Engine::new()
    }
}

/// A call's outputs and what it cost, or why it gave none.
pub type Measured = Result<(Vec<Option<Value>>, Cost), RunError>;

/// A call's answer as the module wrote it, read: one output per element of the list it is.
fn decoded(out: &[u8], cost: Cost) -> Measured {
    match decode_value(out).map_err(|e| RunError::BadOutput(format!("{e:?}")))? {
        Value::List(items) => Ok((items.into_iter().map(present).collect(), cost)),
        other => Err(RunError::BadOutput(format!("a {:?}, not a list", other.ty()))),
    }
}

impl Engine {
    pub fn new() -> Engine {
        let mut config = Config::default();
        config.consume_fuel(true);
        // A function is translated the first time a call reaches it, and the module stays
        // compiled for the process's life (`compiled`). Were translating charged, the first call
        // in a process would pay for it and later ones not, so a call's fuel would say how warm
        // the process was: a run close to its budget would fit on a server long up and run out
        // in a `holon verify` just started. Translating costs nothing, then: a call's fuel is its
        // module's and its inputs' alone. Copying keeps wasmi's own price.
        config.fuel_cost(CustomFuelCosts { bytes_copied_per_fuel: 64, fuel_per_bytes_translated: 0, fuel_per_bytes_validated: 0 });
        Engine { wasmi: Wasmi::new(&config), compiled: Mutex::new(BTreeMap::new()) }
    }

    /// Run `bytes` on `inputs` under `limits`: one output per element of the list it answers.
    pub fn run(&self, bytes: &[u8], limits: &ModuleLimits, inputs: &[Option<Value>]) -> Result<Vec<Option<Value>>, RunError> {
        self.run_measured(bytes, limits, inputs).map(|(outs, _)| outs)
    }

    /// [`run`](Self::run), and what the call cost: the fuel it burned and the memory it ended
    /// with, in bytes. What a run records beside a module's outputs, and how a budget is chosen.
    pub fn run_measured(&self, bytes: &[u8], limits: &ModuleLimits, inputs: &[Option<Value>]) -> Measured {
        self.run_metered(bytes, limits, inputs).0
    }

    /// [`run_measured`](Self::run_measured), and the fuel the call burned whether it answered or
    /// not: what a round that pools its modules' fuel is charged (`Observer::take_fuel`). A
    /// module that never started (not admitted, not compiled) burned none.
    ///
    /// What the call holds (its store and memory, freed as it ends) and what the engine keeps of it
    /// (the module compiled, each function translated as a call first reaches it: the process's,
    /// whichever round first wanted it) isn't counted against a round's memory
    /// (`holon_core::memory`); what it answers is, as it is read.
    pub fn run_metered(&self, bytes: &[u8], limits: &ModuleLimits, inputs: &[Option<Value>]) -> (Measured, u64) {
        let (answered, burned) = holon_core::memory::uncounted(|| self.run_raw(bytes, limits, inputs), |(answered, _)| answered.as_ref().map_or(0, |(out, _)| out.capacity()));
        (answered.and_then(|(out, cost)| decoded(&out, cost)), burned)
    }

    /// [`run_metered`](Self::run_metered), its answer the bytes the module wrote.
    fn run_raw(&self, bytes: &[u8], limits: &ModuleLimits, inputs: &[Option<Value>]) -> (Result<(Vec<u8>, Cost), RunError>, u64) {
        let module = match validate_module(bytes).map_err(RunError::NotAModule).and_then(|()| self.compile(bytes)) {
            Ok(module) => module,
            Err(e) => return (Err(e), 0),
        };
        let budget = Budget { bytes: usize::try_from(limits.memory).unwrap_or(usize::MAX), refused: false };
        let mut store = Store::new(&self.wasmi, budget);
        store.limiter(|b| b);
        if let Err(e) = store.set_fuel(limits.fuel) {
            return (Err(RunError::Compile(e.to_string())), 0);
        }
        let answered = self.call(&module, &mut store, limits, inputs);
        (answered, limits.fuel.saturating_sub(store.get_fuel().unwrap_or(0)))
    }

    /// One call of `module` in `store`, its fuel set: what [`run_metered`](Self::run_metered) does
    /// once the module is compiled. Its answer as the module wrote it, and what it cost.
    fn call(&self, module: &Module, store: &mut Store<Budget>, limits: &ModuleLimits, inputs: &[Option<Value>]) -> Result<(Vec<u8>, Cost), RunError> {
        let linker = Linker::<Budget>::new(&self.wasmi);
        let instance = linker.instantiate_and_start(&mut *store, module).map_err(|e| self.failed(e, &*store, limits, RunError::Instantiate))?;
        let memory = instance.get_memory(&*store, "memory").ok_or(RunError::NotAModule(ModuleError::MissingExport("memory")))?;
        let alloc = instance.get_typed_func::<i32, i32>(&*store, "alloc").map_err(|e| RunError::Compile(e.to_string()))?;
        let run = instance.get_typed_func::<(i32, i32), i64>(&*store, "run").map_err(|e| RunError::Compile(e.to_string()))?;

        // Inputs: one list, every input present (eval is strict; an engine asked with a hole
        // passes it on as `none`, which a module may read as it likes).
        let items: Vec<Value> = inputs.iter().map(|v| v.clone().unwrap_or(none())).collect();
        let input = encode_value(&Value::List(items)).map_err(|e| RunError::BadOutput(format!("inputs: {e:?}")))?;
        let len = i32::try_from(input.len()).map_err(|_| RunError::BadOutput("inputs too long".into()))?;

        let ptr = alloc.call(&mut *store, len).map_err(|e| self.failed(e, &*store, limits, RunError::Trap))?;
        memory.write(&mut *store, ptr as u32 as usize, &input).map_err(|e| RunError::Trap(format!("alloc gave an address outside memory: {e}")))?;
        let packed = match run.call(&mut *store, (ptr, len)) {
            Ok(p) => p,
            Err(e) => {
                let mut failure = self.failed(e, &*store, limits, RunError::Trap);
                // A module may export `last_panic() -> i64` (address and length of a message it
                // kept before trapping): then the trap is named by it. Rust's `panic = "abort"`
                // is an `unreachable`, so this is how a module written in Rust says what went wrong.
                if let (RunError::Trap(text), Ok(last)) = (&failure, instance.get_typed_func::<(), i64>(&*store, "last_panic"))
                    && let Ok(packed) = last.call(&mut *store, ())
                {
                    let (p, n) = (((packed as u64) >> 32) as u32 as usize, (packed as u64 & 0xffff_ffff) as u32 as usize);
                    let mut msg = vec![0u8; n.min(4096)];
                    if n > 0 && memory.read(&*store, p, &mut msg).is_ok() {
                        failure = RunError::Trap(format!("{text}: {}", String::from_utf8_lossy(&msg)));
                    }
                }
                return Err(failure);
            }
        };

        let (out_ptr, out_len) = (((packed as u64) >> 32) as u32 as usize, (packed as u64 & 0xffff_ffff) as u32 as usize);
        // Taken from inside its memory, never allocated to the length it claims first: a length
        // past its memory (up to 4 GiB) is a bad answer, not that much of the host's.
        let out = out_ptr
            .checked_add(out_len)
            .and_then(|end| memory.data(&*store).get(out_ptr..end))
            .ok_or_else(|| RunError::BadOutput(format!("the answer ({out_len} bytes at {out_ptr}) lies outside memory")))?
            .to_vec();
        if store.data().refused {
            // It asked past its budget and still answered: whatever it answered was computed
            // without the memory it wanted, so the budget is the failure to name.
            return Err(RunError::OutOfMemory { memory: limits.memory });
        }
        let cost = Cost { fuel: limits.fuel.saturating_sub(store.get_fuel().unwrap_or(0)), memory: memory.size(&*store) * 65_536 };
        Ok((out, cost))
    }

    fn compile(&self, bytes: &[u8]) -> Result<Module, RunError> {
        let key: Hash = *blake3::hash(bytes).as_bytes();
        if let Some(m) = self.compiled.lock().ok().and_then(|c| c.get(&key).cloned()) {
            return Ok(m);
        }
        let module = Module::new(&self.wasmi, bytes).map_err(|e| RunError::Compile(e.to_string()))?;
        if let Ok(mut c) = self.compiled.lock() {
            c.insert(key, module.clone());
        }
        Ok(module)
    }

    /// Name a failed call: fuel and memory by their budgets, anything else as `other` says.
    fn failed(&self, e: wasmi::Error, store: &Store<Budget>, limits: &ModuleLimits, other: fn(String) -> RunError) -> RunError {
        if e.as_trap_code() == Some(TrapCode::OutOfFuel) {
            RunError::OutOfFuel { fuel: limits.fuel }
        } else if store.data().refused {
            RunError::OutOfMemory { memory: limits.memory }
        } else {
            other(e.to_string())
        }
    }
}

/// `none()`, as core spells it: the optional's second arm, holding the unit.
fn none() -> Value {
    Value::Sum { arm: 1, payload: Box::new(Value::List(vec![])) }
}

/// An answered output: `none` is absent, `some(x)` is `x`, anything else is itself.
fn present(v: Value) -> Option<Value> {
    match v {
        Value::Sum { arm: 1, payload } if matches!(*payload, Value::List(ref xs) if xs.is_empty()) => None,
        Value::Sum { arm: 0, payload } => Some(*payload),
        other => Some(other),
    }
}

/// A resolver with an engine: resolves through `real`, runs modules through `engine`, and keeps
/// the last failure so a host can record why a module gave nothing (`explain` prints it).
pub struct WithEngine<'a, R: Resolver> {
    real: &'a R,
    engine: &'a Engine,
    last: RefCell<Option<RunError>>,
}

impl<'a, R: Resolver> WithEngine<'a, R> {
    pub fn new(real: &'a R, engine: &'a Engine) -> Self {
        WithEngine { real, engine, last: RefCell::new(None) }
    }

    /// Why the last module that gave nothing gave nothing, taken (the next call starts clean).
    pub fn take_failure(&self) -> Option<RunError> {
        self.last.borrow_mut().take()
    }
}

impl<R: Resolver> Resolver for WithEngine<'_, R> {
    fn resolve(&self, hash: &Hash) -> Option<&Unit> {
        self.real.resolve(hash)
    }

    fn shape(&self, unit: &Unit) -> Option<&holon_core::Shape> {
        self.real.shape(unit)
    }

    fn resolved(&self, unit: &Unit) -> Option<&holon_core::Resolved> {
        self.real.resolved(unit)
    }

    fn sourced(&self, unit: &Unit) -> Option<&Value> {
        self.real.sourced(unit)
    }

    fn run_module(&self, bytes: &[u8], limits: &ModuleLimits, inputs: &[Option<Value>]) -> ModuleRun {
        let (answered, burned) = self.engine.run_metered(bytes, limits, inputs);
        match answered {
            Ok((outs, _)) => ModuleRun { outputs: Ok(outs), burned, out_of_fuel: false },
            Err(e) => {
                let (failed, out_of_fuel) = (ModuleFailed::new(e.kind(), e.to_string()), matches!(e, RunError::OutOfFuel { .. }));
                *self.last.borrow_mut() = Some(e);
                ModuleRun { outputs: Err(failed), burned, out_of_fuel }
            }
        }
    }
}

/// Compile `source` (a function expression) in the JavaScript engine without calling it: fine,
/// or the mistake as the engine words it (`SyntaxError: … at line L, col C`, the line counted in
/// the source). How `check` finds a js body's mistakes before a run does. A call with the source
/// alone, no arguments, is the engine's compile-only form.
pub fn compile_js(source: &str) -> Result<(), String> {
    let limits = ModuleLimits { fuel: JS_DEFAULT_FUEL, memory: JS_DEFAULT_MEMORY };
    let outs = shared().run(JS_ENGINE, &limits, &[Some(Value::Text(source.to_string()))]).map_err(|e| e.to_string())?;
    match outs.into_iter().next().flatten() {
        Some(Value::Record(r)) => match r.get("error") {
            Some(Value::Text(e)) => Err(e.clone()),
            _ => Ok(()),
        },
        other => Err(format!("the engine answered {other:?}, not a record")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use holon_core::{eval, Edge, MapResolver, Param, Port, Type, UnitBody, BOUNDARY};

    fn n(x: f64) -> Value {
        Value::Number(x)
    }

    /// `run` answers its own input: the outputs are the inputs. `alloc` hands out a fixed
    /// address; the module never grows memory.
    const ECHO: &str = r#"(module
        (memory (export "memory") 1)
        (func (export "alloc") (param i32) (result i32) i32.const 1024)
        (func (export "run") (param $ptr i32) (param $len i32) (result i64)
            (i64.or (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32)) (i64.extend_i32_u (local.get $len)))))"#;

    #[test]
    fn a_module_with_imports_never_runs() {
        let with_import = r#"(module (import "env" "now" (func (result i64))) (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "run") (param i32 i32) (result i64) i64.const 0))"#;
        let err = Engine::new().run(&wat::parse_str(with_import).unwrap(), &ModuleLimits::default(), &[]).unwrap_err();
        assert!(matches!(err, RunError::NotAModule(ModuleError::Imports { .. })), "{err}");
    }

    #[test]
    fn running_out_of_fuel_is_named() {
        let forever = r#"(module
            (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 1024)
            (func (export "run") (param i32 i32) (result i64) (loop (br 0)) (i64.const 0)))"#;
        let limits = ModuleLimits { fuel: 10_000, memory: 65536 };
        let err = Engine::new().run(&wat::parse_str(forever).unwrap(), &limits, &[Some(n(1.0))]).unwrap_err();
        assert_eq!(err, RunError::OutOfFuel { fuel: 10_000 });
        assert_eq!(err.to_string(), "out of fuel (10000 instructions)");
    }

    #[test]
    fn growing_past_the_memory_budget_is_named() {
        // Asks for a thousand more pages (64 MiB) under a 1 MiB budget: refused, so `memory.grow`
        // answers -1 and the module answers nothing useful; the budget is what's reported.
        let greedy = r#"(module
            (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 1024)
            (func (export "run") (param i32 i32) (result i64) (drop (memory.grow (i32.const 1000))) (i64.const 0)))"#;
        let limits = ModuleLimits { fuel: 1_000_000, memory: 1 << 20 };
        let err = Engine::new().run(&wat::parse_str(greedy).unwrap(), &limits, &[Some(n(1.0))]).unwrap_err();
        assert_eq!(err, RunError::OutOfMemory { memory: 1 << 20 });
        // Under a budget that allows it, the same module grows and answers (nothing decodable:
        // an empty answer at address 0 is not a list of values). Growing costs fuel in proportion
        // to the bytes zeroed, so the roomy budget is roomy in fuel too.
        let roomy = ModuleLimits { fuel: 1_000_000_000, memory: 128 << 20 };
        let roomy_result = Engine::new().run(&wat::parse_str(greedy).unwrap(), &roomy, &[Some(n(1.0))]);
        assert!(matches!(roomy_result, Err(RunError::BadOutput(_))), "{roomy_result:?}");
    }

    #[test]
    fn an_answer_claimed_past_its_memory_is_bad_output_not_an_allocation() {
        // 0xffff_ffff bytes at address 0, in a memory of one page: refused before the host
        // allocates anything for it.
        let liar = r#"(module
            (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 1024)
            (func (export "run") (param i32 i32) (result i64) i64.const 0xffffffff))"#;
        let err = Engine::new().run(&wat::parse_str(liar).unwrap(), &ModuleLimits::default(), &[]).unwrap_err();
        assert!(matches!(&err, RunError::BadOutput(why) if why.contains("outside memory")), "{err}");
    }

    #[test]
    fn a_trap_is_named() {
        let trapping = r#"(module
            (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 1024)
            (func (export "run") (param i32 i32) (result i64) unreachable))"#;
        let err = Engine::new().run(&wat::parse_str(trapping).unwrap(), &ModuleLimits::default(), &[]).unwrap_err();
        assert!(matches!(err, RunError::Trap(_)), "{err}");
    }

    /// Guards: a call says what fuel it burned whatever it came to (an answer, a trap, an answer
    /// past its memory, memory refused, fuel run out), and the resolver passes it on, with
    /// whether the call ran out: the same burned however much it was given, more for more work,
    /// all it was given (near enough) when it ran out, and none when it never started.
    /// Why: a round's fuel is charged what each call burned. A call that fails after computing
    /// still computed; were it charged nothing, a body that throws at the end of its work could be
    /// called without end within one round.
    /// If it fails: `run_metered` reads the fuel only when the call answers, or
    /// `WithEngine::run_module` drops it or names the wrong failure as running out.
    #[test]
    fn a_call_says_what_fuel_it_burned_whatever_it_came_to() {
        // Turns `k` times, then ends as `end` says.
        let spin = |k: u32, end: &str| {
            wat::parse_str(format!(
                r#"(module
                (memory (export "memory") 1)
                (func (export "alloc") (param i32) (result i32) i32.const 1024)
                (func (export "run") (param $ptr i32) (param $len i32) (result i64) (local $i i32)
                    (local.set $i (i32.const {k}))
                    (block (loop (br_if 1 (i32.eqz (local.get $i))) (local.set $i (i32.sub (local.get $i) (i32.const 1))) (br 0)))
                    {end}))"#
            ))
            .unwrap()
        };
        let answers = "(i64.or (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32)) (i64.extend_i32_u (local.get $len)))";
        let ends = [
            ("an answer", answers),
            ("a trap", "unreachable"),
            ("an answer past its memory", "i64.const 0xffffffff"),
            ("memory refused", "(drop (memory.grow (i32.const 1000))) (i64.const 0)"),
        ];
        let engine = Engine::new();
        let limits = |fuel: u64| ModuleLimits { fuel, memory: 1 << 20 };
        let inputs = [Some(n(1.0))];
        for (what, end) in ends {
            let burned = |k: u32, fuel: u64| engine.run_metered(&spin(k, end), &limits(fuel), &inputs).1;
            let (few, many) = (burned(10, 1_000_000), burned(1000, 1_000_000));
            assert!(few > 0, "{what}: burned nothing");
            assert!(many >= few + 1000, "{what}: a thousand turns more burned {} more", many - few);
            assert_eq!(burned(1000, 2_000_000), many, "{what}: what it burned depends on what it was given");
            let ran = WithEngine::new(&MapResolver::new(), &engine).run_module(&spin(1000, end), &limits(1_000_000), &inputs);
            assert_eq!((ran.burned, ran.out_of_fuel), (many, false), "{what}, through the resolver");
            assert_eq!(ran.outputs.is_ok(), what == "an answer", "{what}");
        }
        let (answered, burned) = engine.run_metered(&spin(1000, answers), &limits(1_000_000), &inputs);
        assert_eq!(answered.unwrap().1.fuel, burned, "an answer's cost is what it burned");
        // Out of fuel: all it had, near enough, and the resolver says it ran out.
        let ran = WithEngine::new(&MapResolver::new(), &engine).run_module(&spin(1_000_000, answers), &limits(10_000), &inputs);
        assert!(ran.out_of_fuel && (9_900..=10_000).contains(&ran.burned), "{ran:?}");
        // Never started: not a module.
        let (refused, burned) = engine.run_metered(b"not a module", &limits(10_000), &inputs);
        assert!(matches!(refused, Err(RunError::NotAModule(_))) && burned == 0, "{refused:?} burned {burned}");
    }

    #[test]
    fn through_the_resolver_a_module_is_a_node_and_a_failure_is_kept() {
        let mut store = MapResolver::new();
        let echo = Unit {
            body: UnitBody::Module { bytes: wat::parse_str(ECHO).unwrap() },
            params: vec![],
            inputs: vec![Port { name: "a".into(), ty: Type::Any }, Port { name: "b".into(), ty: Type::Any }],
            outputs: vec![Port { name: "x".into(), ty: Type::Any }, Port { name: "y".into(), ty: Type::Any }],
        };
        let h = store.insert(echo).unwrap();
        let swap = Unit {
            body: UnitBody::Composite {
                children: vec![h],
                edges: vec![
                    Edge { from_child: BOUNDARY, from_port: 0, to_child: 0, to_port: 1 },
                    Edge { from_child: BOUNDARY, from_port: 1, to_child: 0, to_port: 0 },
                    Edge { from_child: 0, from_port: 0, to_child: BOUNDARY, to_port: 0 },
                    Edge { from_child: 0, from_port: 1, to_child: BOUNDARY, to_port: 1 },
                ],
            },
            params: vec![],
            inputs: vec![Port { name: "p".into(), ty: Type::Any }, Port { name: "q".into(), ty: Type::Any }],
            outputs: vec![Port { name: "o1".into(), ty: Type::Any }, Port { name: "o2".into(), ty: Type::Any }],
        };
        let engine = Engine::new();
        let with = WithEngine::new(&store, &engine);
        assert_eq!(eval(&swap, &[Some(n(1.0)), Some(n(2.0))], &with).as_slice(), &[Some(n(2.0)), Some(n(1.0))]);
        assert!(with.take_failure().is_none());
        // Without the engine, the same flow is absent: the default hook.
        assert_eq!(eval(&swap, &[Some(n(1.0)), Some(n(2.0))], &store).as_slice(), &[None, None]);
        // A starved module gives nothing, and says why to whoever asks.
        let starved = Unit { params: vec![Param::frozen("fuel", "1")], ..store.resolve(&h).unwrap().clone() };
        assert_eq!(eval(&starved, &[Some(n(1.0)), Some(n(2.0))], &with).as_slice(), &[None, None]);
        assert_eq!(with.take_failure(), Some(RunError::OutOfFuel { fuel: 1 }));
        assert!(with.take_failure().is_none());
    }
}

use crate::ValueMap;
use std::{
  cell::{Cell, RefCell},
  hash::Hash,
  ops::ControlFlow,
  rc::Rc,
};

use fxhash::{FxHashMap, FxHashSet};
use rand::Rng;
use rand_pcg::Pcg32;
use siphasher::sip128::{Hasher128, SipHasher};

use crate::{
  ast::{
    bind_closure_params_into_scope, eval_range, maybe_pre_resolve_builtin_call_signature,
    record_non_const_binding, BinOp, ClosureArg, ClosureBody, DestructurePattern, Expr,
    FunctionCall, FunctionCallTarget, MapLiteralEntry, PrefixOp, ScopeTracker, SourceLoc,
    Statement, TopLevelStatement, TrackedValue, TrackedValueRef, VarRes,
  },
  builtins::{
    fn_defs::{fn_sigs, get_builtin_fn_sig_entry_ix},
    resolve_builtin_impl, FUNCTION_ALIASES,
  },
  call_infer::{resolve_literal_call, resolve_operator, resolve_pipeline, ArgKey},
  map_key_from_value, match_binop_by_arg_types,
  resolve::resolve_global,
  seq::ArrayLitBuilder,
  ty::{AbstractType, TypeHint},
  type_infer::infer_expr,
  ArgType, Callable, Closure, ErrorStack, EvalCtx, Program, Scope, Sym, Value, Vec2, Vec3,
};

/// This is essentially a `-ffast-math` flag for the optimizer's constant folding of associative
/// operations.  It allows re-ordering of floating point operations which can technically create
/// slightly different results in some cases.  For almost everything done in Geoscript/Geotoy, it's
/// unlikely to matter though.
const FLOAT_ASSOC_FOLDING_ENABLED: bool = true;

/// Which pieces of ambient interpreter state a hashed computation transitively consumes.
/// `pins` collects every input hashed by address: the entry keeps them alive so a freed
/// allocation can't be recycled under a still-live key.
#[derive(Default)]
struct Uses {
  rng: bool,
  pins: Vec<Value>,
}

pub(crate) struct ConstEvalCacheLookup {
  key: u128,
  uses: Uses,
  prints_start: usize,
  async_deps_clock: u64,
  /// Set by a miss: the cost clock the value's computation starts from.
  started: Cell<Option<(f64, f64)>>,
}

impl ConstEvalCacheLookup {
  pub(crate) fn started_ms(&self) -> Option<f64> {
    self.started.get().map(|(t0, _)| t0)
  }
}

fn const_eval_cache_lookup_with(
  ctx: &EvalCtx,
  allow_rng_const_eval: bool,
  hash_fn: impl FnOnce(&mut SipHasher, &mut Uses) -> Option<()>,
) -> Option<ConstEvalCacheLookup> {
  let mut hasher = SipHasher::new_with_keys(0, 0);
  let mut uses = Uses::default();
  hash_fn(&mut hasher, &mut uses)?;
  if uses.rng {
    if !allow_rng_const_eval {
      return None;
    }
    let rng_state = ctx.rng_state();
    hash_rng_state(&mut hasher, &rng_state);
  }
  // The angle thresholds are constant for a run, so keying every fold on them keeps entries
  // from runs with different thresholds apart without tracking which folds read them.
  let (sharp, curve) = ctx.ambient_settings();
  (sharp.to_bits(), curve.to_bits()).hash(&mut hasher);
  let key = hasher.finish128().as_u128();
  Some(ConstEvalCacheLookup {
    key,
    uses,
    prints_start: ctx.prints.borrow().len(),
    async_deps_clock: crate::async_dep_clock(),
    started: Cell::new(None),
  })
}

/// True when executing this fold would consume ambient state the optimizer can no longer prove
/// matches runtime state (see the `fold_*` flags on `EvalCtx`).  An unhashable computation
/// (`lookup` = None) is blocked conservatively whenever any tracking has broken down.
fn ambient_fold_blocked(ctx: &EvalCtx, lookup: &Option<ConstEvalCacheLookup>) -> bool {
  match lookup {
    Some(l) => l.uses.rng && ctx.fold_rng_unknown.get(),
    None => ctx.fold_rng_unknown.get(),
  }
}

pub(crate) fn const_eval_cache_get(ctx: &EvalCtx, lookup: &ConstEvalCacheLookup) -> Option<Value> {
  const_eval_cache_get_at(ctx, lookup, &Vec::new)
}

/// A warning the computation located at one of `nodes()` replays at that node's current
/// location: a hit means the folded call is structurally the same, wherever it now sits. Any
/// other print replays verbatim.
fn const_eval_cache_get_at(
  ctx: &EvalCtx,
  lookup: &ConstEvalCacheLookup,
  nodes: &dyn Fn() -> Vec<SourceLoc>,
) -> Option<Value> {
  let Some(hit) = ctx.const_eval_cache.borrow_mut().get(lookup.key) else {
    lookup.started.set(Some(ctx.cache_cost_clock()));
    return None;
  };
  if let Some(rng_end_state) = hit.rng_end_state {
    ctx.set_rng_state(rng_end_state);
  }
  let nodes = if hit.sites.is_empty() {
    Vec::new()
  } else {
    nodes()
  };
  for (i, msg) in hit.prints.into_iter().enumerate() {
    let site = hit.sites.iter().find(|(p, _)| *p as usize == i);
    match (
      site.and_then(|(_, k)| nodes.get(*k as usize)),
      crate::parse_warning(&msg),
    ) {
      (Some(&node), Some((.., text))) => ctx.push_warning(node, text),
      _ => ctx.push_print(msg),
    }
  }
  crate::or_async_dep_bit(hit.async_deps);
  Some(hit.value)
}

pub(crate) fn const_eval_cache_store(ctx: &EvalCtx, lookup: ConstEvalCacheLookup, value: Value) {
  const_eval_cache_store_at(ctx, lookup, value, &Vec::new)
}

fn const_eval_cache_store_at(
  ctx: &EvalCtx,
  lookup: ConstEvalCacheLookup,
  value: Value,
  nodes: &dyn Fn() -> Vec<SourceLoc>,
) {
  let prints = ctx
    .prints
    .borrow()
    .get(lookup.prints_start..)
    .unwrap_or_default()
    .to_vec();
  let mut sites = Vec::new();
  if prints.iter().any(|p| crate::parse_warning(p).is_some()) {
    let nodes = nodes();
    for (i, (module, line, col, _)) in prints
      .iter()
      .enumerate()
      .filter_map(|(i, p)| Some((i, crate::parse_warning(p)?)))
    {
      let at = |&n: &SourceLoc| {
        ctx.resolve_loc(n) == (line, col)
          && ctx.loc_module(n).flatten().unwrap_or_default() == module
      };
      if let Some(k) = nodes.iter().position(at) {
        sites.push((i as u32, k as u32));
      }
    }
  }
  let rng_end_state = if lookup.uses.rng {
    Some(ctx.rng_state())
  } else {
    None
  };
  ctx.const_eval_cache.borrow_mut().insert(
    lookup.key,
    value,
    rng_end_state,
    lookup.uses.pins,
    (prints, sites),
    crate::async_deps_since(lookup.async_deps_clock),
    lookup.started.get().map_or(0., |s| ctx.cache_cost_since(s)),
  );
}

/// Every node location under `callee`'s body and `exprs`, closure literals included, in an order
/// fixed by the structure the cache key hashes.
fn node_locs(callee: Option<&Callable>, exprs: &[&Expr]) -> Vec<SourceLoc> {
  fn closure(c: &Callable, out: &mut Vec<SourceLoc>, seen: &mut FxHashSet<*const ClosureBody>) {
    if let Callable::Closure(c) = c {
      if seen.insert(Rc::as_ptr(&c.body)) {
        (c.body.0.iter().flat_map(|s| s.exprs())).for_each(|e| expr(e, out, seen));
      }
    }
  }
  fn expr(e: &Expr, out: &mut Vec<SourceLoc>, seen: &mut FxHashSet<*const ClosureBody>) {
    e.traverse(&mut |e| {
      out.push(e.loc());
      if let Expr::Literal {
        value: Value::Callable(c),
        ..
      } = e
      {
        closure(c, out, seen);
      }
    });
  }
  let (mut out, mut seen) = (Vec::new(), FxHashSet::default());
  callee
    .into_iter()
    .for_each(|c| closure(c, &mut out, &mut seen));
  exprs.iter().for_each(|e| expr(e, &mut out, &mut seen));
  out
}

/// Key for memoizing a pure builtin call made at runtime, where the fold couldn't reach it
/// (inside an effectful closure, behind a dynamic branch).  Only calls taking a mesh or texture
/// the cache already holds qualify: those are the expensive ones, their inputs keep the same
/// address next run, and scalar-only calls pay nothing beyond the scan.
pub(crate) fn runtime_memo_lookup(
  ctx: &EvalCtx,
  callable: &Rc<Callable>,
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Option<ConstEvalCacheLookup> {
  let held = |v: &Value| {
    let addr = match v {
      Value::Mesh(mesh) => Rc::as_ptr(mesh) as usize,
      Value::Texture(tex) => Rc::as_ptr(tex) as usize,
      Value::Sequence(seq) => Rc::as_ptr(seq) as *const () as usize,
      Value::Map(map) => Rc::as_ptr(map) as usize,
      Value::Callable(callable) => Rc::as_ptr(callable) as usize,
      Value::Path(path) => Rc::as_ptr(path) as usize,
      _ => return true,
    };
    ctx.const_eval_cache.borrow().holds(addr)
  };
  let vals = || args.iter().chain(kwargs.values());
  // A call made from inside a fold pass is already cached under that fold's own key.
  if !vals().any(|v| matches!(v, Value::Mesh(_) | Value::Texture(_)) && held(v))
    || CLOSURE_EFFECT_MEMO_DEPTH.get() > 0
    || !is_known_rng_free_callable(callable)
    || vals().any(|v| arg_blocks_const_eval(v, false))
  {
    return None;
  }
  let lookup = const_eval_cache_lookup_with(ctx, false, |hasher, uses| {
    "runtime".hash(hasher);
    hash_callable(callable, hasher, uses, ExprHashConfig::const_eval_value())?;
    args.len().hash(hasher);
    for arg in args {
      hash_value(arg, hasher, uses)?;
    }
    let mut keys = kwargs.keys().copied().collect::<Vec<_>>();
    keys.sort_by_key(|k| k.0);
    for key in keys {
      key.hash(hasher);
      hash_value(&kwargs[&key], hasher, uses)?;
    }
    Some(())
  })?;
  // Every input keyed by address has to be one the cache keeps alive: anything else is
  // rebuilt at a new address next run, so its entry could never hit.
  lookup.uses.pins.iter().all(held).then_some(lookup)
}

pub(crate) fn can_const_eval_callable(callable: &Callable, allow_rng_const_eval: bool) -> bool {
  if callable_is_dyn_for_const_eval(callable, allow_rng_const_eval) {
    return false;
  }
  if callable.is_rng_dependent() {
    return allow_rng_const_eval;
  }
  if allow_rng_const_eval {
    return true;
  }
  is_known_rng_free_callable(callable)
}

fn is_known_rng_free_callable(callable: &Callable) -> bool {
  match callable {
    Callable::Builtin { .. } => !callable.is_side_effectful() && !callable.is_rng_dependent(),
    Callable::PartiallyAppliedFn(paf) => {
      is_known_rng_free_callable(&paf.inner)
        && paf
          .args
          .iter()
          .chain(paf.kwargs.values())
          .all(|v| !matches!(v, Value::Callable(c) if !is_known_rng_free_callable(c)))
    }
    Callable::ComposedFn(composed) => composed
      .inner
      .iter()
      .all(|callable| is_known_rng_free_callable(&*callable)),
    Callable::Closure(_) => false,
    Callable::Dynamic { inner, .. } => !inner.is_side_effectful() && !inner.is_rng_dependent(),
  }
}

/// Whether `value` is, or holds anywhere inside it, a callable whose fold-time invocation could
/// run an effect.  Whatever receives a callable may invoke it, and a closure may invoke anything
/// it is handed — an argument, a sequence element, a destructured map field — so every value a
/// fold passes in is searched in full.  Together with the body scan and the capture check in
/// `callable_is_dyn_for_const_eval` this covers every way an effectful callable can reach an
/// invocation, which is what lets the scan treat a call through a param or local as harmless.
fn arg_blocks_const_eval(value: &Value, allow_rng_const_eval: bool) -> bool {
  match value {
    Value::Callable(c) => callable_is_dyn_for_const_eval(c, allow_rng_const_eval),
    Value::Path(p) => p
      .closures()
      .iter()
      .any(|c| callable_is_dyn_for_const_eval(c, allow_rng_const_eval)),
    Value::Sequence(seq) => memo_value_effect(
      value,
      Rc::as_ptr(seq) as *const () as usize,
      allow_rng_const_eval,
      || seq_blocks_const_eval(seq, allow_rng_const_eval),
    ),
    Value::Map(map) => {
      map_holds_callable(map)
        && memo_value_effect(
          value,
          Rc::as_ptr(map) as usize,
          allow_rng_const_eval,
          || {
            map
              .values()
              .any(|v| arg_blocks_const_eval(v, allow_rng_const_eval))
          },
        )
    }
    _ => false,
  }
}

/// Memoizes a heap value's effect search for the rest of the fold pass; outside one (runtime
/// callers) nothing would clear it, so it isn't used.
fn memo_value_effect(
  value: &Value,
  addr: usize,
  allow_rng: bool,
  compute: impl FnOnce() -> bool,
) -> bool {
  if CLOSURE_EFFECT_MEMO_DEPTH.get() == 0 {
    return compute();
  }
  let key = (addr, allow_rng);
  if let Some(hit) = VALUE_EFFECT_MEMO.with(|m| m.borrow().get(&key).map(|e| e.1)) {
    return hit;
  }
  let blocks = compute();
  VALUE_EFFECT_MEMO.with(|m| m.borrow_mut().insert(key, (value.clone(), blocks)));
  blocks
}

fn value_holds_callable(value: &Value) -> bool {
  match value {
    Value::Callable(_) => true,
    Value::Path(path) => !path.closures().is_empty(),
    Value::Sequence(seq) => match crate::seq_as_eager(&**seq) {
      Some(eager) => *eager
        .holds_callable
        .get_or_init(|| eager.inner.iter().any(value_holds_callable)),
      None => true,
    },
    Value::Map(map) => map_holds_callable(map),
    _ => false,
  }
}

fn map_holds_callable(map: &crate::ValueMap) -> bool {
  *map
    .holds_callable
    .get_or_init(|| map.values().any(value_holds_callable))
}

fn seq_blocks_const_eval(seq: &Rc<dyn crate::Sequence>, allow_rng: bool) -> bool {
  match crate::seq_as_eager(&**seq) {
    Some(eager) => {
      *eager
        .holds_callable
        .get_or_init(|| eager.inner.iter().any(value_holds_callable))
        && eager
          .inner
          .iter()
          .any(|v| arg_blocks_const_eval(v, allow_rng))
    }
    None => seq
      .consumption_deps()
      .is_none_or(|vals| vals.iter().any(|v| arg_blocks_const_eval(v, allow_rng))),
  }
}

thread_local! {
  static CLOSURE_EFFECT_MEMO: RefCell<FxHashMap<(usize, bool), (Rc<ClosureBody>, bool)>> =
    RefCell::new(FxHashMap::default());
  static CLOSURE_EFFECT_MEMO_DEPTH: Cell<usize> = const { Cell::new(0) };
  static VALUE_EFFECT_MEMO: RefCell<FxHashMap<(usize, bool), (Value, bool)>> =
    RefCell::new(FxHashMap::default());
}

/// Bounds the lifetime of `CLOSURE_EFFECT_MEMO` to the outermost active optimization.  Entries pin
/// an `Rc<ClosureBody>`, and the eval-time entry points (`grad`/`deriv`, SDF guards) run once per
/// call rather than once per program, so without this the memo grows for the life of the thread.
/// Nesting is real — a folded `grad(...)` optimizes a synthesized body from inside a fold pass — so
/// only the outermost scope may clear.
struct ClosureEffectMemoScope;

impl ClosureEffectMemoScope {
  fn enter() -> Self {
    CLOSURE_EFFECT_MEMO_DEPTH.with(|d| d.set(d.get() + 1));
    Self
  }
}

impl Drop for ClosureEffectMemoScope {
  fn drop(&mut self) {
    let remaining = CLOSURE_EFFECT_MEMO_DEPTH.with(|d| {
      let next = d.get() - 1;
      d.set(next);
      next
    });
    if remaining == 0 {
      CLOSURE_EFFECT_MEMO.with(|m| m.borrow_mut().clear());
      VALUE_EFFECT_MEMO.with(|m| m.borrow_mut().clear());
      SEQ_USES_MEMO.with(|m| m.borrow_mut().clear());
    }
  }
}

fn closure_body_memo(closure: &Closure, allow_rng: bool, compute: impl FnOnce() -> bool) -> bool {
  let key = (Rc::as_ptr(&closure.body) as usize, allow_rng);
  if let Some(hit) = CLOSURE_EFFECT_MEMO.with(|m| m.borrow().get(&key).map(|(_, v)| *v)) {
    return hit;
  }
  let val = compute();
  CLOSURE_EFFECT_MEMO.with(|m| m.borrow_mut().insert(key, (Rc::clone(&closure.body), val)));
  val
}

/// A callable whose fold-time invocation could run an effect the runtime owns.  RNG-dependent
/// callables are permitted when `allow_rng_const_eval` (draws are state-hashed by the cache).
/// Closures are judged by their bodies: ambient/prelude closures are runtime-minted with no
/// purity gate, so the blanket `is_side_effectful(Closure) = false` can't be trusted here.
fn callable_is_dyn_for_const_eval(callable: &Callable, allow_rng_const_eval: bool) -> bool {
  match callable {
    Callable::Closure(closure) => {
      closure_body_memo(closure, allow_rng_const_eval, || {
        closure.params.iter().any(|p| {
          p.default_val
            .as_ref()
            .is_some_and(|dv| expr_contains_fold_unsafe_effects(dv, allow_rng_const_eval))
        }) || stmts_contain_fold_unsafe_effects(&closure.body.0, allow_rng_const_eval)
      }) || closure
        .captures
        .iter()
        .any(|v| arg_blocks_const_eval(v, allow_rng_const_eval))
    }
    Callable::PartiallyAppliedFn(paf) => {
      callable_is_dyn_for_const_eval(&paf.inner, allow_rng_const_eval)
        || paf
          .args
          .iter()
          .chain(paf.kwargs.values())
          .any(|v| arg_blocks_const_eval(v, allow_rng_const_eval))
    }
    Callable::ComposedFn(composed) => composed
      .inner
      .iter()
      .any(|c| callable_is_dyn_for_const_eval(c, allow_rng_const_eval)),
    _ => {
      if callable.is_side_effectful() {
        !(allow_rng_const_eval && callable.is_rng_dependent())
      } else {
        false
      }
    }
  }
}

/// True when these statements name an effectful callable: as a callee, or as a literal value
/// (which anything it is handed to may invoke).  Purely structural — the fold walk has already
/// rewritten every const name to a literal.  A callee that is still a name is a param or local
/// of the code being scanned, whose value can only have come from a literal here or from
/// outside: a capture (checked on the closure value) or an argument (checked by whoever folds
/// the call).  See `arg_blocks_const_eval`.
fn stmts_contain_fold_unsafe_effects(stmts: &[Statement], allow_rng_const_eval: bool) -> bool {
  stmts.iter().any(|stmt| {
    stmt
      .exprs()
      .any(|expr| expr_contains_fold_unsafe_effects(expr, allow_rng_const_eval))
  })
}

fn expr_contains_fold_unsafe_effects(expr: &Expr, allow_rng: bool) -> bool {
  match expr {
    Expr::Call {
      call:
        FunctionCall {
          target,
          args,
          kwargs,
          target_res: _,
        },
      ..
    } => {
      let target_unsafe = match target {
        FunctionCallTarget::Literal(callable) => {
          callable_is_dyn_for_const_eval(callable, allow_rng)
        }
        FunctionCallTarget::Name(_) => false,
      };
      target_unsafe
        || args
          .iter()
          .any(|a| expr_contains_fold_unsafe_effects(a, allow_rng))
        || kwargs
          .values()
          .any(|a| expr_contains_fold_unsafe_effects(a, allow_rng))
    }
    Expr::BinOp { lhs, rhs, .. } => {
      expr_contains_fold_unsafe_effects(lhs, allow_rng)
        || expr_contains_fold_unsafe_effects(rhs, allow_rng)
    }
    Expr::PrefixOp { expr, .. } => expr_contains_fold_unsafe_effects(expr, allow_rng),
    Expr::Range { start, end, .. } => {
      expr_contains_fold_unsafe_effects(start, allow_rng)
        || end
          .as_ref()
          .is_some_and(|e| expr_contains_fold_unsafe_effects(e, allow_rng))
    }
    Expr::StaticFieldAccess { lhs, .. } => expr_contains_fold_unsafe_effects(lhs, allow_rng),
    Expr::FieldAccess {
      lhs, field, field2, ..
    } => {
      expr_contains_fold_unsafe_effects(lhs, allow_rng)
        || expr_contains_fold_unsafe_effects(field, allow_rng)
        || field2
          .as_ref()
          .is_some_and(|f2| expr_contains_fold_unsafe_effects(f2, allow_rng))
    }
    Expr::Closure { params, body, .. } => {
      params.iter().any(|p| {
        p.default_val
          .as_ref()
          .is_some_and(|dv| expr_contains_fold_unsafe_effects(dv, allow_rng))
      }) || stmts_contain_fold_unsafe_effects(&body.0, allow_rng)
    }
    // A higher-order callee is pure itself but runs whatever callable it's handed, and an
    // argument callable isn't part of the fold's cache key — so an effectful one anywhere in
    // the expression has to block the fold outright.
    Expr::Literal { value, .. } => arg_blocks_const_eval(value, allow_rng),
    Expr::Ident { .. } => false,
    Expr::ArrayLiteral { elements, .. } => elements
      .iter()
      .any(|e| expr_contains_fold_unsafe_effects(&e.expr, allow_rng)),
    Expr::MapLiteral { entries, .. } => entries.iter().any(|entry| match entry {
      MapLiteralEntry::KeyValue { value, .. } => {
        expr_contains_fold_unsafe_effects(value, allow_rng)
      }
      MapLiteralEntry::Computed { key, value } => {
        expr_contains_fold_unsafe_effects(key, allow_rng)
          || expr_contains_fold_unsafe_effects(value, allow_rng)
      }
      MapLiteralEntry::Splat { expr } => expr_contains_fold_unsafe_effects(expr, allow_rng),
    }),
    Expr::Conditional {
      cond,
      then,
      else_if_exprs,
      else_expr,
      ..
    } => {
      expr_contains_fold_unsafe_effects(cond, allow_rng)
        || expr_contains_fold_unsafe_effects(then, allow_rng)
        || else_if_exprs.iter().any(|(c, e)| {
          expr_contains_fold_unsafe_effects(c, allow_rng)
            || expr_contains_fold_unsafe_effects(e, allow_rng)
        })
        || else_expr
          .as_ref()
          .is_some_and(|e| expr_contains_fold_unsafe_effects(e, allow_rng))
    }
    Expr::Block { statements, .. } => stmts_contain_fold_unsafe_effects(statements, allow_rng),
  }
}

/// Fast reject for the speculative folds, run before paying the statement clone + standalone
/// resolution: a name read at this nesting level (nested closures excluded — their params
/// would alias), not bound by the fold subject itself (params / statement-level
/// assignments), yet bound in the enclosing tracker is certain to resolve as a capture the
/// shadow guard refuses.  Only ever skips folds the precise path would reject anyway, except
/// for exotic nested-block shadows of tracker-bound names, which skip conservatively.
fn reads_tracker_bound_free_name(
  stmts: &[Statement],
  params: &[ClosureArg],
  local_scope: &ScopeTracker,
) -> bool {
  let mut bound = fxhash::FxHashSet::default();
  for param in params {
    for ident in param.ident.iter_idents() {
      bound.insert(ident);
    }
  }
  for stmt in stmts {
    match stmt {
      Statement::Assignment { name, .. } => {
        bound.insert(*name);
      }
      Statement::DestructureAssignment { lhs, .. } => {
        for ident in lhs.iter_idents() {
          bound.insert(ident);
        }
      }
      _ => {}
    }
  }
  stmts
    .iter()
    .any(|stmt| stmt.exprs().any(|e| expr_reads_hit(e, &bound, local_scope)))
}

fn expr_reads_hit(expr: &Expr, bound: &fxhash::FxHashSet<Sym>, local_scope: &ScopeTracker) -> bool {
  let hit = |e: &Expr| expr_reads_hit(e, bound, local_scope);
  match expr {
    Expr::Ident { name, .. } => !bound.contains(name) && local_scope.has(*name),
    Expr::Closure { .. } | Expr::Literal { .. } => false,
    Expr::BinOp { lhs, rhs, .. } => hit(lhs) || hit(rhs),
    Expr::PrefixOp { expr, .. } => hit(expr),
    Expr::Range { start, end, .. } => hit(start) || end.as_ref().is_some_and(|e| hit(&*e)),
    Expr::StaticFieldAccess { lhs, .. } => hit(lhs),
    Expr::FieldAccess {
      lhs, field, field2, ..
    } => hit(lhs) || hit(field) || field2.as_ref().is_some_and(|f2| hit(f2)),
    Expr::Call {
      call: FunctionCall { args, kwargs, .. },
      ..
    } => args.iter().any(&hit) || kwargs.values().any(&hit),
    Expr::ArrayLiteral { elements, .. } => elements.iter().any(|e| hit(&e.expr)),
    Expr::MapLiteral { entries, .. } => entries.iter().any(|entry| match entry {
      MapLiteralEntry::KeyValue { value, .. } => hit(value),
      MapLiteralEntry::Computed { key, value } => hit(key) || hit(value),
      MapLiteralEntry::Splat { expr } => hit(expr),
    }),
    Expr::Conditional {
      cond,
      then,
      else_if_exprs,
      else_expr,
      ..
    } => {
      hit(cond)
        || hit(then)
        || else_if_exprs.iter().any(|(c, e)| hit(c) || hit(e))
        || else_expr.as_ref().is_some_and(|e| hit(&*e))
    }
    Expr::Block { statements, .. } => statements
      .iter()
      .any(|stmt| stmt.exprs().any(|e| expr_reads_hit(e, bound, local_scope))),
  }
}

const RNG_SEED_SETTER: &str = "set_rng_seed";

/// `set_rng_seed` mutates the rng stream other builtins consume.  The const-folding pass executes
/// analyzable top-level calls at fold time so the fold-time stream tracks runtime statement
/// order; anything it can't analyze flips `EvalCtx::fold_rng_unknown` instead.
fn is_rng_seed_setter(callable: &Callable) -> bool {
  match callable {
    Callable::Builtin { fn_entry_ix, .. } => fn_sigs().entries[*fn_entry_ix].0 == RNG_SEED_SETTER,
    Callable::PartiallyAppliedFn(paf) => is_rng_seed_setter(&paf.inner),
    Callable::ComposedFn(composed) => composed.inner.iter().any(|c| is_rng_seed_setter(c)),
    _ => false,
  }
}

fn rng_seed_setter() -> Rc<Callable> {
  Rc::new(Callable::Builtin {
    fn_entry_ix: get_builtin_fn_sig_entry_ix(RNG_SEED_SETTER).unwrap(),
    fn_impl: resolve_builtin_impl(RNG_SEED_SETTER),
    pre_resolved_signature: None,
    sig_cache: Default::default(),
  })
}

/// Whether invoking this callable during a fold could consume the RNG stream, forcing the stream
/// state into the cache key.  Precise for builtins and the partial/composed wrappers over them;
/// conservative for closures (whose bodies are tracked separately by the hash walk) and dynamic
/// callables (which may wrap arbitrary user code).
///
/// Precision matters beyond key size: a `true` here suppresses the cache lookup entirely inside
/// nested scopes, where `allow_rng_const_eval` is false.
fn callable_requires_rng_state(callable: &Callable) -> bool {
  match callable {
    Callable::Builtin { .. } => callable.is_rng_dependent(),
    Callable::PartiallyAppliedFn(paf) => {
      callable_requires_rng_state(&paf.inner)
        || paf
          .args
          .iter()
          .chain(paf.kwargs.values())
          .any(value_requires_rng_state)
    }
    Callable::ComposedFn(composed) => composed
      .inner
      .iter()
      .any(|c| callable_requires_rng_state(c)),
    Callable::Closure(_) => true,
    // trusted self-report, mirroring `is_known_rng_free_callable`; the trait requires impls
    // to answer
    Callable::Dynamic { inner, .. } => inner.is_rng_dependent(),
  }
}

fn value_requires_rng_state(value: &Value) -> bool {
  match value {
    Value::Callable(c) => callable_requires_rng_state(c),
    Value::Path(p) => p.closures().iter().any(|c| callable_requires_rng_state(c)),
    Value::Sequence(seq) => seq_consumption_draws_rng(seq),
    Value::Map(m) => map_holds_callable(m) && m.values().any(value_requires_rng_state),
    _ => false,
  }
}

fn hash_rng_state(hasher: &mut SipHasher, rng_state: &Pcg32) {
  // `Pcg32` has a custom `Debug` impl that hides its internal state and no
  // public accessors for it, so fingerprint by pulling bits from a clone.
  let mut clone = rng_state.clone();
  clone.next_u64().hash(hasher);
  clone.next_u64().hash(hasher);
}

#[derive(Clone, Copy)]
struct ExprHashConfig {
  // Whether to track RNG usage (for const eval caching).
  // When true, sets `Uses::rng` when encountering RNG-dependent callables.
  track_rng: bool,
  // Whether to allow dynamic expressions (Ident, Conditional, Block, etc.).
  // When false, returns None for expressions that cannot be const-evaluated.
  allow_dynamic: bool,
}

impl ExprHashConfig {
  // Config for const eval caching: tracks RNG, rejects dynamic expressions.
  const fn const_eval() -> Self {
    Self {
      track_rng: true,
      allow_dynamic: false,
    }
  }

  // Structural traversal that still tracks ambient-state usage — for hashing callable *values*
  // (closure args etc.) whose bodies contain dynamic exprs but whose rng/settings reads must
  // influence the enclosing fold's cache key and gating.
  const fn const_eval_value() -> Self {
    Self {
      track_rng: true,
      allow_dynamic: true,
    }
  }
}

/// Unified expression hasher that handles both const eval and structural hashing modes.
fn hash_expr(
  expr: &Expr,
  hasher: &mut SipHasher,
  uses: &mut Uses,
  config: ExprHashConfig,
) -> Option<()> {
  std::mem::discriminant(expr).hash(hasher);
  match expr {
    Expr::BinOp {
      op,
      lhs,
      rhs,
      pre_resolved_def_ix,
      ..
    } => {
      std::mem::discriminant(op).hash(hasher);
      pre_resolved_def_ix.hash(hasher);
      hash_expr(lhs, hasher, uses, config)?;
      hash_expr(rhs, hasher, uses, config)?;
      Some(())
    }
    Expr::PrefixOp {
      op, expr: inner, ..
    } => {
      std::mem::discriminant(op).hash(hasher);
      hash_expr(inner, hasher, uses, config)
    }
    Expr::Range {
      start,
      end,
      inclusive,
      ..
    } => {
      inclusive.hash(hasher);
      hash_expr(start, hasher, uses, config)?;
      std::mem::discriminant(end).hash(hasher);
      if let Some(end) = end {
        hash_expr(end, hasher, uses, config)?;
      }
      Some(())
    }
    Expr::StaticFieldAccess { lhs, field, .. } => {
      field.hash(hasher);
      hash_expr(lhs, hasher, uses, config)
    }
    Expr::FieldAccess {
      lhs, field, field2, ..
    } => {
      hash_expr(lhs, hasher, uses, config)?;
      hash_expr(field, hasher, uses, config)?;
      field2.is_some().hash(hasher);
      match field2 {
        Some(f2) => hash_expr(f2, hasher, uses, config),
        None => Some(()),
      }
    }
    Expr::Call {
      call:
        FunctionCall {
          target,
          args,
          kwargs,
          target_res: _,
        },
      ..
    } => {
      std::mem::discriminant(target).hash(hasher);
      match target {
        FunctionCallTarget::Literal(callable) => {
          hash_callable(callable, hasher, uses, config)?;
          // a closure's rng usage was just tracked precisely by the body walk
          if config.track_rng
            && !matches!(&**callable, Callable::Closure(_))
            && callable_requires_rng_state(callable)
          {
            uses.rng = true;
          }
        }
        FunctionCallTarget::Name(name) => {
          if !config.allow_dynamic {
            return None;
          }
          name.hash(hasher);
          // An unresolved call target could invoke anything at runtime.
          if config.track_rng {
            uses.rng = true;
          }
        }
      }
      args.len().hash(hasher);
      for arg in args {
        hash_expr(arg, hasher, uses, config)?;
      }
      let mut keys = kwargs.keys().copied().collect::<Vec<_>>();
      keys.sort_by_key(|k| k.0);
      for key in keys {
        key.hash(hasher);
        let expr = kwargs.get(&key)?;
        hash_expr(expr, hasher, uses, config)?;
      }
      Some(())
    }
    Expr::Closure {
      params,
      body,
      return_type_hint,
      ..
    } => {
      if !config.allow_dynamic {
        return None;
      }
      hash_closure_parts(params, body, return_type_hint, hasher, uses, config)
    }
    Expr::Ident { name, .. } => {
      if !config.allow_dynamic {
        return None;
      }
      name.hash(hasher);
      Some(())
    }
    Expr::ArrayLiteral {
      elements: elems, ..
    } => {
      elems.len().hash(hasher);
      for elem in elems {
        elem.splat.hash(hasher);
        hash_expr(&elem.expr, hasher, uses, config)?;
      }
      Some(())
    }
    Expr::MapLiteral { entries, .. } => {
      entries.len().hash(hasher);
      for entry in entries {
        std::mem::discriminant(entry).hash(hasher);
        match entry {
          MapLiteralEntry::KeyValue { key, value } => {
            key.hash(hasher);
            hash_expr(value, hasher, uses, config)?;
          }
          MapLiteralEntry::Computed { key, value } => {
            hash_expr(key, hasher, uses, config)?;
            hash_expr(value, hasher, uses, config)?;
          }
          MapLiteralEntry::Splat { expr } => {
            hash_expr(expr, hasher, uses, config)?;
          }
        }
      }
      Some(())
    }
    Expr::Literal { value, .. } => hash_value(value, hasher, uses),
    Expr::Conditional {
      cond,
      then,
      else_if_exprs,
      else_expr,
      ..
    } => {
      if !config.allow_dynamic {
        return None;
      }
      hash_expr(cond, hasher, uses, config)?;
      hash_expr(then, hasher, uses, config)?;
      else_if_exprs.len().hash(hasher);
      for (cond, expr) in else_if_exprs {
        hash_expr(cond, hasher, uses, config)?;
        hash_expr(expr, hasher, uses, config)?;
      }
      std::mem::discriminant(else_expr).hash(hasher);
      if let Some(expr) = else_expr {
        hash_expr(expr, hasher, uses, config)?;
      }
      Some(())
    }
    Expr::Block { statements, .. } => {
      if !config.allow_dynamic {
        return None;
      }
      statements.len().hash(hasher);
      for stmt in statements {
        hash_statement(stmt, hasher, uses, config)?;
      }
      Some(())
    }
  }
}

fn hash_destructure_pattern(pattern: &DestructurePattern, hasher: &mut SipHasher) -> Option<()> {
  std::mem::discriminant(pattern).hash(hasher);
  match pattern {
    DestructurePattern::Ident(ident, _) => {
      ident.hash(hasher);
      Some(())
    }
    DestructurePattern::Array(items) => {
      items.len().hash(hasher);
      for item in items {
        hash_destructure_pattern(item, hasher)?;
      }
      Some(())
    }
    DestructurePattern::Map(map) => {
      map.len().hash(hasher);
      for (key, value) in map {
        key.hash(hasher);
        hash_destructure_pattern(value, hasher)?;
      }
      Some(())
    }
  }
}

fn hash_closure_arg(
  arg: &ClosureArg,
  hasher: &mut SipHasher,
  uses: &mut Uses,
  config: ExprHashConfig,
) -> Option<()> {
  hash_destructure_pattern(&arg.ident, hasher)?;
  arg.type_hint.hash(hasher);
  std::mem::discriminant(&arg.default_val).hash(hasher);
  if let Some(default_val) = &arg.default_val {
    hash_expr(default_val, hasher, uses, config)?;
  }
  Some(())
}

fn hash_statement(
  stmt: &Statement,
  hasher: &mut SipHasher,
  uses: &mut Uses,
  config: ExprHashConfig,
) -> Option<()> {
  std::mem::discriminant(stmt).hash(hasher);
  match stmt {
    Statement::Assignment {
      name,
      expr,
      type_hint,
      ..
    } => {
      name.hash(hasher);
      type_hint.hash(hasher);
      hash_expr(expr, hasher, uses, config)
    }
    Statement::DestructureAssignment { lhs, rhs, .. } => {
      hash_destructure_pattern(lhs, hasher)?;
      hash_expr(rhs, hasher, uses, config)
    }
    Statement::Expr(expr) => hash_expr(expr, hasher, uses, config),
    Statement::Return { value, .. } => {
      std::mem::discriminant(value).hash(hasher);
      if let Some(expr) = value {
        hash_expr(expr, hasher, uses, config)?;
      }
      Some(())
    }
    Statement::Break { value, .. } => {
      std::mem::discriminant(value).hash(hasher);
      if let Some(expr) = value {
        hash_expr(expr, hasher, uses, config)?;
      }
      Some(())
    }
  }
}

fn hash_closure_parts(
  params: &Rc<Vec<ClosureArg>>,
  body: &Rc<crate::ast::ClosureBody>,
  return_type_hint: &Option<TypeHint>,
  hasher: &mut SipHasher,
  uses: &mut Uses,
  config: ExprHashConfig,
) -> Option<()> {
  params.len().hash(hasher);
  for param in params.iter() {
    hash_closure_arg(param, hasher, uses, config)?;
  }
  return_type_hint.hash(hasher);
  body.0.len().hash(hasher);
  for stmt in body.0.iter() {
    hash_statement(stmt, hasher, uses, config)?;
  }
  Some(())
}

fn hash_call(
  callable: &Rc<Callable>,
  args: &[Expr],
  kwargs: &FxHashMap<Sym, Expr>,
  hasher: &mut SipHasher,
  uses: &mut Uses,
  config: ExprHashConfig,
) -> Option<()> {
  // Hash a marker for function calls
  std::mem::discriminant(&Expr::Call {
    call: FunctionCall {
      target_res: VarRes::Unresolved,
      target: FunctionCallTarget::Literal(Rc::clone(callable)),
      args: Vec::new(),
      kwargs: FxHashMap::default(),
    },
    loc: SourceLoc::default(),
  })
  .hash(hasher);
  std::mem::discriminant(&FunctionCallTarget::Literal(Rc::clone(callable))).hash(hasher);
  // The callee is a resolved value, so hash it like one (mirroring `hash_value`'s Callable
  // arm): closure bodies contain dynamic exprs but hash structurally, with their rng/settings
  // usage tracked precisely by the walk. `config` stays strict for the arg exprs below.
  hash_callable(callable, hasher, uses, ExprHashConfig::const_eval_value())?;
  if config.track_rng && !matches!(&**callable, Callable::Closure(_)) {
    if callable_requires_rng_state(callable) {
      uses.rng = true;
    }
  }
  args.len().hash(hasher);
  for arg in args {
    hash_expr(arg, hasher, uses, config)?;
  }
  let mut keys = kwargs.keys().copied().collect::<Vec<_>>();
  keys.sort_by_key(|k| k.0);
  for key in keys {
    key.hash(hasher);
    let expr = kwargs.get(&key)?;
    hash_expr(expr, hasher, uses, config)?;
  }
  Some(())
}

fn hash_callable(
  callable: &Rc<Callable>,
  hasher: &mut SipHasher,
  uses: &mut Uses,
  config: ExprHashConfig,
) -> Option<()> {
  std::mem::discriminant(&**callable).hash(hasher);
  match &**callable {
    Callable::Builtin {
      fn_entry_ix,
      pre_resolved_signature,
      ..
    } => {
      fn_entry_ix.hash(hasher);
      pre_resolved_signature
        .as_ref()
        .map(|sig| sig.def_ix)
        .hash(hasher);
      Some(())
    }
    Callable::Closure(closure) => {
      hash_closure_parts(
        &closure.params,
        &closure.body,
        &closure.return_type_hint,
        hasher,
        uses,
        config,
      )?;
      if let Some(stamp) = &closure.stamp {
        stamp.params.hash(hasher);
        stamp.ret.hash(hasher);
      }
      // Two closures can share params+body but hold different capture snapshots
      // (e.g. minted by the same const-evaled factory with different args); the
      // captures are as much an input as the args.
      closure.captures.len().hash(hasher);
      for cap in closure.captures.iter() {
        hash_value(cap, hasher, uses)?;
      }
      Some(())
    }
    // Identity is only cross-run-stable for values minted by cached folds; dynamics with
    // a content hash (ramps) key stably even when rebuilt fresh each run (injected inputs).
    Callable::Dynamic { inner, .. } => {
      if inner.content_hash(hasher).is_none() {
        (Rc::as_ptr(callable) as usize).hash(hasher);
        uses.pins.push(Value::Callable(Rc::clone(callable)));
      }
      Some(())
    }
    _ => {
      (Rc::as_ptr(callable) as usize).hash(hasher);
      uses.pins.push(Value::Callable(Rc::clone(callable)));
      Some(())
    }
  }
}

thread_local! {
  static SEQ_USES_MEMO: RefCell<FxHashMap<usize, (Rc<dyn crate::Sequence>, bool)>> =
    RefCell::new(FxHashMap::default());
}

/// Ambient-state usage of a sequence value: everything reachable from its elements or its
/// `consumption_deps` (see `value_consumption_uses`). Memoized per seq allocation for the life
/// of the outermost optimization (`ClosureEffectMemoScope`) since this sits on the fold
/// key-hashing hot path.
fn seq_consumption_uses(seq: &Rc<dyn crate::Sequence>, uses: &mut Uses) {
  let key = Rc::as_ptr(seq) as *const () as usize;
  if let Some(rng) = SEQ_USES_MEMO.with(|m| m.borrow().get(&key).map(|e| e.1)) {
    uses.rng |= rng;
    return;
  }
  let mut own = Uses::default();
  match crate::seq_as_eager(&**seq) {
    Some(eager) => {
      if *eager
        .holds_callable
        .get_or_init(|| eager.inner.iter().any(value_holds_callable))
      {
        eager
          .inner
          .iter()
          .for_each(|v| value_consumption_uses(v, &mut own));
      }
    }
    None => match seq.consumption_deps() {
      Some(deps) => deps
        .iter()
        .for_each(|v| value_consumption_uses(v, &mut own)),
      None => own.rng = true,
    },
  }
  SEQ_USES_MEMO.with(|m| m.borrow_mut().insert(key, (Rc::clone(seq), own.rng)));
  uses.rng |= own.rng;
}

/// Ambient-state use of running anything reachable from `value`: everything it holds, not just
/// what consuming it runs, so a lazy sequence's not-yet-produced elements — built only from its
/// callbacks' code and literals, their captures and partial args, and upstream elements — are
/// covered too.
fn value_consumption_uses(value: &Value, uses: &mut Uses) {
  match value {
    Value::Callable(c) => callable_consumption_uses(c, uses),
    Value::Path(p) => p
      .closures()
      .iter()
      .for_each(|c| callable_consumption_uses(c, uses)),
    Value::Sequence(s) => seq_consumption_uses(s, uses),
    Value::Map(m) if map_holds_callable(m) => {
      m.values().for_each(|v| value_consumption_uses(v, uses))
    }
    _ => {}
  }
}

/// Like `callable_requires_rng_state` but recursing through wrappers so a partial/composed
/// fn over a pure closure stays precise instead of hitting the blanket `Closure => true`.
fn callable_consumption_uses(callable: &Rc<Callable>, uses: &mut Uses) {
  match &**callable {
    // the hash walk reaches its body (literals included) and captures
    Callable::Closure(_) => {
      let mut hasher = SipHasher::new_with_keys(0, 0);
      if hash_callable(
        callable,
        &mut hasher,
        uses,
        ExprHashConfig::const_eval_value(),
      )
      .is_none()
      {
        uses.rng = true;
      }
    }
    Callable::PartiallyAppliedFn(paf) => {
      callable_consumption_uses(&paf.inner, uses);
      for v in paf.args.iter().chain(paf.kwargs.values()) {
        value_consumption_uses(v, uses);
      }
    }
    Callable::ComposedFn(composed) => {
      for inner in composed.inner.iter() {
        callable_consumption_uses(inner, uses);
      }
    }
    _ => {
      uses.rng |= callable_requires_rng_state(callable);
    }
  }
}

fn seq_consumption_draws_rng(seq: &Rc<dyn crate::Sequence>) -> bool {
  let mut uses = Uses::default();
  seq_consumption_uses(seq, &mut uses);
  uses.rng
}

/// Const-eval `collect(<seq_expr>)` through the normal call-fold path (so the materialized
/// elements land in the const-eval cache) for a literal, non-eager, rng-free-to-consume
/// sequence expr. `None` = not applicable.
fn const_eval_collect_seq(
  ctx: &EvalCtx,
  seq_expr: &Expr,
  allow_rng_seq: bool,
) -> Result<Option<Value>, ErrorStack> {
  let Some(seq_val) = seq_expr.as_literal() else {
    return Ok(None);
  };
  let Value::Sequence(seq) = seq_val else {
    return Ok(None);
  };
  if crate::seq_as_eager(&**seq).is_some() || (!allow_rng_seq && seq_consumption_draws_rng(seq)) {
    return Ok(None);
  }
  let Some(Value::Callable(collect)) = resolve_global("collect") else {
    unreachable!("`collect` builtin must resolve");
  };
  let arg_vals = [seq_val.clone()];
  const_eval_call_value(
    ctx,
    &collect,
    std::slice::from_ref(seq_expr),
    &FxHashMap::default(),
    &arg_vals,
    &FxHashMap::default(),
    true,
  )
}

/// `seq | render_texture_stack(...)` etc.: the callee is side-effectful so the call never
/// folds, and a lazy seq argument re-runs its per-element work inside the callee every run —
/// the const cache ends up holding only the unevaluated thunk. Pre-collecting seq args
/// through the fold path caches the computed elements instead. Callers gate to the top-level
/// fold world (closure bodies optimize with rng const-eval disabled, where the collect fold
/// couldn't cache). `print` is exempted: it accepts anything and gains nothing.
///
/// `inputs` is everything the call receives, the seq args included.  A seq whose consumption
/// draws rng is only collected when collecting leaves the draws where the callee would have
/// made them: the callee consumes it whole and in order (`render*`, `for_each`) and nothing
/// else it is handed draws, so no other draw could have interleaved.
fn inject_collects_for_effectful_callee(
  ctx: &EvalCtx,
  callee: &Rc<Callable>,
  inputs: &mut [&mut Expr],
  n_seq_args: usize,
  loc: SourceLoc,
) -> Result<(), ErrorStack> {
  // `for_each` exists to run an effectful callback, which keeps the call from folding too.
  let is_for_each = callable_is_builtin(callee, &FOR_EACH_IX, "for_each");
  if !(callee.is_side_effectful() || is_for_each) || callable_is_builtin(callee, &PRINT_IX, "print")
  {
    return Ok(());
  }
  let draws_rng = |expr: &Expr| {
    let mut uses = Uses::default();
    match expr.as_literal() {
      Some(val) => value_consumption_uses(val, &mut uses),
      None => {
        let mut hasher = SipHasher::new_with_keys(0, 0);
        let config = ExprHashConfig::const_eval_value();
        uses.rng |= hash_expr(expr, &mut hasher, &mut uses, config).is_none();
      }
    }
    uses.rng
  };
  let mut callee_uses = Uses::default();
  callable_consumption_uses(callee, &mut callee_uses);
  let consumes_whole = is_for_each || builtin_name(callee).is_some_and(|n| n.starts_with("render"));
  let allow_rng_seq = consumes_whole
    && !callee_uses.rng
    && inputs.iter().filter(|input| draws_rng(input)).count() == 1;
  for arg in &mut inputs[..n_seq_args] {
    if let Some(collected) = const_eval_collect_seq(ctx, arg, allow_rng_seq).map_err(|err| {
      let (line, col) = ctx.resolve_loc(loc);
      err.with_loc(line, col)
    })? {
      **arg = collected.into_literal_expr(loc);
    }
  }
  Ok(())
}

/// The builtin a callable bottoms out in, through partial application.
fn builtin_name(callable: &Callable) -> Option<&'static str> {
  match callable {
    Callable::Builtin { fn_entry_ix, .. } => Some(fn_sigs().entries[*fn_entry_ix].0),
    Callable::PartiallyAppliedFn(paf) => builtin_name(&paf.inner),
    _ => None,
  }
}

static PRINT_IX: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();
static FOR_EACH_IX: std::sync::OnceLock<Option<usize>> = std::sync::OnceLock::new();

fn callable_is_builtin(
  callable: &Callable,
  ix: &std::sync::OnceLock<Option<usize>>,
  name: &str,
) -> bool {
  matches!(callable, Callable::Builtin { fn_entry_ix, .. }
    if Some(*fn_entry_ix) == *ix.get_or_init(|| get_builtin_fn_sig_entry_ix(name)))
}

fn const_eval_call_value(
  ctx: &EvalCtx,
  callable: &Rc<Callable>,
  args: &[Expr],
  kwargs: &FxHashMap<Sym, Expr>,
  arg_vals: &[Value],
  kwarg_vals: &FxHashMap<Sym, Value>,
  allow_rng_const_eval: bool,
) -> Result<Option<Value>, ErrorStack> {
  if !can_const_eval_callable(callable, allow_rng_const_eval) {
    return Ok(None);
  }
  if arg_vals
    .iter()
    .chain(kwarg_vals.values())
    .any(|v| arg_blocks_const_eval(v, allow_rng_const_eval))
  {
    return Ok(None);
  }

  let cache_lookup = const_eval_cache_lookup_with(ctx, allow_rng_const_eval, |hasher, uses| {
    hash_call(
      callable,
      args,
      kwargs,
      hasher,
      uses,
      ExprHashConfig::const_eval(),
    )
  });
  if ambient_fold_blocked(ctx, &cache_lookup) {
    return Ok(None);
  }
  let nodes = || {
    node_locs(
      Some(callable),
      &args.iter().chain(kwargs.values()).collect::<Vec<_>>(),
    )
  };
  if let Some(lookup) = &cache_lookup {
    if let Some(cached) = const_eval_cache_get_at(ctx, lookup, &nodes) {
      return Ok(Some(cached));
    }
  }

  let evaled = ctx.invoke_callable(callable, arg_vals, kwarg_vals)?;
  if let Some(lookup) = cache_lookup {
    const_eval_cache_store_at(ctx, lookup, evaled.clone(), &nodes);
  }
  Ok(Some(evaled))
}

fn hash_value(value: &Value, hasher: &mut SipHasher, uses: &mut Uses) -> Option<()> {
  std::mem::discriminant(value).hash(hasher);
  match value {
    Value::Nil => {}
    Value::Int(val) => {
      val.hash(hasher);
    }
    Value::Float(val) => {
      val.to_bits().hash(hasher);
    }
    Value::Vec2(val) => {
      val.x.to_bits().hash(hasher);
      val.y.to_bits().hash(hasher);
    }
    Value::Vec3(val) => {
      val.x.to_bits().hash(hasher);
      val.y.to_bits().hash(hasher);
      val.z.to_bits().hash(hasher);
    }
    // Content-hashed despite the box, like `Mat4`: identity hashing a fresh-Rc-per-run
    // value would grow the cache without bound.
    Value::Vec4(val) => {
      val.x.to_bits().hash(hasher);
      val.y.to_bits().hash(hasher);
      val.z.to_bits().hash(hasher);
      val.w.to_bits().hash(hasher);
    }
    Value::Bool(val) => {
      val.hash(hasher);
    }
    Value::String(val) => {
      val.hash(hasher);
    }
    Value::Mesh(mesh) => {
      (Rc::as_ptr(mesh) as usize).hash(hasher);
      uses.pins.push(value.clone());
    }
    Value::Callable(callable) => {
      // Closure bodies are walked with tracking on, so their rng usage propagates precisely;
      // partials and composed fns recurse into what they wrap, dynamics self-report.
      hash_callable(callable, hasher, uses, ExprHashConfig::const_eval_value())?;
      if !matches!(&**callable, Callable::Closure(_)) {
        callable_consumption_uses(callable, uses);
      }
    }
    Value::Sequence(seq) => {
      (Rc::as_ptr(seq) as *const () as usize).hash(hasher);
      uses.pins.push(value.clone());
      seq_consumption_uses(seq, uses);
    }
    Value::Map(map) => {
      (Rc::as_ptr(map) as *const () as usize).hash(hasher);
      uses.pins.push(value.clone());
      value_consumption_uses(value, uses);
    }
    Value::Mat4(mat) => {
      // Hashed by contents rather than `Rc` address: mat4s are cheap to hash and are produced by
      // folded builtin calls, so a fresh pointer every run would grow the cache without bound.
      for elem in mat.as_slice() {
        elem.to_bits().hash(hasher);
      }
    }
    Value::Material(material) => material.hash(hasher),
    Value::Sampler(sampler) => sampler.hash(hasher),
    Value::Sdf2d(sdf) => sdf.content_hash(hasher),
    // Boxed, so every clone has a fresh address; key by content.
    Value::Light(light) => format!("{light:?}").hash(hasher),
    Value::Texture(tex) => {
      (Rc::as_ptr(tex) as usize).hash(hasher);
      uses.pins.push(value.clone());
    }
    // Concrete trees key by content so folds stay stable across runs; lazy ones by identity,
    // with their driving closures walked for rng/settings usage.
    Value::Path(path) => {
      if !path.content_hash(hasher) {
        (Rc::as_ptr(path) as usize).hash(hasher);
        uses.pins.push(value.clone());
      }
      for c in path.closures() {
        uses.rng |= callable_requires_rng_state(&c);
      }
    }
  }
  Some(())
}

fn is_assoc_foldable_literal(val: &Value) -> bool {
  matches!(
    val,
    Value::Int(_) | Value::Float(_) | Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_)
  )
}

fn is_float_assoc_literal(val: &Value) -> bool {
  matches!(
    val,
    Value::Float(_) | Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_)
  )
}

fn expr_requires_float_assoc(ctx: &EvalCtx, local_scope: &ScopeTracker, expr: &Expr) -> bool {
  let mut env = local_scope.build_type_env(ctx);
  match infer_expr(ctx, &mut env, expr).as_single_arg_type() {
    Some(ArgType::Int) => false,
    Some(ArgType::Float | ArgType::Vec2 | ArgType::Vec3 | ArgType::Vec4 | ArgType::Numeric) => true,
    Some(_) => false,
    None => true,
  }
}

fn is_vec_literal(val: &Value) -> bool {
  matches!(val, Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_))
}

/// Mesh is included because `mesh * vec` / `mesh * num` are scales and `mesh + vec` is a
/// translation, which compose multiplicatively and additively — so those chains reassociate
/// soundly.  Mat4 and un-inferable types do not.
fn expr_is_assoc_safe(ctx: &EvalCtx, local_scope: &ScopeTracker, expr: &Expr) -> bool {
  let mut env = local_scope.build_type_env(ctx);
  matches!(
    infer_expr(ctx, &mut env, expr).as_single_arg_type(),
    Some(
      ArgType::Int
        | ArgType::Float
        | ArgType::Numeric
        | ArgType::Vec2
        | ArgType::Vec3
        | ArgType::Vec4
        | ArgType::Mesh
    )
  )
}

fn can_fold_assoc_literals(
  ctx: &EvalCtx,
  local_scope: &ScopeTracker,
  lhs_val: &Value,
  rhs_val: &Value,
  other_expr: &Expr,
) -> bool {
  if !is_assoc_foldable_literal(lhs_val) || !is_assoc_foldable_literal(rhs_val) {
    return false;
  }
  // `*` is only uniformly associative while every operand is a scalar or vector.  `mat4 * vec3` is
  // an affine point transform, so `(M * v) * 2` != `M * (v * 2)`.  A mat4 can only enter such a
  // chain through a vector-typed intermediate (there is no `mat4 * num` overload), so a vector
  // literal is the trigger to type-check the operand being reassociated across.  Scalar-only chains
  // can't reach a mat4 overload and keep folding unconditionally.
  if (is_vec_literal(lhs_val) || is_vec_literal(rhs_val))
    && !expr_is_assoc_safe(ctx, local_scope, other_expr)
  {
    return false;
  }
  if !FLOAT_ASSOC_FOLDING_ENABLED {
    if is_float_assoc_literal(lhs_val)
      || is_float_assoc_literal(rhs_val)
      || expr_requires_float_assoc(ctx, local_scope, other_expr)
    {
      return false;
    }
  }
  true
}

fn fold_associative_literal_chain(
  ctx: &EvalCtx,
  local_scope: &ScopeTracker,
  op: BinOp,
  lhs: &mut Box<Expr>,
  rhs: &mut Box<Expr>,
) -> Result<bool, ErrorStack> {
  if !matches!(op, BinOp::Add | BinOp::Mul) {
    return Ok(false);
  }

  if let Some(lhs_val) = lhs.as_literal().cloned() {
    let lhs_loc = lhs.loc();
    let mut rhs_expr = std::mem::replace(
      rhs,
      Box::new(Expr::Literal {
        value: Value::Nil,
        loc: SourceLoc::default(),
      }),
    );
    let mut changed = false;

    if let Expr::BinOp {
      op: rhs_op,
      lhs: rhs_lhs,
      rhs: rhs_rhs,
      ..
    } = &mut *rhs_expr
    {
      if *rhs_op == op {
        if let Some(rhs_lhs_val) = rhs_lhs.as_literal().cloned() {
          if can_fold_assoc_literals(ctx, local_scope, &lhs_val, &rhs_lhs_val, rhs_rhs.as_ref()) {
            let new_val = op
              .apply(ctx, lhs_val.clone(), rhs_lhs_val.clone(), None)
              .map_err(|err| {
                let (line, col) = ctx.resolve_loc(lhs_loc);
                err.with_loc(line, col)
              })?;
            *lhs = Box::new(new_val.into_literal_expr(lhs_loc));
            rhs_expr = std::mem::replace(
              rhs_rhs,
              Box::new(Expr::Literal {
                value: Value::Nil,
                loc: SourceLoc::default(),
              }),
            );
            changed = true;
          }
        }
      }
    }

    *rhs = rhs_expr;
    if changed {
      return Ok(true);
    }
  }

  if let Some(rhs_val) = rhs.as_literal().cloned() {
    let rhs_loc = rhs.loc();
    let mut lhs_expr = std::mem::replace(
      lhs,
      Box::new(Expr::Literal {
        value: Value::Nil,
        loc: SourceLoc::default(),
      }),
    );
    let mut changed = false;

    if let Expr::BinOp {
      op: lhs_op,
      lhs: lhs_lhs,
      rhs: lhs_rhs,
      ..
    } = &mut *lhs_expr
    {
      if *lhs_op == op {
        if let Some(lhs_rhs_val) = lhs_rhs.as_literal().cloned() {
          if can_fold_assoc_literals(ctx, local_scope, &lhs_rhs_val, &rhs_val, lhs_lhs.as_ref()) {
            let new_val = op
              .apply(ctx, lhs_rhs_val.clone(), rhs_val.clone(), None)
              .map_err(|err| {
                let (line, col) = ctx.resolve_loc(rhs_loc);
                err.with_loc(line, col)
              })?;
            *rhs = Box::new(new_val.into_literal_expr(rhs_loc));
            lhs_expr = std::mem::replace(
              lhs_lhs,
              Box::new(Expr::Literal {
                value: Value::Nil,
                loc: SourceLoc::default(),
              }),
            );
            changed = true;
          }
        }
      }
    }

    *lhs = lhs_expr;
    if changed {
      return Ok(true);
    }
  }

  Ok(false)
}

/// What the enclosing expression knows about how `expr` will be used.
#[derive(Clone, Copy)]
enum Usage<'a> {
  Unknown,
  /// a call that the pipeline will complete with one more positional argument of this type
  Piped(&'a AbstractType),
  /// a closure only ever called with these parameter types
  CalledWith(&'a [AbstractType]),
}

pub(crate) fn optimize_expr<'a>(
  ctx: &EvalCtx,
  local_scope: &'a mut ScopeTracker,
  expr: &mut Expr,
  allow_rng_const_eval: bool,
) -> Result<(), ErrorStack> {
  optimize_expr_used(ctx, local_scope, expr, Usage::Unknown, allow_rng_const_eval)
}

fn optimize_expr_used<'a>(
  ctx: &EvalCtx,
  local_scope: &'a mut ScopeTracker,
  expr: &mut Expr,
  usage: Usage,
  allow_rng_const_eval: bool,
) -> Result<(), ErrorStack> {
  #[cfg(feature = "verify_types")]
  let inferred = (!expr.is_literal()).then(|| {
    let mut env = local_scope.build_type_env(ctx);
    infer_expr(ctx, &mut env, expr)
  });
  fold_constants(ctx, local_scope, expr, usage, allow_rng_const_eval)?;
  #[cfg(feature = "verify_types")]
  if let (Some(ty), Expr::Literal { value, .. }) = (&inferred, &*expr) {
    crate::verify::check_value(ctx, expr.loc(), ty, value, "fold")?;
  }
  Ok(())
}

fn same_arg_type(a: Option<ArgType>, b: Option<ArgType>) -> bool {
  match (a, b) {
    (Some(a), Some(b)) => a.as_bitflags() == b.as_bitflags(),
    _ => false,
  }
}

fn is_scalar_zero(v: &Value) -> bool {
  matches!(v, Value::Int(0)) || matches!(v, Value::Float(f) if *f == 0.)
}

fn is_scalar_one(v: &Value) -> bool {
  matches!(v, Value::Int(1)) || matches!(v, Value::Float(f) if *f == 1.)
}

fn typed_zero(ty: ArgType) -> Option<Value> {
  Some(match ty {
    ArgType::Int => Value::Int(0),
    ArgType::Float | ArgType::Numeric => Value::Float(0.),
    ArgType::Vec2 => Value::Vec2(Vec2::new(0., 0.)),
    ArgType::Vec3 => Value::Vec3(Vec3::zeros()),
    _ => return None,
  })
}

/// Type-preserving algebraic identities (`x±0→x`, `x*1→x`, `x*0→0`, `x/1→x`, `0/x→0`).  Only fires
/// when exactly one operand is a literal, and never changes the result type (so vector widths are
/// preserved).  `x*0→0` / `0/x→0` assume finite operands, matching the optimizer's existing
/// fast-math folding.
fn try_identity_peephole(
  ctx: &EvalCtx,
  scope: &mut ScopeTracker,
  op: BinOp,
  lhs: &Expr,
  rhs: &Expr,
  loc: SourceLoc,
) -> Option<Expr> {
  if !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div) {
    return None;
  }
  let lhs_lit = lhs.as_literal().cloned();
  let rhs_lit = rhs.as_literal().cloned();
  // Both-literal cases are handled exactly by the const-fold path below; skip them here.
  if lhs_lit.is_some() && rhs_lit.is_some() {
    return None;
  }
  if lhs_lit.is_none() && rhs_lit.is_none() {
    return None;
  }
  // Only 0/1 literals can match an identity; bail before the type inference + subtree cloning
  // below, which would otherwise tax every one-literal binop in the program.
  let lit = lhs_lit.as_ref().or(rhs_lit.as_ref()).unwrap();
  let lit_is_zero = is_scalar_zero(lit);
  if !lit_is_zero && !is_scalar_one(lit) {
    return None;
  }

  let infer = |scope: &mut ScopeTracker, e: &Expr| {
    let mut env = scope.build_type_env(ctx);
    infer_expr(ctx, &mut env, e).as_single_arg_type()
  };
  let result_ty = {
    let node = Expr::BinOp {
      op,
      lhs: Box::new(lhs.clone()),
      rhs: Box::new(rhs.clone()),
      pre_resolved_def_ix: None,
      loc,
    };
    infer(scope, &node)
  };

  match op {
    BinOp::Add => {
      if rhs_lit.as_ref().is_some_and(is_scalar_zero) && same_arg_type(infer(scope, lhs), result_ty)
      {
        return Some(lhs.clone());
      }
      if lhs_lit.as_ref().is_some_and(is_scalar_zero) && same_arg_type(infer(scope, rhs), result_ty)
      {
        return Some(rhs.clone());
      }
    }
    BinOp::Sub => {
      if rhs_lit.as_ref().is_some_and(is_scalar_zero) && same_arg_type(infer(scope, lhs), result_ty)
      {
        return Some(lhs.clone());
      }
      if lhs_lit.as_ref().is_some_and(is_scalar_zero) && same_arg_type(infer(scope, rhs), result_ty)
      {
        return Some(Expr::PrefixOp {
          op: PrefixOp::Neg,
          expr: Box::new(rhs.clone()),
          loc,
        });
      }
    }
    BinOp::Mul => {
      if rhs_lit.as_ref().is_some_and(is_scalar_one) && same_arg_type(infer(scope, lhs), result_ty)
      {
        return Some(lhs.clone());
      }
      if lhs_lit.as_ref().is_some_and(is_scalar_one) && same_arg_type(infer(scope, rhs), result_ty)
      {
        return Some(rhs.clone());
      }
      let discarded = if rhs_lit.is_some() { lhs } else { rhs };
      if lit_is_zero && is_effect_free(discarded) {
        if let Some(zero) = result_ty.and_then(typed_zero) {
          return Some(zero.into_literal_expr(loc));
        }
      }
    }
    BinOp::Div => {
      if rhs_lit.as_ref().is_some_and(is_scalar_one) && same_arg_type(infer(scope, lhs), result_ty)
      {
        return Some(lhs.clone());
      }
      if lhs_lit.as_ref().is_some_and(is_scalar_zero) && is_effect_free(rhs) {
        if let Some(zero) = result_ty.and_then(typed_zero) {
          return Some(zero.into_literal_expr(loc));
        }
      }
    }
    _ => {}
  }
  None
}

/// Conservative syntactic check for an operand an identity peephole may discard outright.
fn is_effect_free(expr: &Expr) -> bool {
  match expr {
    Expr::Ident { .. } | Expr::Literal { .. } => true,
    Expr::StaticFieldAccess { lhs, .. } | Expr::PrefixOp { expr: lhs, .. } => is_effect_free(lhs),
    Expr::BinOp { lhs, rhs, .. } => is_effect_free(lhs) && is_effect_free(rhs),
    _ => false,
  }
}

/// Optimize the body of a compiler-synthesized closure (e.g. an autodiff derivative).  Seeds the
/// scope tracker with the closure's params (as args) and captured constants so `optimize_expr`
/// resolves every identifier, then const-folds each statement in order.
pub(crate) fn optimize_synthesized_closure_body(
  ctx: &EvalCtx,
  params: &[ClosureArg],
  captured_consts: &[(Sym, Value)],
  stmts: &mut [Statement],
) -> Result<(), ErrorStack> {
  let _memo_scope = ClosureEffectMemoScope::enter();
  let mut scope = ScopeTracker::default();
  for (sym, val) in captured_consts {
    scope
      .vars
      .entry(*sym)
      .or_insert_with(|| TrackedValue::Const(val.clone()));
  }
  bind_closure_params_into_scope(&mut scope, params);
  for stmt in stmts.iter_mut() {
    optimize_statement(ctx, &mut scope, stmt, false)?;
  }
  Ok(())
}

fn is_closure_literal(expr: &Expr) -> bool {
  matches!(expr, Expr::Closure { .. })
}

/// The parameter types each closure-literal argument of a builtin call will be called with.
/// Empty unless the overload is proven, since another overload may call them differently.
fn callback_param_types(
  ctx: &EvalCtx,
  local_scope: &ScopeTracker,
  callable: &Callable,
  args: &[Expr],
  kwargs: &FxHashMap<Sym, Expr>,
  piped: Option<&AbstractType>,
) -> Vec<(ArgKey, Vec<AbstractType>)> {
  if !matches!(callable, Callable::Builtin { .. })
    || !args.iter().chain(kwargs.values()).any(is_closure_literal)
  {
    return Vec::new();
  }
  let mut env = local_scope.build_type_env(ctx);
  let arg_tys: Vec<_> = args
    .iter()
    .map(|arg| infer_expr(ctx, &mut env, arg))
    .collect();
  let kwarg_tys: Vec<_> = kwargs
    .iter()
    .map(|(name, arg)| (*name, infer_expr(ctx, &mut env, arg)))
    .collect();
  let own = resolve_literal_call(ctx, callable, &arg_tys, &kwarg_tys);
  let resolution = match (piped, &own.return_ty) {
    (None, _) => own,
    (Some(piped), partial @ AbstractType::PartiallyApplied(_)) => {
      resolve_pipeline(ctx, piped, partial)
    }
    _ => return Vec::new(),
  };
  match resolution.matched_signature {
    Some(_) => resolution.callbacks,
    None => Vec::new(),
  }
}

fn fold_constants<'a>(
  ctx: &EvalCtx,
  local_scope: &'a mut ScopeTracker,
  expr: &mut Expr,
  usage: Usage,
  allow_rng_const_eval: bool,
) -> Result<(), ErrorStack> {
  match expr {
    Expr::BinOp {
      op,
      lhs,
      rhs,
      pre_resolved_def_ix,
      loc,
    } => {
      // need to special case short-circuiting logical ops
      let mut did_opt_lhs = false;
      if matches!(op, BinOp::And | BinOp::Or) {
        optimize_expr(ctx, local_scope, lhs, allow_rng_const_eval)?;
        did_opt_lhs = true;

        let lhs_lit_opt = lhs.as_literal();
        if let Some(lhs_lit) = lhs_lit_opt {
          let lhs_bool = match lhs_lit {
            Value::Bool(b) => *b,
            _ => {
              let (line, col) = ctx.resolve_loc(*loc);
              return Err(
                ErrorStack::new(format!(
                  "Left-hand side of logical operator must be a boolean, found: {lhs_lit:?}",
                ))
                .with_loc(line, col),
              );
            }
          };

          match op {
            BinOp::And => {
              if !lhs_bool {
                *expr = Value::Bool(false).into_literal_expr(*loc);
                return Ok(());
              }
            }
            BinOp::Or => {
              if lhs_bool {
                *expr = Value::Bool(true).into_literal_expr(*loc);
                return Ok(());
              }
            }
            _ => unreachable!(),
          }
        }
      }

      if !did_opt_lhs {
        optimize_expr(ctx, local_scope, lhs, allow_rng_const_eval)?;
      }
      let typed_callback = match (*op, &**rhs) {
        (BinOp::Map, rhs) => is_closure_literal(rhs),
        (BinOp::Pipeline, Expr::Call { call, .. }) => call
          .args
          .iter()
          .chain(call.kwargs.values())
          .any(is_closure_literal),
        _ => false,
      };
      let lhs_ty = typed_callback.then(|| {
        let mut env = local_scope.build_type_env(ctx);
        infer_expr(ctx, &mut env, lhs)
      });
      match (*op, &lhs_ty) {
        (BinOp::Map, Some(lhs_ty)) => {
          let mut env = local_scope.build_type_env(ctx);
          let rhs_ty = infer_expr(ctx, &mut env, rhs);
          let mapped = resolve_operator(ctx, "map", &[rhs_ty, lhs_ty.clone()]);
          let params = match (mapped.matched_signature, mapped.callbacks.first()) {
            (Some(_), Some((_, params))) => params.as_slice(),
            _ => &[],
          };
          let usage = Usage::CalledWith(params);
          optimize_expr_used(ctx, local_scope, rhs, usage, allow_rng_const_eval)?;
        }
        (_, Some(lhs_ty)) => {
          let usage = Usage::Piped(lhs_ty);
          optimize_expr_used(ctx, local_scope, rhs, usage, allow_rng_const_eval)?;
        }
        _ => optimize_expr(ctx, local_scope, rhs, allow_rng_const_eval)?,
      }

      if matches!(op, BinOp::Add | BinOp::Mul) {
        let mut changed = false;
        while fold_associative_literal_chain(ctx, local_scope, *op, lhs, rhs)? {
          changed = true;
        }
        if changed {
          *pre_resolved_def_ix = None;
        }
      }

      if let Some(name) = op.get_builtin_fn_name() {
        if let Some(entry_ix) = get_builtin_fn_sig_entry_ix(name) {
          let mut env = local_scope.build_type_env(ctx);
          if let (Some(lhs_ty), Some(rhs_ty)) = (
            infer_expr(ctx, &mut env, lhs).as_single_arg_type(),
            infer_expr(ctx, &mut env, rhs).as_single_arg_type(),
          ) {
            if let Some((def_ix, _)) = match_binop_by_arg_types(entry_ix, lhs_ty, rhs_ty) {
              *pre_resolved_def_ix = Some(def_ix);
            }
          }
        }
      }

      if let Some(simplified) = try_identity_peephole(ctx, local_scope, *op, lhs, rhs, *loc) {
        *expr = simplified;
        return Ok(());
      }

      if matches!(op, BinOp::Pipeline) && allow_rng_const_eval {
        let (callee, mut inputs) = match rhs.as_mut() {
          Expr::Literal {
            value: Value::Callable(c),
            ..
          } => (Some(Rc::clone(c)), vec![&mut **lhs]),
          Expr::Call {
            call:
              FunctionCall {
                target: FunctionCallTarget::Literal(c),
                args,
                kwargs,
                ..
              },
            ..
          } => {
            let mut inputs = vec![&mut **lhs];
            inputs.extend(args.iter_mut().chain(kwargs.values_mut()));
            (Some(Rc::clone(c)), inputs)
          }
          _ => (None, Vec::new()),
        };
        if let Some(callee) = callee {
          inject_collects_for_effectful_callee(ctx, &callee, &mut inputs, 1, *loc)?;
        }
      }

      let (Some(lhs_val), Some(rhs_val)) = (lhs.as_literal(), rhs.as_literal()) else {
        return Ok(());
      };

      if matches!(op, BinOp::Pipeline | BinOp::Map) {
        if let Value::Callable(callable) = &rhs_val {
          if !can_const_eval_callable(callable, allow_rng_const_eval) {
            return Ok(());
          }
        }
        // the rhs is applied to the lhs, which it may in turn invoke
        if rhs_val.as_callable().is_some() && arg_blocks_const_eval(lhs_val, allow_rng_const_eval) {
          return Ok(());
        }
      }

      let binop_discriminant = std::mem::discriminant(&Expr::BinOp {
        op: *op,
        lhs: Box::new(Expr::Literal {
          value: Value::Nil,
          loc: SourceLoc::default(),
        }),
        rhs: Box::new(Expr::Literal {
          value: Value::Nil,
          loc: SourceLoc::default(),
        }),
        pre_resolved_def_ix: None,
        loc: SourceLoc::default(),
      });
      let op_discriminant = std::mem::discriminant(op);
      let expr_loc = *loc;
      let cache_lookup = const_eval_cache_lookup_with(ctx, allow_rng_const_eval, |hasher, uses| {
        binop_discriminant.hash(hasher);
        op_discriminant.hash(hasher);
        hash_expr(lhs, hasher, uses, ExprHashConfig::const_eval())?;
        hash_expr(rhs, hasher, uses, ExprHashConfig::const_eval())?;
        Some(())
      });
      if ambient_fold_blocked(ctx, &cache_lookup) {
        return Ok(());
      }
      let nodes = || node_locs(None, &[lhs, rhs]);
      if let Some(lookup) = &cache_lookup {
        if let Some(cached) = const_eval_cache_get_at(ctx, lookup, &nodes) {
          *expr = cached.into_literal_expr(expr_loc);
          return Ok(());
        }
      }

      let val = op
        .apply(ctx, lhs_val.clone(), rhs_val.clone(), *pre_resolved_def_ix)
        .map_err(|err| {
          let (line, col) = ctx.resolve_loc(*loc);
          err.with_loc(line, col)
        })?;
      if let Some(lookup) = cache_lookup {
        const_eval_cache_store_at(ctx, lookup, val.clone(), &nodes);
      }
      *expr = val.into_literal_expr(expr_loc);
      Ok(())
    }
    Expr::PrefixOp {
      op,
      expr: inner,
      loc,
    } => {
      optimize_expr(ctx, local_scope, inner, allow_rng_const_eval)?;

      // `neg(neg x) -> x`
      if matches!(op, PrefixOp::Neg) {
        if let Expr::PrefixOp {
          op: PrefixOp::Neg,
          expr: inner_inner,
          ..
        } = inner.as_ref()
        {
          *expr = (**inner_inner).clone();
          return Ok(());
        }
      }

      let Some(val) = inner.as_literal() else {
        return Ok(());
      };
      let prefix_discriminant = std::mem::discriminant(&Expr::PrefixOp {
        op: *op,
        expr: Box::new(Expr::Literal {
          value: Value::Nil,
          loc: SourceLoc::default(),
        }),
        loc: SourceLoc::default(),
      });
      let op_discriminant = std::mem::discriminant(op);
      let expr_loc = *loc;
      let cache_lookup = const_eval_cache_lookup_with(ctx, allow_rng_const_eval, |hasher, uses| {
        prefix_discriminant.hash(hasher);
        op_discriminant.hash(hasher);
        hash_expr(inner, hasher, uses, ExprHashConfig::const_eval())
      });
      if let Some(lookup) = &cache_lookup {
        if let Some(cached) = const_eval_cache_get(ctx, lookup) {
          *expr = cached.into_literal_expr(expr_loc);
          return Ok(());
        }
      }
      let val = op.apply(ctx, val.clone())?;
      if let Some(lookup) = cache_lookup {
        const_eval_cache_store(ctx, lookup, val.clone());
      }
      *expr = val.into_literal_expr(expr_loc);
      Ok(())
    }
    Expr::Range {
      start,
      end,
      inclusive,
      loc,
    } => {
      optimize_expr(ctx, local_scope, start, allow_rng_const_eval)?;
      if let Some(end) = end {
        optimize_expr(ctx, local_scope, end, allow_rng_const_eval)?;
      }

      let (Some(start_val), Some(end_val_opt)) = (
        start.as_literal(),
        match end {
          Some(end) => end.as_literal().map(Some),
          None => Some(None),
        },
      ) else {
        return Ok(());
      };
      let cache_lookup = const_eval_cache_lookup_with(ctx, allow_rng_const_eval, |hasher, uses| {
        std::mem::discriminant(&Expr::Range {
          start: Box::new(Expr::Literal {
            value: Value::Nil,
            loc: SourceLoc::default(),
          }),
          end: None,
          inclusive: false,
          loc: SourceLoc::default(),
        })
        .hash(hasher);
        inclusive.hash(hasher);
        hash_value(start_val, hasher, uses)?;
        std::mem::discriminant(&end_val_opt).hash(hasher);
        if let Some(end_val) = end_val_opt {
          hash_value(end_val, hasher, uses)?;
        }
        Some(())
      });
      if let Some(lookup) = &cache_lookup {
        if let Some(cached) = const_eval_cache_get(ctx, lookup) {
          *expr = cached.into_literal_expr(*loc);
          return Ok(());
        }
      }
      let val = eval_range(start_val, end_val_opt, *inclusive).map_err(|err| {
        let (line, col) = ctx.resolve_loc(*loc);
        err.with_loc(line, col)
      })?;
      if let Some(lookup) = cache_lookup {
        const_eval_cache_store(ctx, lookup, val.clone());
      }
      *expr = val.into_literal_expr(*loc);
      Ok(())
    }
    Expr::StaticFieldAccess {
      lhs, field, loc, ..
    } => {
      optimize_expr(ctx, local_scope, lhs, allow_rng_const_eval)?;

      let Some(lhs_val) = lhs.as_literal() else {
        return Ok(());
      };

      let static_access_discriminant = std::mem::discriminant(&Expr::StaticFieldAccess {
        lhs: Box::new(Expr::Literal {
          value: Value::Nil,
          loc: SourceLoc::default(),
        }),
        field: field.clone(),
        loc: SourceLoc::default(),
        field_loc: SourceLoc::default(),
      });
      let cache_lookup = const_eval_cache_lookup_with(ctx, allow_rng_const_eval, |hasher, uses| {
        static_access_discriminant.hash(hasher);
        field.hash(hasher);
        hash_expr(lhs, hasher, uses, ExprHashConfig::const_eval())
      });
      if let Some(lookup) = &cache_lookup {
        if let Some(cached) = const_eval_cache_get(ctx, lookup) {
          *expr = cached.into_literal_expr(*loc);
          return Ok(());
        }
      }

      let val = ctx.eval_static_field_access(lhs_val, field)?;
      if let Some(lookup) = cache_lookup {
        const_eval_cache_store(ctx, lookup, val.clone());
      }
      *expr = val.into_literal_expr(*loc);

      Ok(())
    }
    Expr::FieldAccess {
      lhs,
      field,
      field2,
      loc,
    } => {
      optimize_expr(ctx, local_scope, lhs, allow_rng_const_eval)?;
      optimize_expr(ctx, local_scope, field, allow_rng_const_eval)?;
      if let Some(f2) = field2 {
        optimize_expr(ctx, local_scope, f2, allow_rng_const_eval)?;
      }

      let field2_ref = field2.as_deref();
      let (Some(lhs_val), Some(field_val)) = (lhs.as_literal(), field.as_literal()) else {
        return Ok(());
      };
      let field2_val = match field2_ref {
        Some(f2) => match f2.as_literal() {
          Some(v) => Some(v),
          None => return Ok(()),
        },
        None => None,
      };

      let field_access_discriminant = std::mem::discriminant(&Expr::FieldAccess {
        lhs: Box::new(Expr::Literal {
          value: Value::Nil,
          loc: SourceLoc::default(),
        }),
        field: Box::new(Expr::Literal {
          value: Value::Nil,
          loc: SourceLoc::default(),
        }),
        field2: None,
        loc: SourceLoc::default(),
      });
      let cache_lookup = const_eval_cache_lookup_with(ctx, allow_rng_const_eval, |hasher, uses| {
        field_access_discriminant.hash(hasher);
        hash_expr(lhs, hasher, uses, ExprHashConfig::const_eval())?;
        hash_expr(field, hasher, uses, ExprHashConfig::const_eval())?;
        field2_ref.is_some().hash(hasher);
        match field2_ref {
          Some(f2) => hash_expr(f2, hasher, uses, ExprHashConfig::const_eval()),
          None => Some(()),
        }
      });
      if let Some(lookup) = &cache_lookup {
        if let Some(cached) = const_eval_cache_get(ctx, lookup) {
          *expr = cached.into_literal_expr(*loc);
          return Ok(());
        }
      }

      let val = ctx.eval_field_access(lhs_val, field_val, field2_val)?;
      if let Some(lookup) = cache_lookup {
        const_eval_cache_store(ctx, lookup, val.clone());
      }
      *expr = val.into_literal_expr(*loc);

      Ok(())
    }
    Expr::Call {
      call:
        FunctionCall {
          target,
          args,
          kwargs,
          target_res: _,
        },
      loc,
    } => {
      // if the function call target is a name, resolve the callable referenced to make calling it
      // more efficient if it's called repeatedly later on
      if let FunctionCallTarget::Name(name) = target {
        if let Some(val) = local_scope.get(*name) {
          match val {
            TrackedValueRef::Const(val) => match val {
              Value::Callable(callable) => {
                *target = FunctionCallTarget::Literal(callable.clone());
              }
              // A literal target lets a closure that samples a const path fold.  The wrapper
              // ignores extra positional args (higher-order builtins pass an index), so only
              // the one-arg shape is equivalent; and its self-reported purity doesn't look
              // inside user closures, so a path built on any stays a name.
              Value::Path(_) | Value::Sdf2d(_) => {
                if args.len() + kwargs.len() == 1
                  && !arg_blocks_const_eval(val, allow_rng_const_eval)
                  && !value_requires_rng_state(val)
                {
                  *target = FunctionCallTarget::Literal(Rc::clone(val.as_callable().unwrap()));
                }
              }
              other => {
                let (line, col) = ctx.resolve_loc(*loc);
                return ctx.with_resolved_sym(*name, |name| {
                  Err(
                    ErrorStack::new(format!(
                      "Tried to call non-callable value: {name} = {other:?}",
                    ))
                    .with_loc(line, col),
                  )
                });
              }
            },
            // calling a closure argument or dynamic captured variable
            TrackedValueRef::Dyn => (),
          }
        } else {
          // try to resolve it as a builtin
          let (fn_entry_ix, fn_impl) = ctx.with_resolved_sym(*name, |name| {
            let lookup = name.strip_prefix('@').unwrap_or(name);
            match fn_sigs().get(lookup) {
              Some(_) => Ok((
                get_builtin_fn_sig_entry_ix(lookup).unwrap(),
                resolve_builtin_impl(lookup),
              )),
              None => match FUNCTION_ALIASES.get(lookup) {
                Some(alias) => Ok((
                  get_builtin_fn_sig_entry_ix(alias).unwrap(),
                  resolve_builtin_impl(alias),
                )),
                None => {
                  let (line, col) = ctx.resolve_loc(*loc);
                  Err(if lookup.len() < name.len() {
                    ErrorStack::new(format!("No builtin named `{lookup}`")).with_loc(line, col)
                  } else {
                    ErrorStack::new(format!("Variable `{name}` not found")).with_loc(line, col)
                  })
                }
              },
            }
          })?;

          *target = FunctionCallTarget::Literal(Rc::new(Callable::Builtin {
            fn_entry_ix,
            fn_impl,
            pre_resolved_signature: None,
            sig_cache: Default::default(),
          }));
        }
      }

      // Closure literals wait for the other arguments' types.  Their bodies never fold rng
      // draws, so this does not reorder the fold-time rng stream.
      for arg in args.iter_mut().chain(kwargs.values_mut()) {
        if !is_closure_literal(arg) {
          optimize_expr(ctx, local_scope, arg, allow_rng_const_eval)?;
        }
      }
      let callbacks = match &*target {
        FunctionCallTarget::Literal(callable) => {
          let piped = match usage {
            Usage::Piped(ty) => Some(ty),
            _ => None,
          };
          callback_param_types(ctx, local_scope, callable, args, kwargs, piped)
        }
        FunctionCallTarget::Name(_) => Vec::new(),
      };
      let keyed = args
        .iter_mut()
        .enumerate()
        .map(|(ix, arg)| (ArgKey::Positional(ix), arg))
        .chain(
          kwargs
            .iter_mut()
            .map(|(name, arg)| (ArgKey::Keyword(*name), arg)),
        );
      for (key, arg) in keyed {
        if !is_closure_literal(arg) {
          continue;
        }
        let params = callbacks
          .iter()
          .find(|(callback, _)| *callback == key)
          .map_or(&[][..], |(_, params)| params);
        let usage = Usage::CalledWith(params);
        optimize_expr_used(ctx, local_scope, arg, usage, allow_rng_const_eval)?;
      }

      // A sanctioned top-level `set_rng_seed` statement bypasses `fold_constants`; anywhere else
      // it makes the fold-time rng stream unknowable from this point on.
      if let FunctionCallTarget::Literal(callable) = target {
        if is_rng_seed_setter(callable) {
          ctx.fold_rng_unknown.set(true);
        }
      }

      if let FunctionCallTarget::Literal(callable) = target {
        if let Callable::Builtin {
          fn_entry_ix,
          fn_impl,
          pre_resolved_signature,
          ..
        } = &**callable
        {
          if pre_resolved_signature.is_none() {
            let pre_resolved_signature = maybe_pre_resolve_builtin_call_signature(
              ctx,
              local_scope,
              *fn_entry_ix,
              args,
              kwargs,
            )?;
            *target = FunctionCallTarget::Literal(Rc::new(Callable::Builtin {
              fn_entry_ix: *fn_entry_ix,
              fn_impl: *fn_impl,
              pre_resolved_signature,
              sig_cache: Default::default(),
            }));
          }
        }
      }

      if allow_rng_const_eval {
        if let FunctionCallTarget::Literal(callable) = &*target {
          let mut inputs: Vec<_> = args.iter_mut().chain(kwargs.values_mut()).collect();
          let n = inputs.len();
          inject_collects_for_effectful_callee(ctx, callable, &mut inputs, n, *loc)?;
        }
      }

      let arg_vals = match args
        .iter()
        .map(|arg| arg.as_literal().cloned().ok_or(()))
        .collect::<Result<Vec<_>, _>>()
      {
        Ok(arg_vals) => arg_vals,
        Err(_) => return Ok(()),
      };
      let kwarg_vals = match kwargs
        .iter()
        .map(|(k, v)| v.as_literal().cloned().map(|v| (*k, v)).ok_or(()))
        .collect::<Result<FxHashMap<_, _>, _>>()
      {
        Ok(kwarg_vals) => kwarg_vals,
        Err(_) => return Ok(()),
      };

      let evaled = match target {
        FunctionCallTarget::Name(name) => {
          if let Some(val) = local_scope.get(*name) {
            match val {
              TrackedValueRef::Const(val) => match val {
                Value::Callable(callable) => const_eval_call_value(
                  ctx,
                  callable,
                  args,
                  kwargs,
                  &arg_vals,
                  &kwarg_vals,
                  allow_rng_const_eval,
                )
                .map_err(|err| {
                  let (line, col) = ctx.resolve_loc(*loc);
                  err.with_loc(line, col)
                })?,
                Value::Path(path) => {
                  Some(ctx.call_path(path, &arg_vals, &kwarg_vals).map_err(|err| {
                    let (line, col) = ctx.resolve_loc(*loc);
                    err.with_loc(line, col)
                  })?)
                }
                Value::Sdf2d(sdf) => {
                  Some(ctx.call_sdf2d(sdf, &arg_vals, &kwarg_vals).map_err(|err| {
                    let (line, col) = ctx.resolve_loc(*loc);
                    err.with_loc(line, col)
                  })?)
                }
                other => {
                  let (line, col) = ctx.resolve_loc(*loc);
                  return ctx
                    .with_resolved_sym(*name, |name| {
                      Err(
                        ErrorStack::new(format!(
                          "Tried to call non-callable value: {name} = {other:?}",
                        ))
                        .with_loc(line, col),
                      )
                    })
                    .unwrap();
                }
              },
              TrackedValueRef::Dyn => None,
            }
          } else {
            unreachable!(
              "If this was a builtin, it would have been resolved earlier.  If it was undefined, \
               the error would have been raised earlier."
            );
          }
        }
        FunctionCallTarget::Literal(callable) => const_eval_call_value(
          ctx,
          callable,
          args,
          kwargs,
          &arg_vals,
          &kwarg_vals,
          allow_rng_const_eval,
        )
        .map_err(|err| {
          let (line, col) = ctx.resolve_loc(*loc);
          err.with_loc(line, col)
        })?,
      };

      if let Some(evaled) = evaled {
        *expr = evaled.into_literal_expr(*loc);
      }
      Ok(())
    }
    Expr::Closure {
      params,
      body,
      return_type_hint,
      loc,
      ..
    } => {
      let mut params_inner = (**params).clone();
      for param in &mut params_inner {
        if let Some(default_val) = &mut param.default_val {
          optimize_expr(ctx, local_scope, default_val, false)?;
        }
      }
      *params = Rc::new(params_inner);

      let mut closure_scope = ScopeTracker::wrap(local_scope);
      bind_closure_params_into_scope(&mut closure_scope, &params);
      if let Usage::CalledWith(tys) = usage {
        for (param, ty) in params.iter().zip(tys) {
          match (&param.ident, &param.type_hint, ty) {
            (_, _, AbstractType::Unknown) => {}
            (DestructurePattern::Ident(name, _), None, ty) => {
              closure_scope.set_with_type(*name, TrackedValue::Dyn, ty.clone())
            }
            _ => {}
          }
        }
      }

      let mut body_inner = (**body).clone();
      for stmt in &mut body_inner.0 {
        optimize_statement(ctx, &mut closure_scope, stmt, false)?;
      }
      *body = Rc::new(body_inner);

      // Literal-closure fold. The fold walk above already inlined every const capture and
      // rewrote every resolvable call target to a literal, so foldability reduces to three
      // checks: literal param defaults; a body free of fold-unsafe effects; and standalone
      // resolution succeeding with no free name that's bound in the enclosing tracker
      // (DefScope materialization falls back to the builtin namespace, which must never
      // un-shadow a live user binding). Resolution failure is not an error — the closure is
      // left for the post-pipeline resolver + runtime, which own surfacing real errors.
      for param in params.iter() {
        if let Some(default_val) = &param.default_val {
          if default_val.as_literal().is_none() {
            return Ok(());
          }
        }
      }
      if stmts_contain_fold_unsafe_effects(&body.0, allow_rng_const_eval) {
        fold_stat("closure-skip-effects");
        return Ok(());
      }
      if reads_tracker_bound_free_name(&body.0, params, local_scope) {
        fold_stat("closure-skip-prescan");
        return Ok(());
      }
      let Ok(folded_closure) = crate::resolve::resolve_new_closure(
        ctx,
        &Scope::default(),
        Rc::clone(params),
        Rc::clone(body),
        return_type_hint.clone(),
        None,
      ) else {
        fold_stat("closure-skip-resolve");
        return Ok(());
      };
      for (_, from) in folded_closure.resolved.captures.iter() {
        let crate::ast::CaptureFrom::DefScope(sym) = from else {
          fold_stat("closure-skip-capkind");
          return Ok(());
        };
        if local_scope.has(*sym) {
          fold_stat("closure-skip-shadowguard");
          return Ok(());
        }
      }
      *expr = Expr::Literal {
        value: Value::Callable(Rc::new(Callable::Closure(folded_closure))),
        loc: *loc,
      };
      fold_stat("closure");

      Ok(())
    }
    &mut Expr::Ident {
      name: id,
      loc,
      res: _,
    } => {
      let global = ctx.with_resolved_sym(id, |s| {
        s.strip_prefix('@')
          .map(|base| (resolve_global(base), base.to_owned()))
      });
      if let Some((val, base)) = global {
        return match val {
          Some(val) => {
            *expr = val.into_literal_expr(loc);
            Ok(())
          }
          None => {
            let (line, col) = ctx.resolve_loc(loc);
            Err(ErrorStack::new(format!("No builtin named `{base}`")).with_loc(line, col))
          }
        };
      }

      if let Some(val) = local_scope.get(id) {
        if let TrackedValueRef::Const(val) = val {
          *expr = val.clone().into_literal_expr(loc);
          return Ok(());
        } else {
          return Ok(());
        }
      }

      if let Some(val) = ctx.globals.get(id) {
        *expr = val.clone().into_literal_expr(loc);
        return Ok(());
      }

      let cf = ctx.with_resolved_sym(id, |resolved_name| {
        let builtin_name = if fn_sigs().contains_key(resolved_name) {
          Some(resolved_name)
        } else {
          FUNCTION_ALIASES.get(resolved_name).copied()
        };
        if let Some(builtin_name) = builtin_name {
          let Some(fn_entry_ix) = get_builtin_fn_sig_entry_ix(builtin_name) else {
            return ControlFlow::Continue(());
          };
          *expr = Expr::Literal {
            value: Value::Callable(Rc::new(Callable::Builtin {
              fn_entry_ix,
              fn_impl: resolve_builtin_impl(builtin_name),
              pre_resolved_signature: None,
              sig_cache: Default::default(),
            })),
            loc,
          };
          ControlFlow::Break(())
        } else {
          ControlFlow::Continue(())
        }
      });
      match cf {
        ControlFlow::Break(()) => return Ok(()),
        ControlFlow::Continue(()) => (),
      }

      ctx
        .interned_symbols
        .with_resolved(id, |resolved_name| {
          let (line, col) = ctx.resolve_loc(loc);
          Err(ErrorStack::new(format!("Variable `{resolved_name}` not found")).with_loc(line, col))
        })
        .unwrap()
    }
    Expr::Literal { .. } => Ok(()),
    Expr::ArrayLiteral {
      elements: elems,
      loc,
    } => {
      for elem in elems.iter_mut() {
        optimize_expr(ctx, local_scope, &mut elem.expr, allow_rng_const_eval)?;
      }

      // if all elements are literals, can fold.  Lazy splats are chained without being
      // consumed, so this is effect-free regardless of what the splatted seqs do.
      if elems.iter().all(|e| e.expr.is_literal()) {
        let array_discriminant = std::mem::discriminant(&Expr::ArrayLiteral {
          elements: vec![],
          loc: SourceLoc::default(),
        });
        let cache_lookup =
          const_eval_cache_lookup_with(ctx, allow_rng_const_eval, |hasher, uses| {
            array_discriminant.hash(hasher);
            elems.len().hash(hasher);
            for elem in elems.iter() {
              elem.splat.hash(hasher);
              hash_expr(&elem.expr, hasher, uses, ExprHashConfig::const_eval())?;
            }
            Some(())
          });
        if let Some(lookup) = &cache_lookup {
          if let Some(cached) = const_eval_cache_get(ctx, lookup) {
            *expr = cached.into_literal_expr(*loc);
            return Ok(());
          }
        }
        let mut builder = ArrayLitBuilder::with_capacity(elems.len());
        for elem in elems.iter() {
          let literal = elem.expr.as_literal().unwrap().clone();
          if elem.splat {
            builder.push_splat(literal).map_err(|err| {
              let (line, col) = ctx.resolve_loc(*loc);
              err.with_loc(line, col)
            })?;
          } else {
            builder.push(literal);
          }
        }
        let val = builder.finish();
        if let Some(lookup) = cache_lookup {
          const_eval_cache_store(ctx, lookup, val.clone());
        }
        *expr = Expr::Literal {
          value: val,
          loc: *loc,
        };
      }

      Ok(())
    }
    Expr::MapLiteral { entries, loc } => {
      for entry in entries.iter_mut() {
        match entry {
          MapLiteralEntry::KeyValue { key: _, value } => {
            optimize_expr(ctx, local_scope, value, allow_rng_const_eval)?;
          }
          MapLiteralEntry::Computed { key, value } => {
            optimize_expr(ctx, local_scope, key, allow_rng_const_eval)?;
            optimize_expr(ctx, local_scope, value, allow_rng_const_eval)?;
          }
          MapLiteralEntry::Splat { expr } => {
            optimize_expr(ctx, local_scope, expr, allow_rng_const_eval)?;
          }
        }

        // computed keys that folded to literals collapse into plain kv entries
        if let MapLiteralEntry::Computed { key, value } = entry {
          if let Some(key_val) = key.as_literal() {
            let key_str = map_key_from_value(key_val).map_err(|err| {
              let (line, col) = ctx.resolve_loc(key.loc());
              err.with_loc(line, col)
            })?;
            *entry = MapLiteralEntry::KeyValue {
              key: key_str,
              value: std::mem::replace(
                value,
                Expr::Literal {
                  value: Value::Nil,
                  loc: SourceLoc::default(),
                },
              ),
            };
          }
        }
      }

      // if all values are literals, can fold into a `Map`
      if entries.iter().all(|e| e.is_literal()) {
        let map_discriminant = std::mem::discriminant(&Expr::MapLiteral {
          entries: vec![],
          loc: SourceLoc::default(),
        });
        let cache_lookup =
          const_eval_cache_lookup_with(ctx, allow_rng_const_eval, |hasher, uses| {
            map_discriminant.hash(hasher);
            entries.len().hash(hasher);
            for entry in entries.iter() {
              std::mem::discriminant(entry).hash(hasher);
              match entry {
                MapLiteralEntry::KeyValue { key, value } => {
                  key.hash(hasher);
                  hash_expr(value, hasher, uses, ExprHashConfig::const_eval())?;
                }
                MapLiteralEntry::Computed { .. } => {
                  unreachable!("literal-keyed computed entries are rewritten to kv")
                }
                MapLiteralEntry::Splat { expr: splat_expr } => {
                  hash_expr(splat_expr, hasher, uses, ExprHashConfig::const_eval())?;
                }
              }
            }
            Some(())
          });
        if let Some(lookup) = &cache_lookup {
          if let Some(cached) = const_eval_cache_get(ctx, lookup) {
            *expr = cached.into_literal_expr(*loc);
            return Ok(());
          }
        }
        let mut map = ValueMap::default();
        for entry in entries {
          match entry {
            MapLiteralEntry::KeyValue { key, value } => {
              map.insert(key.clone(), value.as_literal().cloned().unwrap());
            }
            MapLiteralEntry::Computed { .. } => {
              unreachable!("literal-keyed computed entries are rewritten to kv")
            }
            MapLiteralEntry::Splat { expr } => {
              let literal = expr.as_literal().unwrap();
              let splat = match literal.as_map() {
                Some(map) => map,
                None => {
                  let (line, col) = ctx.resolve_loc(*loc);
                  return Err(
                    ErrorStack::new(format!(
                      "Tried to splat value of type {:?} into map; expected a map.",
                      literal.get_type()
                    ))
                    .with_loc(line, col),
                  );
                }
              };
              for (key, val) in splat {
                map.insert(key.clone(), val.clone());
              }
            }
          }
        }

        let val = Value::Map(Rc::new(map));
        if let Some(lookup) = cache_lookup {
          const_eval_cache_store(ctx, lookup, val.clone());
        }
        *expr = Expr::Literal {
          value: val,
          loc: *loc,
        };
      }

      Ok(())
    }
    Expr::Conditional {
      cond,
      then,
      else_if_exprs,
      else_expr,
      ..
    } => {
      // TODO: check if conditions are const and elide the whole conditional if they are

      optimize_expr(ctx, local_scope, cond, allow_rng_const_eval)?;
      optimize_expr(ctx, local_scope, then, false)?;
      for (cond, inner) in else_if_exprs {
        optimize_expr(ctx, local_scope, cond, allow_rng_const_eval)?;
        optimize_expr(ctx, local_scope, inner, false)?;
      }
      if let Some(else_expr) = else_expr {
        optimize_expr(ctx, local_scope, else_expr, false)?;
      }
      Ok(())
    }
    Expr::Block {
      statements,
      loc,
      end_loc: _,
    } => {
      let mut block_scope = ScopeTracker::wrap(&*local_scope);

      for stmt in statements.iter_mut() {
        optimize_statement(ctx, &mut block_scope, stmt, allow_rng_const_eval)?;
      }
      drop(block_scope);

      if stmts_contain_fold_unsafe_effects(statements, allow_rng_const_eval) {
        fold_stat("block-skip-effects");
        return Ok(());
      }
      if reads_tracker_bound_free_name(statements, &[], local_scope) {
        fold_stat("block-skip-prescan");
        return Ok(());
      }

      // Ambient-state gate: the fold evals directly (no cache), so any rng/settings the
      // block consumes must be provably in sync with the runtime stream — same policy the
      // call-arm const-eval enforces via ambient_fold_blocked. A None lookup means an rng
      // draw under !allow_rng_const_eval; always blocked.
      let ambient_lookup =
        const_eval_cache_lookup_with(ctx, allow_rng_const_eval, |hasher, uses| {
          for stmt in statements.iter() {
            hash_statement(stmt, hasher, uses, ExprHashConfig::const_eval_value())?;
          }
          Some(())
        });
      if ambient_lookup.is_none() || ambient_fold_blocked(ctx, &ambient_lookup) {
        fold_stat("block-skip-ambient");
        return Ok(());
      }

      // Speculative: clone the statements and re-resolve them standalone (fresh metas, no
      // enclosing frame), materializing free names from ctx.globals. Any resolution,
      // materialization, or eval error leaves the block for runtime, which has the real env
      // (and owns surfacing real errors when execution actually reaches them). Evaluated with
      // the transparent policy so an escaping break/return is distinguishable from the
      // block's value: both refold into a block that re-raises the exit, which is correct
      // whether this block ends up in break-target (expression) or transparent (branch)
      // position.
      let mut fold_stmts = statements.clone();
      let Ok((n_slots, captures)) = crate::resolve::resolve_standalone_stmts(&mut fold_stmts)
      else {
        return Ok(());
      };
      let mut cap_vals = Vec::with_capacity(captures.len());
      for (_name, from) in &captures {
        let crate::ast::CaptureFrom::DefScope(sym) = from else {
          return Ok(());
        };
        // A free name bound in the enclosing tracker (typically non-const; consts were
        // inlined by the fold walk) must not materialize from globals/builtins — that
        // would read through the live binding.
        if local_scope.has(*sym) {
          return Ok(());
        }
        match crate::resolve::resolve_capture_by_name(ctx, &ctx.globals, *sym) {
          Some(val) => cap_vals.push(val),
          None => return Ok(()),
        }
      }
      let Ok(evaled) = ctx.eval_standalone_stmts(&fold_stmts, n_slots, &cap_vals) else {
        return Ok(());
      };
      fold_stat("block");
      *expr = Expr::Literal {
        value: evaled,
        loc: *loc,
      };

      Ok(())
    }
  }
}

/// Shared logic for `Statement::Assignment` and `TopLevelStatement::Export`: optimize the RHS,
/// then either store a folded literal as const or delegate to [`record_non_const_binding`].
fn optimize_simple_assignment(
  ctx: &EvalCtx,
  local_scope: &mut ScopeTracker,
  name: Sym,
  expr: &mut Expr,
  type_hint: Option<&TypeHint>,
  allow_rng_const_eval: bool,
) -> Result<(), ErrorStack> {
  // insert a placeholder for the variable in the local scope to support recursive calls
  // unless we're assigning to an existing variable
  if !local_scope.has(name) {
    match type_hint.map(TypeHint::trusted) {
      None | Some(AbstractType::Unknown) => local_scope.set(name, TrackedValue::Dyn),
      Some(ty) => local_scope.set_with_type(name, TrackedValue::Dyn, ty),
    }
  }

  optimize_expr(ctx, local_scope, expr, allow_rng_const_eval)?;

  // uses of a constant are replaced by its value, which must be the one the hint leaves behind
  let fitted = expr.as_literal().and_then(|val| match type_hint {
    Some(hint) => Some(hint.fit(ctx, val).ok()?.unwrap_or_else(|| val.clone())),
    None => Some(val.clone()),
  });
  match fitted {
    Some(val) => local_scope.set(name, TrackedValue::Const(val)),
    None => record_non_const_binding(ctx, local_scope, name, expr, type_hint),
  }
  Ok(())
}

/// Corpus fold-diff instrumentation: `GEOSCRIPT_FOLD_STATS=1` logs each fold success/skip
/// (with reason) to stderr so sweeps can be compared fold-for-fold.
fn fold_stat(kind: &str) {
  #[cfg(not(target_arch = "wasm32"))]
  if std::env::var_os("GEOSCRIPT_FOLD_STATS").is_some() {
    eprintln!("FOLD_STAT {kind}");
  }
  #[cfg(target_arch = "wasm32")]
  let _ = kind;
}

fn optimize_statement<'a>(
  ctx: &EvalCtx,
  local_scope: &'a mut ScopeTracker,
  stmt: &mut Statement,
  allow_rng_const_eval: bool,
) -> Result<(), ErrorStack> {
  match stmt {
    Statement::Expr(expr) => optimize_expr(ctx, local_scope, expr, allow_rng_const_eval),
    Statement::Assignment {
      name,
      expr,
      type_hint,
      ..
    } => optimize_simple_assignment(
      ctx,
      local_scope,
      *name,
      expr,
      type_hint.as_ref(),
      allow_rng_const_eval,
    ),
    Statement::DestructureAssignment { lhs, rhs, .. } => {
      // insert a placeholder for assigned variables in the local scope to support recursive calls
      // unless we're assigning to an existing variables
      for name in lhs.iter_idents() {
        if !local_scope.has(name) {
          // no way currently to get type data for stuff inside of maps/arrays
          local_scope.set(name, TrackedValue::Dyn);
        }
      }

      let (line, col) = ctx.resolve_loc(rhs.loc());
      optimize_expr(ctx, local_scope, rhs, allow_rng_const_eval)?;

      let Some(rhs) = rhs.as_literal() else {
        for name in lhs.iter_idents() {
          local_scope.set(name, TrackedValue::Dyn);
        }
        return Ok(());
      };

      lhs
        .visit_assignments(ctx, rhs.clone(), &mut |lhs, rhs| {
          local_scope.set(lhs, TrackedValue::Const(rhs));
          Ok(())
        })
        .map_err(|err| {
          err
            .wrap("Error evaluating destructure assignment")
            .with_loc(line, col)
        })?;

      Ok(())
    }
    Statement::Return { value, .. } => {
      if let Some(expr) = value {
        optimize_expr(ctx, local_scope, expr, allow_rng_const_eval)?
      }
      Ok(())
    }
    Statement::Break { value, .. } => {
      if let Some(expr) = value {
        optimize_expr(ctx, local_scope, expr, allow_rng_const_eval)?
      }
      Ok(())
    }
  }
}

fn optimize_top_level_statement<'a>(
  ctx: &EvalCtx,
  local_scope: &'a mut ScopeTracker,
  stmt: &mut TopLevelStatement,
  allow_rng_const_eval: bool,
) -> Result<(), ErrorStack> {
  ctx.mark_tex_origin(stmt);
  match stmt {
    TopLevelStatement::Statement(inner) => {
      optimize_statement(ctx, local_scope, inner, allow_rng_const_eval)
    }
    TopLevelStatement::Export {
      name,
      expr,
      type_hint,
      ..
    } => optimize_simple_assignment(
      ctx,
      local_scope,
      *name,
      expr,
      type_hint.as_ref(),
      allow_rng_const_eval,
    ),
    TopLevelStatement::Import { bindings, .. } => {
      // Cannot const-fold imports; mark all bound names as dynamic
      for name in bindings.iter_idents() {
        local_scope.set(name, TrackedValue::Dyn);
      }
      Ok(())
    }
  }
}

struct OptimizationPass {
  #[allow(dead_code)]
  name: &'static str,
  run: fn(&EvalCtx, &mut Program) -> Result<(), ErrorStack>,
}

struct OptimizerPipeline {
  passes: Vec<OptimizationPass>,
}

impl OptimizerPipeline {
  fn new() -> Self {
    Self { passes: Vec::new() }
  }

  fn with_pass(mut self, pass: OptimizationPass) -> Self {
    self.passes.push(pass);
    self
  }

  fn run(&self, ctx: &EvalCtx, program: &mut Program) -> Result<(), ErrorStack> {
    for pass in &self.passes {
      (pass.run)(ctx, program)?;
    }
    Ok(())
  }
}

fn default_optimizer_pipeline() -> OptimizerPipeline {
  OptimizerPipeline::new().with_pass(OptimizationPass {
    name: "const_fold",
    run: run_const_folding_pass,
  })
}

/// Resets the rng fold flag for this pass: `set_rng_seed` *referenced as a value* can be invoked
/// anywhere at runtime, so the stream is unknowable for the whole program.
fn prescan_ambient_state(ctx: &EvalCtx, ast: &Program) {
  let seed_sym = ctx.interned_symbols.intern(RNG_SEED_SETTER);
  let mut rng_unknown = false;
  let mut cb = |expr: &Expr| {
    rng_unknown |= matches!(expr, Expr::Ident { name, .. } if *name == seed_sym);
  };
  for stmt in &ast.statements {
    stmt.traverse_exprs(&mut cb);
  }
  ctx.fold_rng_unknown.set(rng_unknown);
}

/// If `expr` is a `set_rng_seed` call (in sanctioned top-level statement position), execute it
/// at fold time when the args are const so the fold-time stream tracks runtime statement order,
/// else mark the stream unknowable.  The statement is kept either way; eval re-runs it
/// (idempotently) after the per-run state reset.
fn fold_exec_rng_seed_stmt(
  ctx: &EvalCtx,
  local_scope: &mut ScopeTracker,
  expr: &mut Expr,
) -> Result<bool, ErrorStack> {
  let Expr::Call { call, loc } = expr else {
    return Ok(false);
  };
  let is_setter = match &call.target {
    FunctionCallTarget::Literal(callable) => is_rng_seed_setter(callable),
    FunctionCallTarget::Name(name) => match local_scope.get(*name) {
      Some(TrackedValueRef::Const(Value::Callable(callable))) => is_rng_seed_setter(callable),
      Some(_) => false,
      None => ctx.with_resolved_sym(*name, |name| {
        FUNCTION_ALIASES.get(name).copied().unwrap_or(name) == RNG_SEED_SETTER
      }),
    },
  };
  if !is_setter {
    return Ok(false);
  }
  // Eval expects builtin call targets to have been resolved to literals during optimization.
  call.target = FunctionCallTarget::Literal(rng_seed_setter());

  for arg in call.args.iter_mut() {
    optimize_expr(ctx, local_scope, arg, true)?;
  }
  for kwarg in call.kwargs.values_mut() {
    optimize_expr(ctx, local_scope, kwarg, true)?;
  }

  let arg_vals: Option<Vec<Value>> = call.args.iter().map(|a| a.as_literal().cloned()).collect();
  let kwarg_vals: Option<FxHashMap<Sym, Value>> = call
    .kwargs
    .iter()
    .map(|(k, v)| v.as_literal().cloned().map(|v| (*k, v)))
    .collect();
  match (arg_vals, kwarg_vals) {
    (Some(arg_vals), Some(kwarg_vals)) => {
      ctx
        .invoke_callable(&rng_seed_setter(), &arg_vals, &kwarg_vals)
        .map_err(|err| {
          let (line, col) = ctx.resolve_loc(*loc);
          err.with_loc(line, col)
        })?;
    }
    _ => ctx.fold_rng_unknown.set(true),
  }
  Ok(true)
}

const THRESHOLD_DIRECTIVES: [&str; 2] = ["set_sharp_angle_threshold", "set_curve_angle_threshold"];

/// The angle-threshold setters are run-wide directives rather than runtime calls: each may
/// appear at most once, as a top-level statement with a literal argument, in the root node of
/// the main tab only (`allowed` = this is that node).  Returns the `[sharp, curve]` values found,
/// replacing the statements with nil when `strip` is set.
pub fn scan_threshold_directives(
  ctx: &EvalCtx,
  ast: &mut Program,
  allowed: bool,
  strip: bool,
) -> Result<[Option<f32>; 2], ErrorStack> {
  let syms = THRESHOLD_DIRECTIVES.map(|name| ctx.interned_symbols.intern(name));
  let directive_ix = |name: Sym| syms.iter().position(|s| *s == name);
  let err = |ix: usize, problem: &str, loc: SourceLoc| {
    let (line, col) = ctx.resolve_loc(loc);
    ErrorStack::new(format!(
      "`{}` {problem}.  It configures the whole composition (every node and tab) before anything \
       runs, so it must be a top-level statement in the root node of the main tab, taking one \
       literal number, at most once.  For anything finer-grained, pass the angle directly to the \
       function that needs it (e.g. `compute_normals(mesh, angle)` or a `curve_angle_degrees` \
       kwarg).",
      THRESHOLD_DIRECTIVES[ix]
    ))
    .with_loc(line, col)
  };

  let mut found = [None; 2];
  for stmt in &mut ast.statements {
    if let TopLevelStatement::Statement(Statement::Expr(expr)) = stmt {
      if let Expr::Call {
        call:
          FunctionCall {
            target: FunctionCallTarget::Name(name),
            args,
            kwargs,
            ..
          },
        loc,
      } = expr
      {
        if let Some(ix) = directive_ix(*name) {
          if !allowed {
            return Err(err(ix, "can't be set in this node", *loc));
          }
          let angle = match (&args[..], kwargs.is_empty()) {
            ([Expr::Literal { value, .. }], true) => value.as_float(),
            _ => None,
          };
          let Some(angle) = angle else {
            return Err(err(ix, "takes a single literal number", *loc));
          };
          if ix == 1 && angle <= 0. {
            return Err(err(ix, "requires an angle > 0", *loc));
          }
          if found[ix].replace(angle).is_some() {
            return Err(err(ix, "is set more than once", *loc));
          }
          if strip {
            *expr = Value::Nil.into_literal_expr(*loc);
          }
          continue;
        }
      }
    }

    let mut misuse = None;
    stmt.traverse_exprs(&mut |expr: &Expr| {
      let hit = match expr {
        Expr::Call {
          call:
            FunctionCall {
              target: FunctionCallTarget::Name(name),
              ..
            },
          loc,
        }
        | Expr::Ident { name, loc, .. } => directive_ix(*name).map(|ix| (ix, *loc)),
        _ => None,
      };
      misuse = misuse.or(hit);
    });
    if let Some((ix, loc)) = misuse {
      return Err(err(
        ix,
        "can't be used inside an expression or closure",
        loc,
      ));
    }
  }
  Ok(found)
}

fn apply_thresholds(ctx: &EvalCtx, [sharp, curve]: [Option<f32>; 2]) {
  let (cur_sharp, cur_curve) = ctx.ambient_settings();
  ctx.set_ambient_settings((sharp.unwrap_or(cur_sharp), curve.unwrap_or(cur_curve)));
}

/// Hosts that don't name a main root (level assets, plain programs) have no single root node:
/// there the directives may sit in any module of the run, so they're collected from every
/// registered source up front to still hold run-wide.
fn apply_undesignated_module_directives(ctx: &EvalCtx) -> Result<(), ErrorStack> {
  let mut found: [Option<(f32, String)>; 2] = [None, None];
  for (module, source) in ctx.module_sources.borrow().iter() {
    if !source.contains("_angle_threshold") {
      continue;
    }
    let Ok(mut ast) = crate::parse_program_src(ctx, source) else {
      continue;
    };
    let vals = scan_threshold_directives(ctx, &mut ast, true, false)
      .map_err(|err| err.wrap(&format!("Error in module \"{module}\"")))?;
    for (ix, val) in vals.into_iter().enumerate() {
      let Some(val) = val else { continue };
      match &found[ix] {
        Some((prev, prev_module)) if *prev != val => {
          return Err(ErrorStack::new(format!(
            "`{}` is set to conflicting values in modules \"{prev_module}\" ({prev}) and \
             \"{module}\" ({val}); it applies to the whole run, so set it once",
            THRESHOLD_DIRECTIVES[ix]
          )))
        }
        _ => found[ix] = Some((val, module.clone())),
      }
    }
  }
  apply_thresholds(ctx, found.map(|f| f.map(|(val, _)| val)));
  Ok(())
}

/// `input_*` builtins whose values are safe to bake at fold time: primitives + ramps
/// (content-hashable, so downstream cache keys incorporate the injected value stably).
/// `input_spline` stays runtime — injected sequences hash by identity, and baking them
/// would churn every dependent cache key (and grow the cache) on each run.
/// `compute_uvs(name=)` is likewise excluded: its control value is map-valued and the
/// callee does mesh work — not an "input" in the bake sense.
const FOLDABLE_INPUT_NAMES: &[&str] = &[
  "input_float",
  "input_int",
  "input_bool",
  "input_color",
  "input_select",
  "input_ramp",
  "input_color_ramp",
  "gizmo",
  "gizmo2d",
  "gizmo1d",
  "gizmo_transform",
];

/// An unnamed gizmo takes its `@N` id from a counter in eval order, which baking only some of
/// them at fold time would renumber — so only a literal name bakes.
fn is_unnamed_gizmo_call(ctx: &EvalCtx, cb: &Callable, call: &FunctionCall) -> bool {
  let Callable::Builtin { fn_entry_ix, .. } = cb else {
    return false;
  };
  if !fn_sigs().entries[*fn_entry_ix].0.starts_with("gizmo") {
    return false;
  }
  let name = call
    .args
    .first()
    .or_else(|| call.kwargs.get(&ctx.interned_symbols.intern("name")));
  !matches!(name.and_then(Expr::as_literal), Some(Value::String(_)))
}

/// Bakes every input call a top-level statement is certain to evaluate, innermost first so
/// controls register in eval order.  Closures, blocks, conditional branches and the rhs of a
/// short-circuiting operator are left to runtime.
fn fold_exec_inputs_in_expr(
  ctx: &EvalCtx,
  local_scope: &mut ScopeTracker,
  expr: &mut Expr,
) -> Result<(), ErrorStack> {
  let mut go = |e: &mut Expr| fold_exec_inputs_in_expr(ctx, local_scope, e);
  match expr {
    Expr::Call { call, .. } => {
      call.args.iter_mut().try_for_each(&mut go)?;
      call.kwargs.values_mut().try_for_each(&mut go)?;
    }
    Expr::BinOp { op, lhs, rhs, .. } => {
      go(lhs)?;
      if !matches!(op, BinOp::And | BinOp::Or | BinOp::Nullish) {
        go(rhs)?;
      }
    }
    Expr::PrefixOp { expr, .. } => go(expr)?,
    Expr::Range { start, end, .. } => {
      go(start)?;
      end.iter_mut().try_for_each(|e| go(e))?;
    }
    Expr::StaticFieldAccess { lhs, .. } => go(lhs)?,
    Expr::FieldAccess {
      lhs, field, field2, ..
    } => {
      go(lhs)?;
      go(field)?;
      field2.iter_mut().try_for_each(|e| go(e))?;
    }
    Expr::ArrayLiteral { elements, .. } => elements.iter_mut().try_for_each(|e| go(&mut e.expr))?,
    Expr::MapLiteral { entries, .. } => {
      for entry in entries {
        match entry {
          MapLiteralEntry::KeyValue { value, .. } => go(value)?,
          MapLiteralEntry::Computed { key, value } => {
            go(key)?;
            go(value)?;
          }
          MapLiteralEntry::Splat { expr } => go(expr)?,
        }
      }
    }
    Expr::Conditional { cond, .. } => go(cond)?,
    Expr::Closure { .. } | Expr::Block { .. } | Expr::Literal { .. } | Expr::Ident { .. } => {}
  }
  fold_exec_input_stmt(ctx, local_scope, expr).map(|_| ())
}

fn foldable_input_callable(
  ctx: &EvalCtx,
  local_scope: &ScopeTracker,
  target: &FunctionCallTarget,
) -> Option<Rc<Callable>> {
  let builtin_name = |cb: &Callable| match cb {
    Callable::Builtin { fn_entry_ix, .. } => Some(fn_sigs().entries[*fn_entry_ix].0),
    _ => None,
  };
  match target {
    FunctionCallTarget::Literal(cb) => builtin_name(cb)
      .filter(|n| FOLDABLE_INPUT_NAMES.contains(n))
      .map(|_| Rc::clone(cb)),
    FunctionCallTarget::Name(sym) => match local_scope.get(*sym) {
      Some(TrackedValueRef::Const(Value::Callable(cb))) => builtin_name(cb)
        .filter(|n| FOLDABLE_INPUT_NAMES.contains(n))
        .map(|_| Rc::clone(cb)),
      Some(_) => None,
      None => ctx.with_resolved_sym(*sym, |name| {
        let name = FUNCTION_ALIASES.get(name).copied().unwrap_or(name);
        if !FOLDABLE_INPUT_NAMES.contains(&name) {
          return None;
        }
        Some(Rc::new(Callable::Builtin {
          fn_entry_ix: get_builtin_fn_sig_entry_ix(name)?,
          fn_impl: resolve_builtin_impl(name),
          pre_resolved_signature: None,
          sig_cache: Default::default(),
        }))
      }),
    },
  }
}

/// Executes a top-level `input_*` call at fold time (mirroring the ambient-setter pass) and
/// replaces it with its value, so the binding folds const and everything downstream can
/// cache. The control side effect still fires exactly once per run — optimize runs after
/// the per-run reset and before eval — and the injected-value read keeps the baked value
/// per-run correct.
fn fold_exec_input_stmt(
  ctx: &EvalCtx,
  local_scope: &mut ScopeTracker,
  expr: &mut Expr,
) -> Result<bool, ErrorStack> {
  let Expr::Call { call, loc } = expr else {
    return Ok(false);
  };
  let Some(cb) = foldable_input_callable(ctx, local_scope, &call.target) else {
    return Ok(false);
  };
  for arg in call.args.iter_mut() {
    optimize_expr(ctx, local_scope, arg, true)?;
  }
  for kwarg in call.kwargs.values_mut() {
    optimize_expr(ctx, local_scope, kwarg, true)?;
  }
  let arg_vals: Option<Vec<Value>> = call.args.iter().map(|a| a.as_literal().cloned()).collect();
  let kwarg_vals: Option<FxHashMap<Sym, Value>> = call
    .kwargs
    .iter()
    .map(|(k, v)| v.as_literal().cloned().map(|v| (*k, v)))
    .collect();
  let (Some(arg_vals), Some(kwarg_vals)) = (arg_vals, kwarg_vals) else {
    return Ok(false);
  };
  if is_unnamed_gizmo_call(ctx, &cb, call) {
    return Ok(false);
  }
  let value = ctx
    .invoke_callable(&cb, &arg_vals, &kwarg_vals)
    .map_err(|err| {
      let (line, col) = ctx.resolve_loc(*loc);
      err.with_loc(line, col)
    })?;
  *expr = Expr::Literal { value, loc: *loc };
  Ok(true)
}

fn run_const_folding_pass(ctx: &EvalCtx, ast: &mut Program) -> Result<(), ErrorStack> {
  let _memo_scope = ClosureEffectMemoScope::enter();
  prescan_ambient_state(ctx, ast);

  let mut local_scope = ScopeTracker::default();
  // Seed the tracker with the ambient scope's bindings
  if let Some(ambient) = ctx.ambient_scope_for_current() {
    for (sym, val) in ambient.own_bindings() {
      local_scope
        .vars
        .entry(sym)
        .or_insert(TrackedValue::Const(val));
    }
  }
  for stmt in &mut ast.statements {
    match stmt {
      TopLevelStatement::Statement(Statement::Expr(expr)) => {
        if fold_exec_rng_seed_stmt(ctx, &mut local_scope, expr)? {
          continue;
        }
        fold_exec_inputs_in_expr(ctx, &mut local_scope, expr)?;
      }
      TopLevelStatement::Statement(
        Statement::Assignment { expr, .. } | Statement::DestructureAssignment { rhs: expr, .. },
      )
      | TopLevelStatement::Export { expr, .. } => {
        fold_exec_inputs_in_expr(ctx, &mut local_scope, expr)?;
      }
      TopLevelStatement::Import { .. } => {
        // The module body evaluates at import time and may consume or reseed the rng.
        ctx.fold_rng_unknown.set(true);
      }
      _ => {}
    }
    optimize_top_level_statement(ctx, &mut local_scope, stmt, true)?;
  }
  Ok(())
}

/// Optimizes the entry program, fixing the run's angle thresholds first.
pub fn optimize_ast(ctx: &EvalCtx, ast: &mut Program) -> Result<(), ErrorStack> {
  let allowed = match &*ctx.threshold_directive_module.borrow() {
    Some(module) => ctx.current_module.borrow().as_ref() == Some(module),
    None => true,
  };
  if ctx.threshold_directive_module.borrow().is_none() {
    apply_undesignated_module_directives(ctx)?;
  }
  let directives = scan_threshold_directives(ctx, ast, allowed, true)?;
  apply_thresholds(ctx, directives);
  optimize_ast_inner(ctx, ast)
}

/// Optimizes an imported module body (`module_name` = its qualified name) or an ambient source
/// (`None`).  Any directives were applied before the run started, so they're only stripped.
pub(crate) fn optimize_module_ast(
  ctx: &EvalCtx,
  ast: &mut Program,
  module_name: Option<&str>,
) -> Result<(), ErrorStack> {
  let allowed = module_name.is_some()
    && match ctx.threshold_directive_module.borrow().as_deref() {
      Some(module) => Some(module) == module_name,
      None => true,
    };
  scan_threshold_directives(ctx, ast, allowed, true)?;
  optimize_ast_inner(ctx, ast)
}

fn optimize_ast_inner(ctx: &EvalCtx, ast: &mut Program) -> Result<(), ErrorStack> {
  crate::desugar::desugar_exits(ctx, ast)?;
  // Pre-resolve so closures created while const folding evaluates const subtrees already run
  // on the frame-based path; re-resolve at the end because folding rewrites closure bodies
  // (capture inlining, literal-closure folding).
  crate::resolve::resolve_program(ast)?;
  #[cfg(feature = "verify_types")]
  if crate::verify::skip_folding() {
    return Ok(());
  }
  default_optimizer_pipeline().run(ctx, ast)?;
  crate::resolve::resolve_program(ast)
}

#[test]
fn test_basic_constant_folding() {
  let mut expr = Expr::BinOp {
    op: BinOp::Add,
    lhs: Box::new(Expr::Literal {
      value: Value::Int(2),
      loc: SourceLoc::default(),
    }),
    rhs: Box::new(Expr::Literal {
      value: Value::Int(3),
      loc: SourceLoc::default(),
    }),
    pre_resolved_def_ix: None,
    loc: SourceLoc::default(),
  };
  let mut local_scope = ScopeTracker::default();
  let ctx = EvalCtx::default();
  optimize_expr(&ctx, &mut local_scope, &mut expr, true).unwrap();
  let Expr::Literal {
    value: Value::Int(5),
    ..
  } = expr
  else {
    panic!("Expected constant folding to produce 5");
  };
}

#[test]
fn test_vec3_const_folding() {
  let code = "vec3(1+2, 2, 3*1+0+1).zyx";

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();
  let val = match &ast.statements[0] {
    TopLevelStatement::Statement(Statement::Expr(expr)) => expr.as_literal().unwrap(),
    _ => unreachable!(),
  };
  assert!(matches!(val, Value::Vec3(v) if v.x == 4. && v.y == 2. && v.z == 3.));
}

#[test]
fn test_array_splat_const_folding() {
  let ctx = EvalCtx::default();
  let fold_stmt = |code: &str| -> Value {
    let mut ast = crate::parse_program_src(&ctx, code).unwrap();
    optimize_ast(&ctx, &mut ast).unwrap();
    match &ast.statements[0] {
      TopLevelStatement::Statement(Statement::Expr(expr)) => expr.as_literal().unwrap().clone(),
      _ => unreachable!(),
    }
  };

  // a lazy splat folds to a literal chain without being consumed...
  let val = fold_stmt("[*(0..5), 9]");
  let Value::Sequence(seq) = &val else {
    panic!("expected literal seq, got {val:?}");
  };
  assert!(crate::seq_as_eager(&**seq).is_none());

  // ...and doesn't poison downstream folds
  assert!(matches!(fold_stmt("[*(0..5), 9] | last"), Value::Int(9)));

  // all-eager splats fold to a plain eager seq
  let val = fold_stmt("[*[1, 2], 3]");
  let Value::Sequence(seq) = &val else {
    panic!("expected literal seq, got {val:?}");
  };
  assert_eq!(crate::seq_as_eager(&**seq).unwrap().inner.len(), 3);
}

#[test]
fn test_const_eval_side_effects() {
  let code = r#"
print(1+2)
//(1+2) | print
fn = || {
  print(1+2)
  return 1+2
}
fn() | print
print(fn())
fn | call | print
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();
}

/// An import leaves the fold-time rng state unknown, which blocks every fold flagged as
/// rng-consuming: a partially applied pure closure passed as an argument must not be.
#[test]
fn test_partial_closure_arg_folds_after_import() {
  let ctx = EvalCtx::default();
  let dep = ("dep".to_owned(), "x = 1".to_owned());
  ctx.module_sources.borrow_mut().insert(dep.0, dep.1);
  let code = r#"
import { } from "dep"
spine = |t: num, r: num = 5|: vec3 { v3(cos(t * tau) * r, 0, sin(t * tau) * r) }
m = rail_sweep(spine_resolution=8, ring_resolution=4, spine=spine(r=2), profile=rect(v2(0), v2(1, 1)), closed=true)
"#;
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();
  let Some(TopLevelStatement::Statement(Statement::Assignment { expr, .. })) =
    ast.statements.last()
  else {
    unreachable!()
  };
  assert!(matches!(expr.as_literal(), Some(Value::Mesh(_))));
}

/// A runtime-memo entry keyed on an address the cache doesn't keep alive could never hit — that
/// input is rebuilt elsewhere next run — so no key is produced for such a call.
#[test]
fn test_runtime_memo_requires_cache_held_inputs() {
  let ctx = crate::parse_and_eval_program("m = icosphere(1, 2)\nheld = [m, m]").unwrap();
  let [m, held] = ["m", "held"].map(|name| ctx.get_global(name).unwrap());
  let Some(Value::Callable(join)) = resolve_global("join") else {
    unreachable!()
  };
  let key = |seq: Value| runtime_memo_lookup(&ctx, &join, &[seq, m.clone()], &Default::default());
  assert!(key(held).is_some());
  let mut fresh = ArrayLitBuilder::with_capacity(1);
  fresh.push(m.clone());
  assert!(key(fresh.finish()).is_none());
}

/// The runtime memo only admits calls that were expensive, so a memoizable call inside a loop
/// can't flood the cache with one entry per iteration.
#[test]
fn test_runtime_memo_does_not_cache_cheap_calls_in_loops() {
  let ctx = EvalCtx::default();
  let code = "m = icosphere(1, 2)\n0..500 | for_each(|i| { m | trans(i, 0, 0) | render })";
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();
  let before = ctx.const_eval_cache.borrow().len();
  crate::eval_program_with_ctx(&ctx, &ast).unwrap();
  assert_eq!(ctx.rendered_meshes.len(), 500);
  assert!(ctx.const_eval_cache.borrow().len() < before + 8);
}

/// A closure that calls one of its params or locals folds like any other, so an effectful
/// callable must be caught wherever it could reach such a call: as a direct argument, inside a
/// sequence or map, behind a lazy wrapper, through a capture, or as a pipeline operand.
#[test]
fn test_effectful_callable_reaching_param_callee_not_const_folded() {
  for (code, expected) in [
    ("apply = |f, m| f(m)\napply(render, box(1))", 1),
    ("apply = |f, m| { m | f }\napply(render, box(1))", 1),
    ("render | (|f| f(box(1)))", 1),
    ("[render, render] -> |f| { f(box(1)) } | collect", 2),
    ("[render] | skip(0) -> |f| { f(box(1)) } | collect", 1),
    ("[[render]] | flatten -> |f| { f(box(1)) } | collect", 1),
    (
      "[[render]] -> |fs| { fs -> |f| { f(box(1)) } | collect } | collect",
      1,
    ),
    ("call_f = |{ f }| f(box(1))\ncall_f({ f: render })", 1),
    ("mk = |r| { |m| r(m) }\ng = mk(render)\ng(box(1))", 1),
    (
      "mk = |r| { |m| r(m) }\ng = mk(|m| { m | render })\n[box(1)] -> g | collect",
      1,
    ),
    (
      "twice = |f| { |m| f(f(m)) }\nh = twice(|m| { render(m); m })\nh(box(1))",
      2,
    ),
    (
      "fs = { go: render }\nrun = |fns, m| {\n  go = fns.go\n  go(m)\n}\nrun(fs, box(1))",
      1,
    ),
  ] {
    let ctx = EvalCtx::default();
    for run in 0..2 {
      ctx.rendered_meshes.inner.borrow_mut().clear();
      let mut ast = crate::parse_program_src(&ctx, code).unwrap();
      optimize_ast(&ctx, &mut ast).unwrap();
      assert_eq!(
        ctx.rendered_meshes.len(),
        0,
        "`{code}` rendered at fold time on run {run}"
      );
      crate::eval_program_with_ctx(&ctx, &ast).unwrap();
      assert_eq!(
        ctx.rendered_meshes.len(),
        expected,
        "`{code}` rendered the wrong number of meshes on run {run}"
      );
    }
  }
}

/// Ambient closures are minted at runtime, so what one invokes can sit in its captures rather
/// than in its body.
#[test]
fn test_ambient_closure_capturing_effectful_callable_not_const_folded() {
  let ctx = EvalCtx::default();
  let ambient = ctx
    .evaluate_module_to_scope("mk = |r| { |m| r(m) }\nshow = mk(render)\nkeep = mk(|m| m)")
    .unwrap();
  ctx.set_ambient_scope(ambient);
  for run in 0..2 {
    ctx.rendered_meshes.inner.borrow_mut().clear();
    let mut ast =
      crate::parse_program_src(&ctx, "a = [box(1)] -> show | collect\nb = keep(box(1))").unwrap();
    optimize_ast(&ctx, &mut ast).unwrap();
    assert_eq!(
      ctx.rendered_meshes.len(),
      0,
      "rendered at fold time on run {run}"
    );
    let Some(TopLevelStatement::Statement(Statement::Assignment { expr, .. })) =
      ast.statements.last()
    else {
      unreachable!()
    };
    assert!(expr.as_literal().is_some());
    crate::eval_program_with_ctx(&ctx, &ast).unwrap();
    assert_eq!(ctx.rendered_meshes.len(), 1);
  }
}

/// Inputs and named gizmos bake at fold time wherever a top-level statement is certain to
/// evaluate them, so what they feed folds; each control still registers exactly once per run.
#[test]
fn test_nested_inputs_and_named_gizmos_bake_at_fold_time() {
  let code = r#"
opts = { a: 1, b: 2 }
{ r } = { r: opts[input_select(name="mode", ["a", "b"])] }
off = gizmo("offset", v3(1, 0, 0))
m = icosphere(r, 2) | trans(off) | trans(0, input_float("h", 1.0) * 2, 0)
unnamed = gizmo(origin=v3(0))
m | apply_mat4(gizmo_transform("xf")) | render
"#;
  let ctx = EvalCtx::default();
  for _ in 0..2 {
    ctx.clear_run_outputs();
    ctx.current_module_unnamed_gizmo_count.set(0);
    let mut ast = crate::parse_program_src(&ctx, code).unwrap();
    optimize_ast(&ctx, &mut ast).unwrap();
    let is_const = |name: &str| {
      ast.statements.iter().any(|stmt| match stmt {
        TopLevelStatement::Statement(Statement::Assignment { name: n, expr, .. }) => {
          *n == ctx.interned_symbols.intern(name) && expr.as_literal().is_some()
        }
        _ => false,
      })
    };
    assert!(is_const("m") && is_const("off") && !is_const("unnamed"));
    crate::eval_program_with_ctx(&ctx, &ast).unwrap();
    assert_eq!(ctx.rendered_controls.len(), 2);
    let ids: Vec<_> = (ctx.rendered_gizmos.inner.borrow().iter())
      .map(|g| g.handle_id.clone())
      .collect();
    assert_eq!(ids, ["offset", "xf", "@0"]);
    assert_eq!(ctx.rendered_meshes.len(), 1);
  }
}

/// An rng-drawing lazy seq is collected at fold time only where the draws land exactly where
/// its consumer would have made them; a rerun then replays the cached elements and leaves the
/// rng stream where a cold run does.
#[test]
fn test_rng_seq_collected_for_whole_consumers_only() {
  let lhs_is_eager = |ctx: &EvalCtx, code: &str| {
    let mut ast = crate::parse_program_src(ctx, code).unwrap();
    optimize_ast(ctx, &mut ast).unwrap();
    crate::eval_program_with_ctx(ctx, &ast).unwrap();
    let Some(TopLevelStatement::Statement(Statement::Expr(Expr::BinOp { lhs, .. }))) =
      ast.statements.first()
    else {
      unreachable!()
    };
    matches!(lhs.as_literal(), Some(Value::Sequence(seq)) if crate::seq_as_eager(&**seq).is_some())
  };

  for code in [
    "0..4 -> || { box(randf() + 1) } | for_each(render)\nb = randf()",
    "0..4 -> || { box(randf() + 1) } | render\nb = randf()",
    "0..4 -> || { box(randf() + 1) } | for_each(|m| { m | trans(1, 0, 0) | render })\nb = randf()",
  ] {
    let ctx = EvalCtx::default();
    let mut runs = Vec::new();
    for _ in 0..2 {
      ctx.clear_run_outputs();
      ctx.reset_rng_to_default();
      assert!(lhs_is_eager(&ctx, code), "`{code}` was not collected");
      runs.push((ctx.rng_state(), ctx.get_global("b").unwrap().as_float()));
    }
    assert_eq!(ctx.rendered_meshes.len(), 4);
    assert_eq!(
      format!("{:?}", runs[0]),
      format!("{:?}", runs[1]),
      "`{code}`"
    );
  }

  let ctx = EvalCtx::default();
  for code in [
    "0..4 -> || { box(randf() + 1) } | for_each(|m| { m | trans(randf(), 0, 0) | render })",
    "0..4 -> || { box(randf() + 1) } | for_each(|m, i| { m | scale(1 + randi(0, 2)) | render })",
  ] {
    assert!(!lhs_is_eager(&ctx, code), "`{code}` was collected");
  }
}

/// After an import the fold-time rng stream is unknown, so a flatten that could draw must stay
/// lazy wherever its drawing elements come from — the callback body, a capture, or an upstream
/// element (ambient values arrive as constants) — while a pure nested grid still folds.
#[test]
fn test_flatten_rng_analysis_under_import() {
  for (code, folds) in [
    (
      "c = 0..3 -> |x| { 0..3 -> |y| { x + y } } | flatten | collect",
      true,
    ),
    (
      "c = 0..3 -> |x| { 0..3 -> |y| { randf() } } | flatten | collect",
      false,
    ),
    ("c = 0..1 -> |i| { rs[i] } | flatten | collect", false),
    ("c = rs -> |s| { s } | flatten | collect", false),
    ("c = 0..1 -> rc | flatten | collect", false),
    ("c = 0..1 -> rcm | flatten | collect", false),
    ("c = 0..1 -> |i| { ps[i] } | flatten | collect", true),
  ] {
    let ctx = EvalCtx::default();
    let ambient = ctx
      .evaluate_module_to_scope(
        "rs = [0..2 -> || { randf() }]\nps = [0..2 -> |i| { i * 2 }]\nmk = |s| { |i| s[i] }\nrc = \
         mk(rs)\nmkm = |m| { |i| m.s }\nrcm = mkm({ s: rs[0] })",
      )
      .unwrap();
    ctx.set_ambient_scope(ambient);
    ctx
      .module_sources
      .borrow_mut()
      .insert("dep".to_owned(), "x = 1".to_owned());
    let code = format!("import {{ }} from \"dep\"\n{code}");
    let mut ast = crate::parse_program_src(&ctx, &code).unwrap();
    optimize_ast(&ctx, &mut ast).unwrap();
    let Some(TopLevelStatement::Statement(Statement::Assignment { expr, .. })) =
      ast.statements.last()
    else {
      unreachable!()
    };
    assert_eq!(expr.as_literal().is_some(), folds, "`{code}`");
  }
}

/// A map copied with its cached "holds a callable" answer and then extended must not keep it.
#[test]
fn test_map_callable_flag_reset_on_insert() {
  let ctx = EvalCtx::default();
  let ambient = ctx
    .evaluate_module_to_scope("m0 = { a: 1 }\nk = len(m0)\nm1 = set_in(['f'], render, m0)")
    .unwrap();
  ctx.set_ambient_scope(ambient);
  let mut ast = crate::parse_program_src(&ctx, "call_f = |{ f }| f(box(1))\ncall_f(m1)").unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();
  assert_eq!(ctx.rendered_meshes.len(), 0);
  crate::eval_program_with_ctx(&ctx, &ast).unwrap();
  assert_eq!(ctx.rendered_meshes.len(), 1);
}

/// The other half: pure higher-order closures do fold.
#[test]
fn test_closures_calling_params_and_const_paths_fold() {
  for code in [
    "apply = |cb: fn, x| { cb(x) }\nout = 0..5 -> |i| { apply(|v| v * 2, i) } | collect",
    "grid = |n: int, cb: fn| { 0..n -> |x| { 0..n -> |y| cb(x, y) } | flatten }\nout = grid(3, \
     |x, y| box(1) | trans(x, y, 0)) | join",
    "p = path() | move(0, 0) | line(4, 2)\nf = |v| { p(1 - v) }\nout = 0..5 -> |i| { f(i / 5) } | \
     collect",
    "f = |u: num| {\n  q = u * 2\n  h = |v: num| q + v\n  h(3)\n}\nout = 0..5 -> f | collect",
  ] {
    let ctx = EvalCtx::default();
    let mut ast = crate::parse_program_src(&ctx, code).unwrap();
    optimize_ast(&ctx, &mut ast).unwrap();
    let Some(TopLevelStatement::Statement(Statement::Assignment { expr, .. })) =
      ast.statements.last()
    else {
      unreachable!()
    };
    assert!(expr.as_literal().is_some(), "`{code}` did not fold");
  }
}

/// Pure work feeding an effectful consumer still lands in the cache: a rerun renders the same
/// allocations instead of rebuilding them.
#[test]
fn test_rendered_seq_elements_cached_across_runs() {
  for code in [
    "f = |i| { box(1) | trans(i, 0, 0) }\n0..3 -> |i| { f(i) } | render",
    "0..3 -> |i| { box(1) | trans(i, 0, 0) } | for_each(render)",
    "xs = 0..3 -> |i| { box(1) | trans(i, 0, 0) }\nxs | for_each(|m| { m | render })",
  ] {
    let ctx = EvalCtx::default();
    let mut runs = Vec::new();
    for _ in 0..2 {
      ctx.rendered_meshes.inner.borrow_mut().clear();
      let mut ast = crate::parse_program_src(&ctx, code).unwrap();
      optimize_ast(&ctx, &mut ast).unwrap();
      crate::eval_program_with_ctx(&ctx, &ast).unwrap();
      let rendered = ctx.rendered_meshes.inner.borrow();
      runs.push(
        rendered
          .iter()
          .map(|r| Rc::as_ptr(&r.mesh))
          .collect::<Vec<_>>(),
      );
    }
    assert_eq!(runs[0].len(), 3);
    assert_eq!(runs[0], runs[1], "`{code}` rebuilt its meshes on rerun");
  }
}

/// Higher-order builtins are pure themselves but become side-effectful when handed a
/// side-effectful callback.  Const-folding those calls bakes the effect into the const-eval
/// cache, so it fires on the first run and silently vanishes on every subsequent one.
#[test]
fn test_side_effectful_callback_arg_not_const_folded() {
  let ctx = EvalCtx::default();
  for code in [
    "for_each(render, 0..2 -> |i| box(10))",
    "0..2 -> |i| { box(10) } | for_each(render)",
    "0..2 -> |i| { box(10) } | for_each(|m| render(m))",
    "0..2 -> |i| { render(box(10)); i } | collect",
  ] {
    for run in 0..2 {
      ctx.rendered_meshes.inner.borrow_mut().clear();
      let mut ast = crate::parse_program_src(&ctx, code).unwrap();
      optimize_ast(&ctx, &mut ast).unwrap();
      crate::eval_program_with_ctx(&ctx, &ast).unwrap();
      assert_eq!(
        ctx.rendered_meshes.len(),
        2,
        "`{code}` rendered the wrong number of meshes on run {run}"
      );
    }
  }
}

#[test]
fn test_builtin_alias_ident_optimizes_to_callable() {
  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, "fn = trans").unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let TopLevelStatement::Statement(Statement::Assignment { expr, .. }) = &ast.statements[0] else {
    panic!("Expected assignment");
  };
  assert!(matches!(expr.as_literal(), Some(Value::Callable(_))));
}

#[test]
fn test_basic_const_closure_eval() {
  let code = r#"
fn = |x| x + 1
y = fn(2)
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let TopLevelStatement::Statement(Statement::Assignment { name, expr, .. }) = &ast.statements[1]
  else {
    panic!("Expected second statement to be an assignment");
  };
  assert_eq!(*name, ctx.interned_symbols.intern("y"));
  let Expr::Literal {
    value: Value::Int(3),
    ..
  } = expr
  else {
    panic!("Expected constant folding to produce 3");
  };
}

#[test]
fn test_basic_const_closure_eval_2() {
  let code = r#"
a = 1
fn = |x| x + a
y = fn(2, a)
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let TopLevelStatement::Statement(Statement::Assignment { name, expr, .. }) = &ast.statements[2]
  else {
    panic!("Expected second statement to be an assignment");
  };
  assert_eq!(*name, ctx.interned_symbols.intern("y"));
  match expr {
    Expr::Literal {
      value: Value::Int(3),
      ..
    } => {}
    _ => panic!("Expected constant folding to produce 3, found: {expr:?}"),
  };
}

#[test]
fn test_basic_const_closure_eval_3() {
  let code = r#"
xyz=2
x = [
  box(1) | warp(|v| v * 2),
  box(xyz)
] | join
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  // the whole thing should get const-eval'd to a mesh at the AST level
  let TopLevelStatement::Statement(Statement::Assignment { expr, .. }) = &ast.statements[1] else {
    unreachable!();
  };
  assert!(
    matches!(
      expr,
      Expr::Literal {
        value: Value::Mesh(_),
        ..
      }
    ),
    "Expected constant folding to produce a mesh, found: {expr:?}"
  );
}

#[test]
fn test_basic_const_closure_eval_4() {
  let code = r#"
x = 1
fn = |a| {
  foo = 1
  bar = 1
  baz = || x + 1
  return a + x + foo + bar + baz()
}
y = fn(2)
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let TopLevelStatement::Statement(Statement::Assignment { name, expr, .. }) = &ast.statements[2]
  else {
    panic!("Expected second statement to be an assignment");
  };
  assert_eq!(*name, ctx.interned_symbols.intern("y"));
  let Expr::Literal {
    value: Value::Int(7),
    ..
  } = expr
  else {
    panic!("Expected constant folding to produce 7, found: {expr:?}");
  };
}

#[test]
fn test_block_const_folding() {
  let code = r#"
{
  a = 1
  b = 2
  c = a + b
  3
}
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let TopLevelStatement::Statement(Statement::Expr(expr)) = &ast.statements[0] else {
    panic!("Expected first statement to be an expression");
  };
  let Expr::Literal {
    value: Value::Int(3),
    ..
  } = expr
  else {
    panic!("Expected constant folding to produce 3, found: {expr:?}");
  };
}

#[test]
fn test_pre_resolve_builtin_signature() {
  let code = r#"
cb = |x: int| add(x+1, 1)
y = cb(2)
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let st1 = ast.statements[0].clone();
  let closure_body = match st1 {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Callable(callable),
        ..
      } => match &*callable {
        Callable::Closure(closure) => closure.body.clone(),
        _ => unreachable!(),
      },
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };
  let call_target = match &closure_body.0[0] {
    Statement::Expr(expr) => match expr {
      Expr::Call {
        call:
          FunctionCall {
            target: FunctionCallTarget::Literal(target),
            ..
          },
        ..
      } => target,
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };
  let pre_resolved_sig = match &**call_target {
    Callable::Builtin {
      pre_resolved_signature,
      ..
    } => pre_resolved_signature,
    _ => unreachable!(),
  };
  let pre_resolved_sig = pre_resolved_sig.as_ref().unwrap();
  assert_eq!(pre_resolved_sig.def_ix, 3);
  assert_eq!(pre_resolved_sig.arg_refs.len(), 2);
  assert!(matches!(
    &pre_resolved_sig.arg_refs[0],
    crate::ArgRef::Positional(0)
  ));
  assert!(matches!(
    &pre_resolved_sig.arg_refs[1],
    crate::ArgRef::Positional(1)
  ));
}

#[test]
fn test_const_eval_with_local_shadowing() {
  let src = r#"
x = 1
fn = |a| {
  x = x + a
  x
}
y = fn(2)
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, src).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let TopLevelStatement::Statement(Statement::Assignment { name, expr, .. }) = &ast.statements[2]
  else {
    panic!("Expected second statement to be an assignment");
  };
  assert_eq!(*name, ctx.interned_symbols.intern("y"));
  let Expr::Literal {
    value: Value::Int(3),
    ..
  } = expr
  else {
    panic!("Expected constant folding to produce 3, found: {expr:?}");
  };
}

#[test]
fn test_preresolve_binop_def_ix_basic() {
  let src = r#"
f = |a: int, b: int| { a + b }
x = f(2, 3)
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, src).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let st1 = ast.statements[0].clone();
  let closure_body = match st1 {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Callable(callable),
        ..
      } => match &*callable {
        Callable::Closure(closure) => closure.body.clone(),
        _ => unreachable!(),
      },
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };
  let binop_def_ix = match &closure_body.0[0] {
    Statement::Expr(expr) => match expr {
      Expr::BinOp {
        pre_resolved_def_ix,
        ..
      } => pre_resolved_def_ix,
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };
  assert_eq!(*binop_def_ix, Some(3)); // int + int
}

#[test]
fn test_preresolve_binop_def_ix_advanced() {
  let src = r#"
fn = || {
  0..
    -> || { randv(-5, 5) }
    | filter(|p: vec3| {
      noise = fbm(p * 0.0283)
      noise > 0.5
      // (noise > -0.31 && noise < -0.3) ||
      //   (noise > 0.01 && noise < 0.02) ||
      //   (noise > 0.21 && noise < 0.22) ||
      //   (noise > 0.48 && noise < 0.49) ||
      //   (noise > 0.78 && noise < 0.79)
    })
    | take(550)
    | convex_hull
}"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, src).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let st1 = ast.statements[0].clone();
  let closure_body = match st1 {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Callable(callable),
        ..
      } => match &*callable {
        Callable::Closure(closure) => closure.body.clone(),
        _ => unreachable!(),
      },
      Expr::Closure { body, .. } => body.clone(),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };
  let expr = match &closure_body.0[0] {
    Statement::Expr(expr) => expr.clone(),
    Statement::Return {
      value: Some(expr), ..
    } => expr.clone(),
    _ => unreachable!(),
  };
  let expr = match expr {
    Expr::BinOp {
      op: BinOp::Pipeline,
      lhs,
      rhs: _, // convex_hull
      pre_resolved_def_ix: _,
      ..
    } => (*lhs).clone(),
    _ => unreachable!(),
  };
  let expr = match expr {
    Expr::BinOp {
      op: BinOp::Pipeline,
      lhs,
      rhs: _, // take
      pre_resolved_def_ix: _,
      ..
    } => (*lhs).clone(),
    _ => unreachable!(),
  };
  let expr = match expr {
    Expr::BinOp {
      op: BinOp::Pipeline,
      lhs: _, // range
      rhs,
      pre_resolved_def_ix: _,
      ..
    } => (*rhs).clone(),
    _ => unreachable!(),
  };

  let filter_paf = match expr {
    Expr::Literal {
      value: Value::Callable(callable),
      ..
    } => match &*callable {
      Callable::PartiallyAppliedFn(paf) => paf.clone(),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };
  let cb = match filter_paf.args[0].clone() {
    Value::Callable(callable) => match &*callable {
      Callable::Closure(closure) => closure.clone(),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let stmt0 = &cb.body.0[0];
  match stmt0 {
    Statement::Assignment {
      name: _,
      expr,
      type_hint: _,
      ..
    } => match expr {
      Expr::Call {
        call:
          FunctionCall {
            args,
            kwargs: _,
            target,
            target_res: _,
          },
        ..
      } => {
        let arg0 = &args[0];
        match arg0 {
          Expr::BinOp {
            op: BinOp::Mul,
            pre_resolved_def_ix,
            ..
          } => {
            assert!(pre_resolved_def_ix.is_some());
          }
          _ => unreachable!(),
        }

        match target {
          FunctionCallTarget::Literal(callable) => match &**callable {
            Callable::Builtin {
              pre_resolved_signature,
              ..
            } => assert!(pre_resolved_signature.is_some()),
            _ => unreachable!(),
          },
          _ => unreachable!(),
        }
      }
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  // noise > 0.5
  let stmt1 = &cb.body.0[1];
  match stmt1 {
    Statement::Expr(expr) => match expr {
      Expr::BinOp {
        op: BinOp::Gt,
        pre_resolved_def_ix,
        ..
      } => {
        assert!(pre_resolved_def_ix.is_some());
      }
      _ => unreachable!(),
    },
    _ => unreachable!(),
  }
}

#[test]
fn test_assoc_constant_folding_right_chain() {
  let code = r#"
fn = |x| 1 + (1 + (1 + x))
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let st0 = ast.statements[0].clone();
  let closure_body = match st0 {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Callable(callable),
        ..
      } => match &*callable {
        Callable::Closure(closure) => closure.body.clone(),
        _ => unreachable!(),
      },
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let expr = match &closure_body.0[0] {
    Statement::Expr(expr) => expr,
    Statement::Return {
      value: Some(expr), ..
    } => expr,
    _ => unreachable!(),
  };
  match expr {
    Expr::BinOp {
      op: BinOp::Add,
      lhs,
      rhs,
      pre_resolved_def_ix: _,
      ..
    } => {
      assert!(matches!(lhs.as_literal(), Some(Value::Int(3))));
      assert!(matches!(
        **rhs,
        Expr::Ident { name: id, .. } if id == ctx.interned_symbols.intern("x")
      ));
    }
    _ => panic!("Expected an add expression, found: {expr:?}"),
  };
}

/// `mesh * vec` and `mesh * num` are both scales, which compose, so the mat4 associativity gate
/// must not block them.
#[test]
fn test_assoc_constant_folding_folds_mesh_scale_chain() {
  // The mesh has to come from a param; a literal `box(...)` const-folds whole and never reaches
  // the associative pass.
  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, "fn = |m: mesh| m * v3(2, 3, 4) * 2").unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let closure_body = match &ast.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Callable(callable),
        ..
      } => match &**callable {
        Callable::Closure(closure) => closure.body.clone(),
        _ => unreachable!(),
      },
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };
  let expr = match &closure_body.0[0] {
    Statement::Expr(expr) => expr,
    Statement::Return {
      value: Some(expr), ..
    } => expr,
    _ => unreachable!(),
  };
  match expr {
    Expr::BinOp {
      op: BinOp::Mul,
      rhs,
      ..
    } => assert!(
      matches!(rhs.as_literal(), Some(Value::Vec3(v)) if *v == crate::Vec3::new(4., 6., 8.)),
      "expected the two scale literals to fold into v3(4, 6, 8), found rhs: {rhs:?}"
    ),
    _ => panic!("expected a mul expression, found: {expr:?}"),
  }
}

#[test]
fn test_assoc_constant_folding_left_chain() {
  let code = r#"
fn = |x| (x + 1) + 1
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let st0 = ast.statements[0].clone();
  let closure_body = match st0 {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Callable(callable),
        ..
      } => match &*callable {
        Callable::Closure(closure) => closure.body.clone(),
        _ => unreachable!(),
      },
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let expr = match &closure_body.0[0] {
    Statement::Expr(expr) => expr,
    _ => unreachable!(),
  };
  match expr {
    Expr::BinOp {
      op: BinOp::Add,
      lhs,
      rhs,
      pre_resolved_def_ix: _,
      ..
    } => {
      assert!(matches!(
        **lhs,
        Expr::Ident { name: id, .. } if id == ctx.interned_symbols.intern("x")
      ));
      assert!(matches!(rhs.as_literal(), Some(Value::Int(2))));
    }
    _ => panic!("Expected an add expression, found: {expr:?}"),
  };
}

#[test]
fn test_assoc_constant_folding_float_right_chain() {
  let code = r#"
fn = |x| 1.5 + (2.5 + x)
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let st0 = ast.statements[0].clone();
  let closure_body = match st0 {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Callable(callable),
        ..
      } => match &*callable {
        Callable::Closure(closure) => closure.body.clone(),
        _ => unreachable!(),
      },
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let expr = match &closure_body.0[0] {
    Statement::Expr(expr) => expr,
    _ => unreachable!(),
  };
  match expr {
    Expr::BinOp {
      op: BinOp::Add,
      lhs,
      rhs,
      pre_resolved_def_ix: _,
      ..
    } => {
      assert!(matches!(lhs.as_literal(), Some(Value::Float(f)) if *f == 4.0));
      assert!(matches!(
        **rhs,
        Expr::Ident { name: id, .. } if id == ctx.interned_symbols.intern("x")
      ));
    }
    _ => panic!("Expected an add expression, found: {expr:?}"),
  };
}

#[test]
fn test_assoc_constant_folding_vec2_add() {
  let code = r#"
fn = |v: vec2| vec2(1, 2) + (vec2(3, 4) + v)
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let st0 = ast.statements[0].clone();
  let closure_body = match st0 {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Callable(callable),
        ..
      } => match &*callable {
        Callable::Closure(closure) => closure.body.clone(),
        _ => unreachable!(),
      },
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let expr = match &closure_body.0[0] {
    Statement::Expr(expr) => expr,
    _ => unreachable!(),
  };
  match expr {
    Expr::BinOp {
      op: BinOp::Add,
      lhs,
      rhs,
      pre_resolved_def_ix: _,
      ..
    } => {
      assert!(matches!(
        lhs.as_literal(),
        Some(Value::Vec2(v)) if v.x == 4. && v.y == 6.
      ));
      assert!(matches!(
        **rhs,
        Expr::Ident { name: id, .. } if id == ctx.interned_symbols.intern("v")
      ));
    }
    _ => panic!("Expected an add expression, found: {expr:?}"),
  };
}

#[test]
fn test_assoc_constant_folding_vec3_mul() {
  let code = r#"
fn = |v: vec3| 2. * (3. * v)
"#;

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  let st0 = ast.statements[0].clone();
  let closure_body = match st0 {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Callable(callable),
        ..
      } => match &*callable {
        Callable::Closure(closure) => closure.body.clone(),
        _ => unreachable!(),
      },
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let expr = match &closure_body.0[0] {
    Statement::Expr(expr) => expr,
    _ => unreachable!(),
  };
  match expr {
    Expr::BinOp {
      op: BinOp::Mul,
      lhs,
      rhs,
      pre_resolved_def_ix: _,
      ..
    } => {
      assert!(matches!(lhs.as_literal(), Some(Value::Float(f)) if *f == 6.));
      assert!(matches!(
        **rhs,
        Expr::Ident { name: id, .. } if id == ctx.interned_symbols.intern("v")
      ));
    }
    _ => panic!("Expected a mul expression, found: {expr:?}"),
  };
}

#[test]
fn test_rng_const_folding_top_level() {
  let code = "a = randf()";

  let ctx = EvalCtx::default();
  let mut ast = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  match &ast.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => {
      assert!(matches!(
        expr,
        Expr::Literal {
          value: Value::Float(_),
          ..
        }
      ));
    }
    _ => unreachable!(),
  }
}

#[test]
fn test_seeded_rng_const_folds_without_global_rng_state() {
  for name in ["srandf", "srandi", "srandv"] {
    let Some(Value::Callable(callable)) = resolve_global(name) else {
      panic!("Expected `{name}` to resolve to a callable");
    };
    assert!(!callable.is_side_effectful(), "`{name}` should be pure");
    assert!(
      !callable.is_rng_dependent(),
      "`{name}` should not require global rng state"
    );
  }

  let ctx = EvalCtx::default();
  ctx.reset_rng_to_default();
  let rng_before = ctx.rng_state();
  let mut ast = crate::parse_program_src(&ctx, "a = srandf(7)").unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();

  match &ast.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => {
      assert!(matches!(
        expr,
        Expr::Literal {
          value: Value::Float(_),
          ..
        }
      ));
    }
    _ => unreachable!(),
  }
  assert_eq!(ctx.rng_state(), rng_before);
}

#[test]
fn test_const_eval_cache_persists_across_runs() {
  let code = "a = box(1) | scale(0.2) | trans(0, 10, 0)";

  let ctx = EvalCtx::default();
  let mut ast1 = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast1).unwrap();

  let mesh1 = match &ast1.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Mesh(mesh),
        ..
      } => Rc::clone(mesh),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let mut ast2 = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast2).unwrap();

  let mesh2 = match &ast2.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Mesh(mesh),
        ..
      } => Rc::clone(mesh),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  assert!(Rc::ptr_eq(&mesh1, &mesh2));
}

#[test]
fn test_const_eval_cache_persists_across_runs_with_closure_map() {
  let code = "a = 0..4 -> |x| x + 1";

  let ctx = EvalCtx::default();
  let mut ast1 = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast1).unwrap();

  let seq1 = match &ast1.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Sequence(seq),
        ..
      } => Rc::clone(seq),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let mut ast2 = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast2).unwrap();

  let seq2 = match &ast2.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Sequence(seq),
        ..
      } => Rc::clone(seq),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  assert!(Rc::ptr_eq(&seq1, &seq2));
}

#[test]
fn test_const_eval_cache_persists_across_runs_with_closure_const_capture() {
  let code = r#"
offset = 2
a = 0..4 -> |x| x + offset
"#;

  let ctx = EvalCtx::default();
  let mut ast1 = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast1).unwrap();

  let seq1 = match &ast1.statements[1] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Sequence(seq),
        ..
      } => Rc::clone(seq),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let mut ast2 = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast2).unwrap();

  let seq2 = match &ast2.statements[1] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Sequence(seq),
        ..
      } => Rc::clone(seq),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  assert!(Rc::ptr_eq(&seq1, &seq2));
}

#[test]
fn test_const_eval_cache_persists_across_runs_with_path_pipeline() {
  let code = r#"
distance = 1
path_sampler = path() | move(0, 0) | line(distance, 0) | line(distance, distance)
"#;

  let ctx = EvalCtx::default();
  let literal_path = |ast: &crate::ast::Program| match &ast.statements[1] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Path(path),
        ..
      } => Rc::clone(path),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };
  let mut ast1 = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast1).unwrap();
  let path1 = literal_path(&ast1);

  let mut ast2 = crate::parse_program_src(&ctx, code).unwrap();
  optimize_ast(&ctx, &mut ast2).unwrap();
  let path2 = literal_path(&ast2);

  assert!(Rc::ptr_eq(&path1, &path2));

  // should be functional
  let ctx = crate::parse_and_eval_program(code).unwrap();
  let sampler = ctx.get_global("path_sampler").unwrap();
  let sampler = sampler.as_path().unwrap();
  let at = |t: f32| sampler.eval_at(t, &ctx).unwrap();
  assert_eq!(at(0.), crate::Vec2::new(0., 0.));
  assert_eq!(at(0.25), crate::Vec2::new(0.5, 0.));
  assert_eq!(at(0.5), crate::Vec2::new(1., 0.));
  assert_eq!(at(1.), crate::Vec2::new(1., 1.));
}

#[cfg(test)]
fn optimize_and_get_mesh(ctx: &EvalCtx, code: &str, stmt_index: usize) -> Rc<crate::MeshHandle> {
  let mut ast = crate::parse_program_src(ctx, code).unwrap();
  optimize_ast(ctx, &mut ast).unwrap();
  match &ast.statements[stmt_index] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Mesh(mesh),
        ..
      } => Rc::clone(mesh),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  }
}

#[cfg(test)]
fn optimize_and_get_sequence(
  ctx: &EvalCtx,
  code: &str,
  stmt_index: usize,
) -> Rc<dyn crate::Sequence> {
  let mut ast = crate::parse_program_src(ctx, code).unwrap();
  optimize_ast(ctx, &mut ast).unwrap();
  match &ast.statements[stmt_index] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Sequence(seq),
        ..
      } => Rc::clone(seq),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  }
}

#[test]
fn test_const_eval_cache_persists_across_runs_with_rng_closure_pipeline() {
  let code = r#"
points = 0..200
  -> || randv(0, 10)
  | filter(|v| len(v) < 20)
  | convex_hull
"#;

  let ctx = EvalCtx::default();
  let rng_state = ctx.rng_state();

  let mesh1 = optimize_and_get_mesh(&ctx, code, 0);
  ctx.set_rng_state(rng_state);
  let mesh2 = optimize_and_get_mesh(&ctx, code, 0);

  assert!(Rc::ptr_eq(&mesh1, &mesh2));
}

#[test]
fn test_const_eval_cache_persists_across_runs_with_rng_closure_const_capture() {
  let code = r#"
max = 10
points = 0..200
  -> || randv(0, max)
  | filter(|v| len(v) < 20)
  | convex_hull
"#;

  let ctx = EvalCtx::default();
  let rng_state = ctx.rng_state();

  let mesh1 = optimize_and_get_mesh(&ctx, code, 1);
  ctx.set_rng_state(rng_state);
  let mesh2 = optimize_and_get_mesh(&ctx, code, 1);

  assert!(Rc::ptr_eq(&mesh1, &mesh2));
}

#[test]
fn test_const_eval_cache_persists_across_runs_with_nested_closure_map() {
  let code = r#"
num_contours = 3
points_per_contour = 4

contours = 0..num_contours -> |i| {
  a = i + 1
  0..points_per_contour -> |j| { a + j }
}
"#;

  let ctx = EvalCtx::default();

  let seq1 = optimize_and_get_sequence(&ctx, code, 2);
  let seq2 = optimize_and_get_sequence(&ctx, code, 2);

  assert!(Rc::ptr_eq(&seq1, &seq2));
}

#[test]
fn test_closure_hash_distinguishes_body() {
  let ctx = EvalCtx::default();

  let code1 = "a = 0..4 -> |x| x + 1";
  let mut ast1 = crate::parse_program_src(&ctx, code1).unwrap();
  optimize_ast(&ctx, &mut ast1).unwrap();
  let seq1 = match &ast1.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Sequence(seq),
        ..
      } => Rc::clone(seq),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  let code2 = "a = 0..4 -> |x| x + 2";
  let mut ast2 = crate::parse_program_src(&ctx, code2).unwrap();
  optimize_ast(&ctx, &mut ast2).unwrap();
  let seq2 = match &ast2.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Sequence(seq),
        ..
      } => Rc::clone(seq),
      _ => unreachable!(),
    },
    _ => unreachable!(),
  };

  assert!(!Rc::ptr_eq(&seq1, &seq2));
}

#[test]
fn test_closure_hash_distinguishes_captures() {
  let code = r#"
make_scaler = |k| |x| x * k
s2 = make_scaler(2)
s3 = make_scaler(3)
a = [1, 2, 3] | map(s2) | reduce(|acc, x| acc + x)
b = [1, 2, 3] | map(s3) | reduce(|acc, x| acc + x)
print(a)
print(b)
"#;
  let ctx = crate::parse_and_eval_program(code).unwrap();
  let prints = ctx.prints.borrow();
  assert!(
    prints[0].contains("12") && prints[1].contains("18"),
    "{prints:?}"
  );
}

/// A call through an arg-bound target must not be const-evaled: the callee is unknowable at
/// fold time and may be effectful (hoisting it corrupts effect order).
#[test]
fn test_effectful_call_through_arg_target_not_folded() {
  let code = r#"
print("first")
f = |g| g(42)
f(print)
"#;
  let ctx = crate::parse_and_eval_program(code).unwrap();
  let prints = ctx.prints.borrow();
  assert_eq!(prints.len(), 2, "{prints:?}");
  assert!(prints[0].contains("first"), "{prints:?}");
  assert!(prints[1].contains("42"), "{prints:?}");
}

/// An effectful literal callable applied via pipeline inside a closure body must block the
/// fold the same way a direct call does.
#[test]
fn test_effectful_pipeline_literal_not_folded() {
  let code = r#"
print("first")
f = || 5 | print
f()
"#;
  let ctx = crate::parse_and_eval_program(code).unwrap();
  let prints = ctx.prints.borrow();
  assert_eq!(prints.len(), 2, "{prints:?}");
  assert!(prints[0].contains("first"), "{prints:?}");
  assert!(prints[1].contains('5'), "{prints:?}");
}

/// A pipeline whose rhs aliases an arg is an unknowable (possibly effectful) callee.
#[test]
fn test_effectful_pipeline_through_arg_alias_not_folded() {
  let code = r#"
print("first")
f = |a| 5 | a
f(print)
"#;
  let ctx = crate::parse_and_eval_program(code).unwrap();
  let prints = ctx.prints.borrow();
  assert_eq!(prints.len(), 2, "{prints:?}");
  assert!(prints[0].contains("first"), "{prints:?}");
  assert!(prints[1].contains('5'), "{prints:?}");
}

/// A transitive capture of a name that shadows a builtin must block the literal-closure fold:
/// standalone resolution would materialize the builtin, silently un-shadowing the user binding.
#[test]
fn test_transitive_capture_of_builtin_shadow_not_folded() {
  let code = r#"
sin = if true { 5 } else { 6 }
f = || || sin
f() | call | print
"#;
  let ctx = crate::parse_and_eval_program(code).unwrap();
  let prints = ctx.prints.borrow();
  assert_eq!(prints.len(), 1, "{prints:?}");
  assert!(prints[0].contains('5'), "{prints:?}");
}

/// Ambient (prelude) closures are runtime-minted with no purity gate, so an effectful body
/// must block fold-time invocation — otherwise its effects run during optimization
/// (reordered ahead of earlier statements, or swallowed entirely in flows that reset print
/// state between optimize and eval).
#[test]
fn test_effectful_ambient_closure_not_const_evaled() {
  let ctx = EvalCtx::default();
  let ambient = ctx
    .evaluate_module_to_scope("logging_helper = |x| { print(x)\n x }")
    .unwrap();
  ctx.set_ambient_scope(ambient);
  ctx.prints.borrow_mut().clear();

  let mut ast = crate::parse_program_src(&ctx, "print(\"first\")\nlogging_helper(42)").unwrap();
  optimize_ast(&ctx, &mut ast).unwrap();
  assert!(
    ctx.prints.borrow().is_empty(),
    "effects ran at fold time: {:?}",
    ctx.prints.borrow()
  );
  crate::eval_program_with_ctx(&ctx, &ast).unwrap();
  let prints = ctx.prints.borrow();
  assert_eq!(prints.len(), 2, "{prints:?}");
  assert!(prints[0].contains("first"), "{prints:?}");
  assert!(prints[1].contains("42"), "{prints:?}");
}

/// When the fold-time rng stream can't be proven in sync with runtime (seed applied through
/// an alias → fold_rng_unknown), a block containing rng draws must defer to runtime instead
/// of baking a draw from the unseeded fold-time stream.
#[test]
fn test_block_fold_defers_rng_when_fold_stream_unknown() {
  let aliased = r#"
s = set_rng_seed
s(12345)
a = { randf() }
"#;
  let direct = r#"
set_rng_seed(12345)
a = randf()
"#;
  let ctx1 = crate::parse_and_eval_program(aliased).unwrap();
  let ctx2 = crate::parse_and_eval_program(direct).unwrap();
  let a1 = ctx1.get_global("a").unwrap().as_float().unwrap();
  let a2 = ctx2.get_global("a").unwrap().as_float().unwrap();
  assert_eq!(
    a1.to_bits(),
    a2.to_bits(),
    "aliased-seed block draw {a1} != direct-seed draw {a2}"
  );
}

/// A block whose reachable fall-through type is Unknown (call through an arg) must not be
/// narrowed to its break-exit type — the optimizer would pre-resolve the wrong binop impl
/// and the runtime value would hit a mismatched monomorphic apply (panic/wasm trap).
#[test]
fn test_break_exit_type_does_not_narrow_reachable_unknown() {
  let code = r#"
f = |g, c| {
  v = {
    if c { break 1 }
    g(0)
  }
  v + 1
}
res = f(|x| vec3(1.0, 2.0, 3.0), false)
print(res)
"#;
  let ctx = crate::parse_and_eval_program(code).unwrap();
  let prints = ctx.prints.borrow();
  assert!(prints[0].contains("Vec3"), "{prints:?}");
}

#[test]
fn test_bad_optim_repro() {
  let code = r#"
build_curl = || {
  build_path = || [v3(0), v3(1)]

  contours = [build_path()]
    -> collect
    | collect

  0..len(contours[0])
    -> |i| { 0..4 -> |j| contours[0][i] }
    | stitch_contours
}

build_curl()"#;

  crate::parse_and_eval_program(code).unwrap();
}

/// E2E coverage of the ambient-state model: analyzable top-level setter statements execute at
/// fold time (so readers fold correctly *and* stay cached per settings/seed), everything the
/// optimizer can't order-track degrades to runtime evaluation, and threshold setters are
/// rejected outside top-level statement position.
#[cfg(test)]
mod ambient_state_tests {
  use super::*;
  use crate::{parse_and_eval_program, parse_and_eval_program_with_ctx, parse_program_src};

  const EMBED_PLATE: &str = r#"
mesh = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=0.5,
  split_seams=true
)
"#;

  // Mimics `geoscript_repl_reset`'s per-run ambient state restoration.
  fn repl_reset(ctx: &EvalCtx) {
    ctx.reset_ambient_settings();
    ctx.reset_rng_to_default();
  }

  fn plate_vert_count(ctx: &EvalCtx, src: &str) -> usize {
    repl_reset(ctx);
    parse_and_eval_program_with_ctx(src.to_owned(), ctx, false).unwrap();
    let mesh = ctx.get_global("mesh").unwrap();
    mesh.as_mesh().unwrap().mesh.vertices.len()
  }

  fn eval_x(ctx: &EvalCtx, src: &str) -> f32 {
    repl_reset(ctx);
    parse_and_eval_program_with_ctx(src.to_owned(), ctx, false).unwrap();
    ctx.get_global("x").unwrap().as_float().unwrap()
  }

  fn assignment_is_folded(src: &str, name: &str) -> bool {
    let ctx = EvalCtx::default();
    let mut ast = parse_program_src(&ctx, src).unwrap();
    optimize_ast(&ctx, &mut ast).unwrap();
    ast
      .statements
      .iter()
      .find_map(|s| match s {
        TopLevelStatement::Statement(Statement::Assignment { name: n, expr, .. })
          if ctx.with_resolved_sym(*n, |s| s == name) =>
        {
          Some(expr.as_literal().is_some())
        }
        _ => None,
      })
      .unwrap()
  }

  // A const-arg threshold setter executes at fold time: the downstream reader still const-folds
  // AND the folded result reflects the runtime setting (179° suppresses the cap/wall creases the
  // default threshold produces).
  #[test]
  fn threshold_setter_folds_and_is_honored() {
    let ctx = EvalCtx::default();
    let creased = plate_vert_count(&ctx, EMBED_PLATE);
    let smooth = plate_vert_count(
      &ctx,
      &format!("set_sharp_angle_threshold(179)\n{EMBED_PLATE}"),
    );
    assert!(smooth < creased, "{smooth} !< {creased}");
    assert!(
      assignment_is_folded(
        &format!("set_sharp_angle_threshold(179)\n{EMBED_PLATE}"),
        "mesh"
      ),
      "reader after an analyzable setter must still const-fold"
    );
  }

  // The batch case: one persistent ctx running programs with different thresholds must not serve
  // cache entries across settings (keys include the live threshold values).
  #[test]
  fn threshold_cache_isolated_across_batch_runs() {
    let ctx = EvalCtx::default();
    let smooth_a = plate_vert_count(
      &ctx,
      &format!("set_sharp_angle_threshold(179)\n{EMBED_PLATE}"),
    );
    let creased = plate_vert_count(&ctx, EMBED_PLATE);
    let smooth_b = plate_vert_count(
      &ctx,
      &format!("set_sharp_angle_threshold(179)\n{EMBED_PLATE}"),
    );
    assert!(smooth_a < creased);
    assert_eq!(smooth_a, smooth_b);
  }

  // Threshold setters are directives: anything but one literal-arg top-level statement each is
  // a compile error pointing at the alternatives; `set_rng_seed` stays legal anywhere.
  #[test]
  fn threshold_directive_misuse_rejected() {
    for src in [
      "f = || set_sharp_angle_threshold(60)",
      "x = if 1 < 2 { set_curve_angle_threshold(5) } else { nil }",
      "f = set_sharp_angle_threshold\ng = || f(60)",
      "n = 600\nset_sharp_angle_threshold(n / 10)",
      "set_sharp_angle_threshold(input_float(\"t\", 179))",
      "set_curve_angle_threshold(5)\nset_curve_angle_threshold(6)",
      "set_curve_angle_threshold(0)",
    ] {
      let err = parse_and_eval_program(src).unwrap_err();
      let msg = format!("{err}");
      assert!(msg.contains("top-level statement"), "`{src}`: {msg}");
    }
    parse_and_eval_program("f = || set_rng_seed(5)\nf()").unwrap();
  }

  // `set_rng_seed` executes at fold time: a downstream const-arg rng call folds, reproduces
  // across reruns of a shared ctx, and differs across seeds.
  #[test]
  fn rng_seed_folds_deterministically() {
    let ctx = EvalCtx::default();
    let a1 = eval_x(&ctx, "set_rng_seed(7)\nx = randf(0, 1)");
    let b = eval_x(&ctx, "set_rng_seed(8)\nx = randf(0, 1)");
    let a2 = eval_x(&ctx, "set_rng_seed(7)\nx = randf(0, 1)");
    assert_eq!(a1, a2);
    assert_ne!(a1, b);
    assert!(assignment_is_folded(
      "set_rng_seed(7)\nx = randf(0, 1)",
      "x"
    ));
  }

  // The seed anchors downstream fold cache keys: rng draws added/removed *before* the seed don't
  // change what a seeded computation produces (composition 077's memoization contract).
  #[test]
  fn rng_seed_anchors_downstream_cache() {
    let ctx = EvalCtx::default();
    let plain = eval_x(&ctx, "set_rng_seed(7)\nx = randf(0, 1)");
    let shifted = eval_x(&ctx, "junk = randf(0, 1)\nset_rng_seed(7)\nx = randf(0, 1)");
    assert_eq!(plain, shifted);
  }

  // A seed the optimizer can't order-track (inside control flow / a closure) poisons rng folding
  // from that point, so downstream draws happen at runtime after the seed has taken effect —
  // producing the same value as the analyzable top-level form.
  #[test]
  fn rng_seed_legal_anywhere_scoped_correctly() {
    let ctx = EvalCtx::default();
    let baseline = eval_x(&ctx, "set_rng_seed(7)\nx = randf(0, 1)");
    let via_cond = eval_x(&ctx, "if 1 < 2 { set_rng_seed(7) }\nx = randf(0, 1)");
    let via_closure = eval_x(&ctx, "f = || set_rng_seed(7)\nf()\nx = randf(0, 1)");
    assert_eq!(baseline, via_cond);
    assert_eq!(baseline, via_closure);
  }

  // Settings readers inside closure bodies can't fold at definition position when the program
  // mutates thresholds — the closure may run after the setter.
  // Directives apply to the whole program regardless of where they sit in it.
  #[test]
  fn threshold_directive_is_position_independent() {
    let ctx = EvalCtx::default();
    let leading = plate_vert_count(
      &ctx,
      &format!("set_sharp_angle_threshold(179)\n{EMBED_PLATE}"),
    );
    let trailing = plate_vert_count(
      &ctx,
      &format!("{EMBED_PLATE}\nset_sharp_angle_threshold(179)"),
    );
    assert_eq!(leading, trailing);
    assert!(leading < plate_vert_count(&ctx, EMBED_PLATE));
  }

  /// Mirrors `geoscript_repl_eval`: per-run reset, optimize, then eval against the ambient scope.
  fn repl_run(ctx: &EvalCtx, src: &str) -> Value {
    ctx.clear_run_outputs();
    repl_reset(ctx);
    *ctx.current_module.borrow_mut() = Some("_root".to_owned());
    let mut ast = parse_program_src(ctx, src).unwrap();
    optimize_ast(ctx, &mut ast).unwrap();
    let base = ctx
      .ambient_scope_for_current()
      .unwrap_or_else(|| Rc::new(crate::Scope::default_globals(&ctx.interned_symbols)));
    let (out, _) = crate::eval_resolved_program(ctx, &ast, &base).unwrap();
    *ctx.current_module.borrow_mut() = None;
    out
  }

  // Ambient values are rebuilt each run and the old allocation freed; a recycled address must
  // not hit an entry keyed on the previous run's value.
  #[test]
  fn recycled_ambient_allocation_misses_cache() {
    let ctx = EvalCtx::default();
    for (ambient, x0) in [
      ("n = { print(1); 1 }\nm = box(n)", -0.5),
      ("n = { print(1); 2 }\nm = box(n)", -1.),
      ("n = { print(1); 1 }\nm = icosphere(n, 1)", -0.5257311),
    ] {
      ctx.clear_ambient_scope();
      repl_reset(&ctx);
      let scope = ctx.evaluate_module_to_scope(ambient).unwrap();
      ctx.set_ambient_scope(scope);
      repl_run(&ctx, "render(m | flip_normals)");
      let meshes = ctx.rendered_meshes.inner.borrow();
      let pos = meshes[0]
        .mesh
        .mesh
        .vertices
        .values()
        .next()
        .unwrap()
        .position;
      assert_eq!(pos.x, x0, "{ambient}");
    }
  }

  // Cached folds of threshold readers must key on the thresholds.
  #[test]
  fn bake_ao_seam_split_honors_threshold_change() {
    let ctx = EvalCtx::default();
    let body = "m = bake_ao(cylinder(1, 1, 12), samples=4, refine=0.5, split_seams=true)\nlen(m)";
    let fresh = repl_run(&EvalCtx::default(), body);
    repl_run(&ctx, &format!("set_sharp_angle_threshold(5)\n{body}"));
    assert_eq!(format!("{:?}", repl_run(&ctx, body)), format!("{fresh:?}"));
  }

  // Imported module bodies run at eval time: their rng use and prints must be reproduced on
  // every run, cached or not.
  #[test]
  fn imports_order_rng_and_replay_prints() {
    let ctx = EvalCtx::default();
    ctx.module_sources.borrow_mut().insert(
      "m".to_owned(),
      "print(\"hi\")\nexport x = randf()".to_owned(),
    );
    let unseeded = format!("{:?}", repl_run(&ctx, "[randf(), randf()]"));
    for _ in 0..2 {
      let out = repl_run(&ctx, "import { x } from \"m\"\ny = randf()\n[x, y]");
      assert_eq!(format!("{out:?}"), unseeded);
      assert_eq!(*ctx.prints.borrow(), ["String(hi)"]);
    }
  }

  // Warnings a builtin prints while const folding reach the output, including on cache hits.
  #[test]
  fn fold_time_warnings_survive_cache_hits() {
    let ctx = EvalCtx::default();
    for _ in 0..2 {
      repl_run(&ctx, "m = bake_ao(box(1), samples=4, refine=0.001)");
      let prints = ctx.prints.borrow();
      assert!(
        prints.len() == 1 && prints[0].contains("noise floor"),
        "{prints:?}"
      );
    }
  }

  // `x * 0` must not discard an operand that registers controls/gizmos or renders.
  #[test]
  fn mul_zero_keeps_effectful_operand() {
    let ctx = EvalCtx::default();
    repl_run(
      &ctx,
      "a = input_float(\"k\", 1.0) * 0\nb = 0 * gizmo(\"g\").x\nc = { render(box(1)); 2.0 } * 0",
    );
    assert_eq!(ctx.rendered_controls.len(), 1);
    assert_eq!(ctx.rendered_gizmos.len(), 1);
    assert_eq!(ctx.rendered_meshes.len(), 1);
  }
}

/// The const-eval cache is preserved across runs, so every heap value embedded as a folded literal
/// must be pointer-stable: heap literals hash by `Rc` identity, so an *uncached* inner fold hands
/// each run a fresh pointer, which changes the enclosing expression's key and inserts a new entry
/// every run, forever.  Cache growth is the observable symptom of that invariant breaking.
#[test]
fn test_const_eval_cache_size_stable_across_runs() {
  for code in [
    "f = || { icosphere(1, 3) | translate(1, 0, 0) }\nout = f()",
    "f = || { 0..500 -> |i| i * i | collect }\nout = f()",
    "out = icosphere(1, 3) | translate(1, 0, 0)",
    "g = |x| x + 1\nf = || { g(1) }\nout = f()",
    "shift = translate(1, 0, 0)\nout = 0..4 -> |i| { icosphere(1, 3) | shift }",
    // mat4s are hashed by contents, not `Rc` address: a fresh pointer per run would change the
    // enclosing expression's key and insert a new entry every run.
    "f = || { compose_transforms([mat4() | trans(v3(1,0,0)), mat4() | rot(v3(0,0.5,0))]) }\nout = \
     f()",
    "dir_light(target=vec3(0)) | trans(-20, 50, 0) | render",
  ] {
    let ctx = EvalCtx::default();
    let mut sizes = Vec::new();
    for _ in 0..4 {
      let mut ast = crate::parse_program_src(&ctx, code).unwrap();
      optimize_ast(&ctx, &mut ast).unwrap();
      sizes.push(ctx.const_eval_cache.borrow().len());
    }
    assert!(
      sizes.windows(2).all(|w| w[0] == w[1]),
      "`{code}` grows the const-eval cache across runs: {sizes:?}"
    );
  }
}

/// Every edit inserts fresh keys holding whole textures, so the entry cap can't bound a
/// texture-mode session — the byte cap is what keeps the heap flat.
#[test]
fn test_const_eval_cache_byte_cap_bounds_texture_growth() {
  let edit_run = |cap: usize| {
    let ctx = EvalCtx::default();
    ctx.const_eval_cache.borrow_mut().max_bytes = cap;
    let mut retained = Vec::new();
    for edit in 0..24 {
      let code = format!(
        r#"
n = 64
a = texture(n, n, |uv| fbm(octaves=3, frequency=4., pos=uv + {edit}. * 0.01, tileable=true))
b = blur(1.5, a)
concat_channels(a, b, a) | render_texture(name="out")
"#
      );
      crate::parse_and_eval_program_with_ctx(code, &ctx, false).unwrap();
      ctx.rendered_textures.inner.borrow_mut().clear();
      retained.push(ctx.const_eval_cache.borrow().retained_bytes());
    }
    retained
  };

  let cap = 128 * 1024;
  let uncapped = edit_run(usize::MAX);
  assert!(
    *uncapped.last().unwrap() > 4 * cap,
    "workload no longer grows the cache, so the cap proves nothing: {uncapped:?}"
  );

  let capped = edit_run(cap);
  assert!(
    capped.iter().all(|&b| b <= cap),
    "byte cap exceeded: {capped:?}"
  );
}

/// A value bigger than the whole cache is not stored: making room for it would evict the
/// entries its own key is built from.
#[test]
fn test_const_eval_cache_skips_values_larger_than_cap() {
  let ctx = EvalCtx::default();
  ctx.const_eval_cache.borrow_mut().max_bytes = 4096;
  crate::parse_and_eval_program_with_ctx(
    "a = [1, 2, 3]\nm = icosphere(1, 4)".to_owned(),
    &ctx,
    false,
  )
  .unwrap();
  let cache = ctx.const_eval_cache.borrow();
  assert!(cache.len() > 0 && cache.retained_bytes() <= 4096);
}

/// Eviction weighs recompute time per freed byte, not age, and never takes an entry another
/// entry's key is built from.
#[test]
fn test_const_eval_cache_evicts_cheapest_per_byte_and_spares_inputs() {
  let ctx = crate::parse_and_eval_program(
    "big_a = 0..1000 | collect\nbig_b = 1..1001 | collect\nbig_c = 2..1002 | collect\nsmall = \
     0..20 | collect",
  )
  .unwrap();
  let val = |name| ctx.get_global(name).unwrap();
  let mut cache = crate::ConstEvalCache::default();
  let insert = |cache: &mut crate::ConstEvalCache, key, name, pins: Vec<Value>, cost| {
    cache.insert(
      key,
      val(name),
      None,
      pins,
      (Vec::new(), Vec::new()),
      0,
      cost,
    )
  };
  insert(&mut cache, 1, "big_a", vec![], 500.);
  insert(&mut cache, 2, "big_b", vec![], 1.);
  cache.max_bytes = cache.retained_bytes() + 1000;
  // Room for `small` must come from the cheap entry even though the expensive one is older.
  insert(&mut cache, 3, "small", vec![], 1.);
  assert_eq!(cache.len(), 2);
  assert!(cache.get(1).is_some() && cache.get(2).is_none());

  // `big_a` is an input to entry 4's key, so it survives even though it frees the most.
  insert(&mut cache, 4, "small", vec![val("big_a")], 0.);
  insert(&mut cache, 5, "big_c", vec![], 1000.);
  assert!(cache.get(1).is_some() && cache.get(5).is_some());
}

/// A swizzle, crop or channel concat is a plane-list permutation over its source's buffers,
/// so charging each cached handle its full pixel count would multiply-count one allocation.
#[test]
fn test_const_eval_cache_charges_shared_planes_once() {
  let ctx = EvalCtx::default();
  let code = r#"
n = 64
src = texture(n, n, |uv| v3(uv.x, uv.y, 0.5))
src.bgr | render_texture(name="a")
crop(0, 0, 32, 32, src) | render_texture(name="b")
flip_x(src).rg | render_texture(name="c")
concat_channels(src.g, src.r, src.b) | render_texture(name="d")
"#;
  crate::parse_and_eval_program_with_ctx(code.to_owned(), &ctx, false).unwrap();

  let plane = 64 * 64 * size_of::<f32>();
  let retained = ctx.const_eval_cache.borrow().retained_bytes();
  assert!(
    retained < 4 * plane,
    "{retained} bytes retained for 3 shared planes ({plane} each)"
  );
}

#[test]
fn test_preselects_inside_typed_callbacks() {
  let preselected = |src: &str| {
    let ctx = EvalCtx::default();
    let mut ast = crate::parse_program_src(&ctx, src).unwrap();
    optimize_ast(&ctx, &mut ast).unwrap();
    fn visit_callable(callable: &Callable, found: &mut Vec<bool>) {
      match callable {
        Callable::Closure(closure) => closure.body.0.iter().for_each(|stmt| visit(stmt, found)),
        Callable::PartiallyAppliedFn(paf) => {
          for arg in paf.args.iter().chain(paf.kwargs.values()) {
            if let Value::Callable(callable) = arg {
              visit_callable(callable, found);
            }
          }
        }
        _ => {}
      }
    }
    fn visit(stmt: &Statement, found: &mut Vec<bool>) {
      stmt.traverse_exprs(&mut |expr| match expr {
        Expr::BinOp {
          op: BinOp::Add | BinOp::Mul,
          pre_resolved_def_ix,
          ..
        } => found.push(pre_resolved_def_ix.is_some()),
        Expr::Literal {
          value: Value::Callable(callable),
          ..
        } => visit_callable(callable, found),
        _ => {}
      });
    }
    let mut found = Vec::new();
    for stmt in &ast.statements {
      if let TopLevelStatement::Statement(stmt) = stmt {
        visit(stmt, &mut found);
      }
    }
    found.sort();
    found
  };
  for (src, expected) in [
    ("f = |n: int| 0..n -> |i| i * 2 + 1", vec![true, true]),
    ("f = |n: int| 0..n | map(|i| i * 2)", vec![true]),
    ("f = |n: int| map(|i, ix| i * ix, 0..n)", vec![true]),
    (
      "f = |n: int| filter(fn=|i| i * 2 > 3, sequence=0..n)",
      vec![true],
    ),
    (
      "f = |n: int| fold(0, |acc, x| acc + x * 0.5, 0..n)",
      vec![true, true],
    ),
    // `acc` is int or float, and no single overload of `+` takes that with an int
    (
      "f = |n: int| fold(0, |acc, x| (acc + x) * 0.5, 0..n)",
      vec![false, true],
    ),
    // a callback that is one member of a union parameter, in a piped call
    (
      "f = |m: mesh, g: path| m | emboss(g, |p, n, d| p * d + n)",
      vec![true, true],
    ),
    ("f = |xs: seq<vec3>| xs -> |x| x * 2", vec![true]),
    ("f = |xs| xs -> |x| x * 2", vec![false]),
    ("f = |n: int, g| g(|i| i * 2, 0..n)", vec![false]),
  ] {
    assert_eq!(preselected(src), expected, "{src}");
  }
}

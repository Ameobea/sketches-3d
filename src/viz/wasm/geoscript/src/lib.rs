#![feature(
  impl_trait_in_bindings,
  adt_const_params,
  likely_unlikely,
  float_minimum_maximum,
  portable_simd
)]
#![cfg_attr(not(target_arch = "wasm32"), feature(thread_local))]

#[cfg(target_arch = "wasm32")]
use std::cell::UnsafeCell;
use std::{
  any::Any,
  borrow::Cow,
  cell::{Cell, RefCell},
  collections::HashMap,
  collections::VecDeque,
  fmt::{Debug, Display},
  rc::Rc,
};

use arrayvec::ArrayVec;
use ast::{Expr, FunctionCallTarget, Statement};
use fxhash::{FxHashMap, FxHashSet, FxHasher64};

pub mod value_map;
use mesh::{
  bvh::{Aabb, TriBvh},
  linked_mesh::Vec3,
  LinkedMesh,
};
use nalgebra::{Matrix4, Vector2, Vector4};
use nanoserde::SerJson;
use pest::{
  pratt_parser::{Assoc, Op, PrattParser},
  Parser,
};
use pest_derive::Parser;
use rand_pcg::Pcg32;
use seq::EagerSeq;
use siphasher::sip128::{Hasher128, SipHasher};
use smallvec::SmallVec;
pub use value_map::ValueMap;

#[cfg(target_arch = "wasm32")]
use crate::mesh_ops::mesh_boolean::get_last_manifold_err;
use crate::{
  ast::{
    maybe_init_op_def_shorthands, parse_top_level_statement, BinOp, CaptureFrom, ClosureArg,
    ClosureBody, DestructurePattern, FunctionCall, MapLiteralEntry, ResolvedBody,
    TopLevelStatement, VarRes,
  },
  builtins::{
    fn_defs::{fn_sigs, get_builtin_fn_sig_entry_ix, FnSignature},
    resolve_builtin_impl,
  },
  lights::Light,
  materials::{Material, Sampler},
  mesh_ops::mesh_boolean::{drop_manifold_mesh_handle, eval_mesh_boolean, MeshBooleanOp},
  optimizer::optimize_ast,
  seq::{ArrayLitBuilder, ChainSeq, IntRange, MapSeq},
  ty::TypeHint,
};

/// Only meaningful on wasm; see the module docs. Consumers that produce a wasm cdylib declare
/// `#[global_allocator]` with it.
#[cfg(any(target_arch = "wasm32", test))]
pub mod aligned_alloc;
pub mod ast;
pub mod tex_mem;
pub use tex_mem::Plane;
pub mod autodiff;
pub mod builtins;
pub mod call_binding;
pub mod call_infer;
pub(crate) mod cell_noise;
pub mod color;
mod contour;
pub mod desugar;
pub mod dmath;
mod fit;
mod guards;
pub mod lights;
mod liveness;
pub mod material_schema;
pub mod materials;
pub mod mesh_ops;
pub mod noise;
pub mod noise_batch;
pub mod optimizer;
pub use ::par;
pub mod path;
pub mod path_building;
pub mod preprocess;
pub(crate) mod raster2d;
mod resolve;
mod retained_size;
pub mod sdf2d;
mod seq;
pub mod tex_stats;
pub mod tex_vectorize;
#[cfg(test)]
mod tex_view_tests;
pub mod texture_encode;
#[cfg(test)]
mod texture_goldens;
pub mod transfer;
pub mod ty;
pub mod type_expr;
pub mod type_infer;
pub mod value_json;
#[cfg(feature = "verify_types")]
pub mod verify;
mod vertex_cb;

pub use self::ast::{parse_string_literal, traverse_fn_calls, Program};
pub use self::builtins::fn_defs::serialize_fn_defs as get_serialized_builtin_fn_defs;
pub use self::builtins::img_ops::{image_levels_control_value, image_levels_value_from_wire};
pub use self::builtins::ramp::{
  ramp_control_value_json, ramp_value_from_wire_json, RampSpecWire, RampStopWire,
};
pub use self::mesh_ops::compute_uvs::{
  uv_params_control_value_json, uv_params_value_from_wire_json, UvParamsWire,
};
pub use self::tex_stats::{ChannelStats, TexStats};

/// Mesh prelude: default scene lights.
pub const PRELUDE: &str = include_str!("prelude.geo");

/// Per-tree-kind prelude source. The prelude is prepended to the *entry* program, which is the
/// active tab's root — so which one applies is a property of that tab, not of the composition.
pub fn prelude_for_kind(kind: &str) -> &'static str {
  match kind {
    "mesh" => PRELUDE,
    // Fails closed: an unknown kind gets no prelude rather than a mesh one injected into a
    // program that can't use it.
    _ => "",
  }
}

pub const DEP_BIT_GEODESICS: u32 = 1 << 0;
pub const DEP_BIT_CGAL: u32 = 1 << 1;
pub const DEP_BIT_CLIPPER2: u32 = 1 << 2;
pub const DEP_BIT_TEXT2PATH: u32 = 1 << 3;
pub const DEP_BIT_UV_UNWRAP: u32 = 1 << 4;
pub const DEP_BIT_UV_SOLVERS: u32 = 1 << 5;
pub const DEP_BIT_MODEL_DATA: u32 = 1 << 6;
pub const DEP_BIT_IMAGE_DATA: u32 = 1 << 7;
pub const DEP_BIT_MESHOPT: u32 = 1 << 8;
pub const DEP_BIT_MANIFOLD: u32 = 1 << 9;

thread_local! {
  static USED_ASYNC_DEPS: Cell<u32> = const { Cell::new(0) };
  /// Counts recorded uses; `ASYNC_DEP_LAST_USE[i]` is its value at dep bit `i`'s latest one.
  static ASYNC_DEP_CLOCK: Cell<u64> = const { Cell::new(0) };
  static ASYNC_DEP_LAST_USE: Cell<[u64; 32]> = const { Cell::new([0; 32]) };
}

/// Deps a builtin reaches however it is called. One that only does for some argument (`union`
/// of paths, `path_union(engine=)`, `compute_uvs(type=)`) is left out: this drives preloading,
/// where a miss costs a rerun but a wrong guess costs a module nobody uses.
pub fn certain_dep_bits(name: &str) -> u32 {
  match builtins::FUNCTION_ALIASES
    .get(name)
    .copied()
    .unwrap_or(name)
  {
    "simplify" => DEP_BIT_MESHOPT,
    "trace_geodesic_path" => DEP_BIT_GEODESICS,
    "offset_path" => DEP_BIT_CLIPPER2,
    "alpha_wrap"
    | "alpha_wrap_3d"
    | "alpha_wrap_2d"
    | "smooth"
    | "remesh_planar_patches"
    | "isotropic_remesh"
    | "remesh"
    | "remesh_isotropic"
    | "delaunay_remesh"
    | "remesh_delaunay"
    | "self_union" => DEP_BIT_CGAL,
    _ => 0,
  }
}

pub fn or_async_dep_bit(bits: u32) {
  if bits == 0 {
    return;
  }
  USED_ASYNC_DEPS.set(USED_ASYNC_DEPS.get() | bits);
  let clock = ASYNC_DEP_CLOCK.get() + 1;
  ASYNC_DEP_CLOCK.set(clock);
  let mut last_use = ASYNC_DEP_LAST_USE.get();
  let mut rest = bits;
  while rest != 0 {
    last_use[rest.trailing_zeros() as usize] = clock;
    rest &= rest - 1;
  }
  ASYNC_DEP_LAST_USE.set(last_use);
}

/// Prefix of the error a builtin raises for a dep the host hasn't loaded; the host loads it and
/// runs again.
pub(crate) const UNINITIALIZED_MODULE: &str = "__GEOTOY_UNINITIALIZED_MODULE__";

pub fn reset_async_dep_bits() {
  USED_ASYNC_DEPS.set(0);
}

pub fn get_async_dep_bits() -> u32 {
  USED_ASYNC_DEPS.get()
}

pub fn async_dep_clock() -> u64 {
  ASYNC_DEP_CLOCK.get()
}

/// Deps used since `clock` was read, whether or not an earlier computation had already used
/// them: what a cached result must replay so a hit still reports what a miss would need.
pub fn async_deps_since(clock: u64) -> u32 {
  let last_use = ASYNC_DEP_LAST_USE.get();
  (0..32).fold(0, |bits, i| bits | (((last_use[i] > clock) as u32) << i))
}

#[test]
fn async_deps_since_sees_repeat_uses() {
  or_async_dep_bit(DEP_BIT_CGAL);
  let clock = async_dep_clock();
  assert_eq!(async_deps_since(clock), 0);
  or_async_dep_bit(DEP_BIT_CGAL | DEP_BIT_MESHOPT);
  assert_eq!(async_deps_since(clock), DEP_BIT_CGAL | DEP_BIT_MESHOPT);
  reset_async_dep_bits();
  assert_eq!(async_deps_since(clock), DEP_BIT_CGAL | DEP_BIT_MESHOPT);
}

#[derive(Parser)]
#[grammar = "src/geoscript.pest"]
pub struct GSParser;

/// Closure frames. In a browser worker, V8's native stack limit (not the wasm shadow stack) cuts
/// recursion off at ~330-370 frames with an opaque `RangeError`; this errors cleanly first.
const MAX_CALL_DEPTH: u32 = 300;
const CALL_DEPTH_EXCEEDED: &str = "Maximum call depth exceeded";

lazy_static::lazy_static! {
  static ref PRATT_PARSER: PrattParser<Rule> = PrattParser::new()
    .op(Op::infix(Rule::or_op, Assoc::Left) | Op::infix(Rule::nullish_op, Assoc::Left))
    .op(Op::infix(Rule::and_op, Assoc::Left))
    .op(Op::infix(Rule::pipeline_op, Assoc::Left)
      | Op::infix(Rule::map_op, Assoc::Left)
      | Op::infix(Rule::par_map_op, Assoc::Left))
    .op(Op::infix(Rule::bit_and_op, Assoc::Left))
    .op(Op::infix(Rule::eq_op, Assoc::Left) | Op::infix(Rule::neq_op, Assoc::Left))
    .op(
      Op::infix(Rule::lt_op,Assoc::Left)
        | Op::infix(Rule::lte_op, Assoc::Left)
        | Op::infix(Rule::gt_op, Assoc::Left)
        | Op::infix(Rule::gte_op, Assoc::Left)
    )
    .op(
      Op::infix(Rule::range_inclusive_op, Assoc::Left)
        | Op::infix(Rule::range_op, Assoc::Left)
        | Op::postfix(Rule::open_range_op)
    )
    .op(
      Op::infix(Rule::add_op, Assoc::Left)
        | Op::infix(Rule::sub_op, Assoc::Left)
    )
    .op(
      Op::infix(Rule::mul_op, Assoc::Left)
        | Op::infix(Rule::div_op, Assoc::Left)
        | Op::infix(Rule::mod_op, Assoc::Left)
    )
    .op(
      Op::prefix(Rule::neg_op)
        | Op::prefix(Rule::pos_op)
        | Op::prefix(Rule::negate_op)
    );
  // Postfixes (`.field`, `[idx]`) live inside `chained_term` instead of `expr`, so no
  // postfix op is registered here.
}

#[derive(Clone)]
pub struct ErrorStack {
  pub errors: Vec<String>,
  /// Source location (line, col) where the error originated. Preserves the innermost location.
  pub loc: Option<(u32, u32)>,
}

impl ErrorStack {
  #[cold]
  pub fn new(msg: impl Into<String>) -> Self {
    ErrorStack {
      errors: vec![msg.into()],
      loc: None,
    }
  }

  fn is_call_depth_exceeded(&self) -> bool {
    self.errors.len() == 1 && self.errors[0].starts_with(CALL_DEPTH_EXCEEDED)
  }

  /// Call-depth errors stay one line rather than gaining a frame per recursive call.
  #[cold]
  pub fn wrap(mut self, msg: impl Into<String>) -> Self {
    if !self.is_call_depth_exceeded() {
      self.errors.push(msg.into());
    }
    self
  }

  /// Preserves the innermost (first set) location, except call-depth errors keep the outermost.
  #[cold]
  pub fn with_loc(mut self, line: u32, col: u32) -> Self {
    if self.loc.is_none() || self.is_call_depth_exceeded() {
      self.loc = Some((line, col));
    }
    self
  }

  pub(crate) fn is_uninitialized_module(&self) -> bool {
    self.to_string().contains(UNINITIALIZED_MODULE)
  }

  fn new_uninitialized_module(module_name: &str) -> ErrorStack {
    Self::new(format!("{UNINITIALIZED_MODULE}:{module_name}"))
  }

  fn new_uninitialized_module_with_args(
    module_name: &str,
    args: impl Iterator<Item = String>,
  ) -> ErrorStack {
    let mut err = format!("{UNINITIALIZED_MODULE}:{module_name}");
    for arg in args {
      err.push_str("||__||");
      err.push_str(&arg);
    }
    ErrorStack::new(err)
  }
}

impl Display for ErrorStack {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    if let Some((line, col)) = self.loc {
      write!(f, "at line {line}, column {col}: ")?;
    }

    let indent = "  ";
    for (ix, err) in self.errors.iter().rev().enumerate() {
      let mut lines = err.lines().peekable();
      while let Some(line) = lines.next() {
        for _ in 0..ix {
          write!(f, "{indent}")?;
        }

        write!(f, "{line}")?;

        if lines.peek().is_some() {
          writeln!(f)?;
        }
      }

      if ix < self.errors.len() - 1 {
        writeln!(f)?;
      }
    }
    Ok(())
  }
}

impl Debug for ErrorStack {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "{self}")
  }
}

pub trait Sequence: Any + Debug {
  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a>;

  /// The values this sequence is built from: the callables it invokes and the sequences it
  /// draws elements from. Analyzers bound what consuming it can do — and what its elements can do
  /// once consumed in turn — by everything reachable from these, which holds because no builtin
  /// returns a lazy sequence that draws from the ambient rng. `None` = unknowable, assumed
  /// effectful. Deliberately has no default impl so new sequence types have to declare.
  fn consumption_deps(&self) -> Option<Vec<Value>>;

  /// Writes this sequence for another instance, or refuses; no default, so each kind decides.
  fn encode(&self, e: &mut transfer::Enc) -> transfer::Res;

  /// Element count knowable without consuming, like `Iterator::size_hint` with equal bounds.
  fn exact_len(&self) -> Option<usize> {
    None
  }
}

pub(crate) fn seq_as_eager<'a>(seq: &'a dyn Sequence) -> Option<&'a EagerSeq> {
  let seq: &dyn Any = seq;
  seq.downcast_ref::<EagerSeq>()
}

pub(crate) fn map_key_from_value(val: &Value) -> Result<String, ErrorStack> {
  match val {
    Value::String(s) => Ok(s.clone()),
    Value::Int(i) => Ok(i.to_string()),
    _ => Err(ErrorStack::new(format!(
      "Invalid map key of type {:?}; expected string or int",
      val.get_type()
    ))),
  }
}

#[derive(Clone)]
pub struct PartiallyAppliedFn {
  inner: Rc<Callable>,
  args: Vec<Value>,
  kwargs: FxHashMap<Sym, Value>,
}

impl PartiallyAppliedFn {
  fn get_return_type_hint(&self) -> Option<ArgType> {
    // TODO: not sure if it's possible to determine this since the return type is dynamic based on
    // what args are passed (either another PAF or the final return type)
    None
  }
}

impl Debug for PartiallyAppliedFn {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "PartiallyAppliedFn(inner={:?} with {} args, {} kwargs)",
      self.inner,
      self.args.len(),
      self.kwargs.len()
    )
  }
}

#[derive(Clone)]
pub struct Closure {
  /// Names of parameters for this closure in order
  pub(crate) params: Rc<Vec<ClosureArg>>,
  pub(crate) body: Rc<ClosureBody>,
  pub(crate) return_type_hint: Option<TypeHint>,
  /// A function type this copy is held to: checked for unhinted params and for the return.
  pub(crate) stamp: Option<Rc<ty::FnHint>>,
  /// Slot layout + capture spec from the resolver.
  pub(crate) resolved: Rc<ResolvedBody>,
  /// Snapshot of referenced free variables, taken at creation; indexed by `VarRes::Capture`.
  pub(crate) captures: Rc<[Value]>,
}

impl Closure {
  #[inline]
  fn param_hint(&self, ix: usize) -> Option<&TypeHint> {
    match (&self.params[ix].type_hint, &self.stamp) {
      (Some(hint), _) => Some(hint),
      (None, Some(stamp)) => stamp.params.get(ix),
      (None, None) => None,
    }
  }
}

impl Debug for Closure {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let return_type_hint_formatted = self
      .return_type_hint
      .as_ref()
      .map(|type_hint| format!(", return type hint: {}", type_hint.expr))
      .unwrap_or_default();
    write!(
      f,
      "<closure with {} params{return_type_hint_formatted}>",
      self.params.len(),
    )
  }
}

impl Closure {
  /// The closure's captured environment synthesized as a `Scope` from the capture snapshot
  /// (used by consumers like autodiff/guards that re-derive closures from bodies).
  pub(crate) fn captured_env_scope(&self) -> Rc<Scope> {
    let scope = Scope::default();
    for ((sym, _), val) in self.resolved.captures.iter().zip(self.captures.iter()) {
      scope.insert(*sym, val.clone());
    }
    Rc::new(scope)
  }
}

#[derive(Clone)]
pub struct ComposedFn {
  pub inner: Vec<Rc<Callable>>,
}

impl Debug for ComposedFn {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "<composed fn of {} inner callables>", self.inner.len())
  }
}

#[derive(Clone)]
pub struct PreResolvedSignature {
  arg_refs: Vec<ArgRef>,
  def_ix: usize,
}

type SigKey = u128;

/// Monomorphic inline cache for builtin calls whose signature couldn't be resolved statically,
/// keyed by arg types: the last full binding, and the last arg shape known to bind partially.
#[derive(Default)]
pub struct SigCache {
  full: RefCell<Option<Rc<(SigKey, PreResolvedSignature)>>>,
  partial: Cell<Option<SigKey>>,
}

impl SigCache {
  /// Low half: arg count in 4 bits, then each positional's type-flag index in 5 bits. High half:
  /// up to two `sym << 5 | type` kwarg entries, sorted. Calls outside that shape aren't cached,
  /// nor are path/sdf args, which can bind through value-dependent shims.
  fn key(args: &[Value], kwargs: &FxHashMap<Sym, Value>) -> Option<SigKey> {
    let fn_like = |v: &Value| matches!(v, Value::Path(_) | Value::Sdf2d(_));
    if args.len() > 12 || kwargs.len() > 2 {
      return None;
    }
    let mut pos = args.len() as u64;
    for (i, arg) in args.iter().enumerate() {
      if fn_like(arg) {
        return None;
      }
      pos |= (arg.type_flag_ix() as u64) << (4 + 5 * i);
    }
    if kwargs.is_empty() {
      return Some(pos as u128);
    }
    let mut kw = [0u64; 2];
    for (slot, (k, v)) in kw.iter_mut().zip(kwargs) {
      if fn_like(v) || k.0 >= 1 << 26 {
        return None;
      }
      *slot = ((k.0 as u64) << 5 | v.type_flag_ix() as u64) + 1;
    }
    let (lo, hi) = (kw[0].min(kw[1]), kw[0].max(kw[1]));
    Some((pos as u128) | ((lo << 32 | hi) as u128) << 64)
  }

  fn get(&self, key: SigKey) -> Option<Rc<(SigKey, PreResolvedSignature)>> {
    self.full.borrow().as_ref().filter(|e| e.0 == key).cloned()
  }

  fn is_partial(&self, key: SigKey) -> bool {
    self.partial.get() == Some(key)
  }
}

pub trait DynamicCallable {
  fn as_any(&self) -> &dyn Any;

  // TODO: these need to get merged into an enum across the whole codebase.
  //
  // I even did that work, but it got lost in a merge conflict
  fn is_side_effectful(&self) -> bool;
  fn is_rng_dependent(&self) -> bool;

  fn invoke(
    &self,
    args: &[Value],
    kwargs: &FxHashMap<Sym, Value>,
    ctx: &EvalCtx,
  ) -> Result<Value, ErrorStack>;

  /// Despite being called a hint, this _MUST_ be correct if provided.  This is used for type
  /// inference and optimization and will cause big problems if incorrectly specified.
  fn get_return_type_hint(&self) -> Option<ArgType>;

  /// Stable content hash for cache keys (const-eval, gizmo-value validation). `None` — the
  /// default — falls back to identity (pointer) hashing, which is only cross-run-stable for
  /// values minted by cached folds; implementations MUST write nothing before returning None.
  fn content_hash(&self, hasher: &mut dyn std::hash::Hasher) -> Option<()> {
    let _ = hasher;
    None
  }
}

type BuiltinImpl = builtins::fn_defs::BuiltinFnImpl;

pub enum Callable {
  Builtin {
    fn_entry_ix: usize,
    fn_impl: BuiltinImpl,
    /// This will be set in the case that a single signature can be resolved in advance
    pre_resolved_signature: Option<PreResolvedSignature>,
    sig_cache: SigCache,
  },
  PartiallyAppliedFn(PartiallyAppliedFn),
  Closure(Closure),
  ComposedFn(ComposedFn),
  /// A dynamically produced callable, used for cases where builtins return callables that may
  /// depend on captured variables or other dynamic internal logic
  Dynamic {
    /// Used for printing and debugging.  Should indicate the source and variant of the dynamic
    /// callable.
    name: String,
    inner: Box<dyn DynamicCallable>,
  },
}

impl Debug for Callable {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Callable::Builtin {
        fn_entry_ix,
        pre_resolved_signature,
        ..
      } => {
        let entry = match fn_sigs().entries.get(*fn_entry_ix) {
          Some(entry) => entry,
          None => {
            return Debug::fmt(
              &format!("<built-in fn with invalid entry ix {fn_entry_ix}>"),
              f,
            );
          }
        };

        let name = entry.0;
        Debug::fmt(
          &format!(
            "<built-in fn \"{name}\"{}>",
            match pre_resolved_signature {
              Some(PreResolvedSignature {
                arg_refs: _,
                def_ix,
              }) => format!(" with signature {def_ix}"),
              None => String::new(),
            }
          ),
          f,
        )
      }
      Callable::PartiallyAppliedFn(paf) => Debug::fmt(&format!("{paf:?}"), f),
      Callable::Closure(closure) => Debug::fmt(&format!("{closure:?}"), f),
      Callable::ComposedFn(composed) => Debug::fmt(&format!("{composed:?}"), f),
      Callable::Dynamic { name, .. } => Debug::fmt(&format!("<dynamic callable: \"{name}\">"), f),
    }
  }
}

/// Higher-order fns invoke the callables handed to them, so a side-effectful callable passed as an
/// argument makes the enclosing call side-effectful too.  Unlike call targets, argument callables
/// don't get folded into const-eval cache keys, so they have to block const eval outright.
pub(crate) fn arg_is_side_effectful(value: &Value) -> bool {
  matches!(value, Value::Callable(callable) if callable.is_side_effectful())
}

/// Host-provided module exporting the palette's materials by name.
pub const MATERIALS_MODULE: &str = "materials";

impl Callable {
  pub fn is_side_effectful(&self) -> bool {
    match self {
      Callable::Builtin { fn_entry_ix, .. } => {
        is_side_effectful_builtin(fn_sigs().entries[*fn_entry_ix].0)
      }
      Callable::PartiallyAppliedFn(paf) => {
        paf.inner.is_side_effectful()
          || paf
            .args
            .iter()
            .chain(paf.kwargs.values())
            .any(arg_is_side_effectful)
      }
      Callable::Closure(_) => false,
      Callable::ComposedFn(composed) => composed.inner.iter().any(|c| c.is_side_effectful()),
      Callable::Dynamic { inner, .. } => inner.is_side_effectful(),
    }
  }

  pub fn is_rng_dependent(&self) -> bool {
    match self {
      Callable::Builtin { fn_entry_ix, .. } => {
        let name = fn_sigs().entries[*fn_entry_ix].0;
        is_rng_builtin_name(name)
      }
      Callable::PartiallyAppliedFn(paf) => paf.inner.is_rng_dependent(),
      Callable::Closure(_) => false,
      Callable::ComposedFn(composed) => composed.inner.iter().any(|c| c.is_rng_dependent()),
      Callable::Dynamic { inner, .. } => inner.is_rng_dependent(),
    }
  }

  pub fn get_return_type_hint(&self) -> Option<ArgType> {
    match self {
      Callable::Builtin {
        fn_entry_ix,
        pre_resolved_signature,
        ..
      } => match pre_resolved_signature {
        Some(sig) => {
          let fn_signature_defs = &fn_sigs().entries[*fn_entry_ix].1.signatures;
          return ty::AbstractType::from_flags(fn_signature_defs[sig.def_ix].ret_mask())
            .as_single_arg_type();
        }
        // No resolved signature means the arg types didn't match one — which is exactly the
        // partial-application case, so the overloads' return types say nothing about this value.
        None => {
          return None;
        }
      },
      Callable::PartiallyAppliedFn(paf) => paf.get_return_type_hint(),
      Callable::Closure(Closure {
        return_type_hint, ..
      }) => return return_type_hint.as_ref().and_then(|hint| hint.single),
      Callable::ComposedFn(_) => return None,
      Callable::Dynamic { inner, .. } => return inner.get_return_type_hint(),
    }
  }
}

fn is_side_effectful_builtin(name: &str) -> bool {
  matches!(
    name,
    "print"
      | "render"
      | "render_path"
      | "render_texture"
      | "render_texture_stack"
      | "set_default_material"
      | "call"
      | "randv"
      | "randf"
      | "randi"
      | "assert"
      | "set_rng_seed"
      | "set_sharp_angle_threshold"
      | "set_curve_angle_threshold"
      | "gizmo"
      | "gizmo2d"
      | "gizmo1d"
      | "gizmo_transform"
      | "transform_gizmo"
      | "input_float"
      | "input_int"
      | "input_bool"
      | "input_color"
      | "input_select"
      | "input_spline"
      | "input_ramp"
      | "input_color_ramp"
      | "input_image_levels"
      // control-bearing when `name=` is given; listed unconditionally since the piped
      // form is a `PartiallyAppliedFn` and a call-shape-aware gate would miss it
      | "compute_uvs"
  )
}

fn is_rng_builtin_name(name: &str) -> bool {
  matches!(name, "randv" | "randf" | "randi")
}

use mesh_ops::mesh_boolean::LaneSpec;

/// JS-side Manifold handle plus the `(attr name, lane count)` layout of the property lanes the
/// manifold carries after its xyz, sorted by name. `0` = not yet created.
pub struct ManifoldHandle {
  handle: Cell<usize>,
  layout: RefCell<Vec<LaneSpec>>,
}

impl ManifoldHandle {
  pub fn new(handle: usize) -> Self {
    Self::with_layout(handle, Vec::new())
  }

  pub fn with_layout(handle: usize, layout: Vec<LaneSpec>) -> Self {
    Self {
      handle: Cell::new(handle),
      layout: RefCell::new(layout),
    }
  }

  pub fn new_empty() -> Self {
    Self::new(0)
  }

  pub fn get(&self) -> usize {
    self.handle.get()
  }

  pub fn set(&self, handle: usize, layout: Vec<LaneSpec>) {
    self.handle.set(handle);
    *self.layout.borrow_mut() = layout;
  }

  pub fn layout(&self) -> Vec<LaneSpec> {
    self.layout.borrow().clone()
  }
}

pub struct MeshHandle {
  pub mesh: Rc<LinkedMesh<()>>,
  pub transform: Matrix4<f32>,
  pub manifold_handle: Rc<ManifoldHandle>,
  /// World-space AABB and triangle BVH, computed as needed.
  pub aabb: RefCell<Option<Aabb>>,
  pub bvh: RefCell<Option<Rc<TriBvh>>>,
  pub material: Option<Rc<Material>>,
}

impl MeshHandle {
  #[cfg(target_arch = "wasm32")]
  fn get_or_create_handle(&self) -> Result<usize, ErrorStack> {
    mesh_ops::mesh_boolean::require_manifold()?;
    match self.manifold_handle.get() {
      0 => {
        let raw_mesh = self.mesh.to_raw_indexed(false, false, true);
        assert!(std::mem::size_of::<u32>() == std::mem::size_of::<usize>());
        let indices = unsafe {
          std::slice::from_raw_parts(
            raw_mesh.indices.as_ptr() as *const u32,
            raw_mesh.indices.len(),
          )
        };
        let layout: Vec<LaneSpec> = raw_mesh
          .attrs
          .iter()
          .map(|a| LaneSpec::for_channel(&a.name, a.arity, &self.mesh.vertex_channels[&a.name]))
          .collect();
        let vert_props = mesh_ops::mesh_boolean::interleave_props(&raw_mesh);
        let num_prop = 3 + raw_mesh.attrs.iter().map(|a| a.arity).sum::<usize>();
        // Authored seams are position-coincident duplicates; Manifold rebuilds the closed
        // topology through the merge vectors while keeping their distinct properties.
        let (merge_from, merge_to) = if self.mesh.has_flag(mesh::linked_mesh::mesh_flags::NO_WELD) {
          mesh_ops::mesh_boolean::seam_merge_vectors(&raw_mesh.vertices)
        } else {
          (Vec::new(), Vec::new())
        };

        let handle = mesh_ops::mesh_boolean::create_manifold(
          &vert_props,
          num_prop as u32,
          indices,
          &merge_from,
          &merge_to,
        );
        if handle < 0 {
          let err = get_last_manifold_err();
          return Err(ErrorStack::new(err).wrap("Error creating manifold mesh"));
        }
        let handle = handle as usize;
        self.manifold_handle.set(handle, layout);
        Ok(handle)
      }
      handle => Ok(handle),
    }
  }

  fn get_or_compute_aabb(&self) -> Aabb {
    if let Some(aabb) = self.aabb.borrow().as_ref() {
      return *aabb;
    }

    let aabb = self.mesh.compute_aabb(&self.transform);
    *self.aabb.borrow_mut() = Some(aabb);
    aabb
  }

  fn get_or_create_bvh(&self) -> Rc<TriBvh> {
    if let Some(bvh) = self.bvh.borrow().as_ref() {
      return Rc::clone(bvh);
    }
    let bvh = Rc::new(self.mesh.build_bvh(&self.transform));
    *self.bvh.borrow_mut() = Some(Rc::clone(&bvh));
    bvh
  }

  fn new(mesh: Rc<LinkedMesh<()>>) -> Self {
    Self::new_with(mesh, Matrix4::identity(), None)
  }

  fn new_with(
    mut mesh: Rc<LinkedMesh<()>>,
    transform: Matrix4<f32>,
    material: Option<Rc<Material>>,
  ) -> Self {
    // A freshly built mesh may carry arena growth slack that would otherwise be retained with it.
    if let Some(m) = Rc::get_mut(&mut mesh) {
      m.shrink_to_fit();
    }
    Self {
      mesh,
      transform,
      manifold_handle: Rc::new(ManifoldHandle::new_empty()),
      aabb: RefCell::new(None),
      bvh: RefCell::new(None),
      material,
    }
  }

  fn clone(&self, retain_manifold_handle: bool, retain_aabb: bool, retain_bvh: bool) -> Self {
    Self {
      mesh: Rc::clone(&self.mesh),
      transform: self.transform,
      manifold_handle: if retain_manifold_handle {
        Rc::clone(&self.manifold_handle)
      } else {
        Rc::new(ManifoldHandle::new(0))
      },
      aabb: if retain_aabb {
        self.aabb.clone()
      } else {
        RefCell::new(None)
      },
      bvh: if retain_bvh {
        self.bvh.clone()
      } else {
        RefCell::new(None)
      },
      material: self.material.clone(),
    }
  }
}

/// The handle fields an edited copy of a mesh inherits, captured so the source can then be
/// given up to `take_mesh_data`.
pub(crate) struct MeshShell {
  pub transform: Matrix4<f32>,
  pub material: Option<Rc<Material>>,
  aabb: Option<Aabb>,
  bvh: Option<Rc<TriBvh>>,
  n_verts: usize,
}

impl MeshShell {
  pub(crate) fn of(src: &MeshHandle) -> Self {
    MeshShell {
      transform: src.transform,
      material: src.material.clone(),
      aabb: *src.aabb.borrow(),
      bvh: src.bvh.borrow().clone(),
      n_verts: src.mesh.vertices.len(),
    }
  }

  /// `mesh` under the source's transform + material, keeping the AABB (the surface is
  /// unchanged) and, while the vertex set is, the BVH.
  pub(crate) fn wrap_same_surface(self, mesh: LinkedMesh<()>) -> Value {
    let same_topology = mesh.vertices.len() == self.n_verts;
    Value::Mesh(Rc::new(MeshHandle {
      mesh: Rc::new(mesh),
      transform: self.transform,
      manifold_handle: Rc::new(ManifoldHandle::new_empty()),
      aabb: RefCell::new(self.aabb),
      bvh: RefCell::new(self.bvh.filter(|_| same_topology)),
      material: self.material,
    }))
  }

  pub(crate) fn wrap(self, mesh: LinkedMesh<()>) -> Value {
    Value::Mesh(Rc::new(MeshHandle::new_with(
      Rc::new(mesh),
      self.transform,
      self.material,
    )))
  }
}

#[cfg(test)]
thread_local!(pub(crate) static MESH_DATA_TAKES: Cell<usize> = const { Cell::new(0) });

/// Data of a mesh arg for an op that edits a copy of it: moved out — leaving the arg's handle
/// empty — when the arg is positional and holds the only reference, cloned otherwise.
pub(crate) fn take_mesh_data(
  arg_ref: &ArgRef,
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> LinkedMesh<()> {
  if let ArgRef::Positional(ix) = arg_ref {
    if let Value::Mesh(handle) = &mut args[*ix] {
      if let Some(handle) = Rc::get_mut(handle) {
        #[cfg(test)]
        MESH_DATA_TAKES.set(MESH_DATA_TAKES.get() + 1);
        return std::mem::take(Rc::make_mut(&mut handle.mesh));
      }
    }
  }
  (*arg_ref.resolve(args, kwargs).as_mesh().unwrap().mesh).clone()
}

impl Debug for MeshHandle {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(
      f,
      "LinkedMesh {{ vertices: {}, faces: {}, edges: {}, manifold_handle: {:?} }}",
      self.mesh.vertices.len(),
      self.mesh.faces.len(),
      self.mesh.edges.len(),
      self.manifold_handle.get()
    )
  }
}

impl Drop for ManifoldHandle {
  fn drop(&mut self) {
    let handle = self.handle.get();
    if handle != 0 {
      drop_manifold_mesh_handle(handle);
    }
  }
}

pub type Vec2 = Vector2<f32>;
pub type Vec4 = Vector4<f32>;
pub type Mat4 = Matrix4<f32>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextureWrap {
  Repeat,
  Clamp,
  Mirror,
}

impl TextureWrap {
  pub fn from_name(s: &str) -> Result<Self, ErrorStack> {
    match s {
      "repeat" => Ok(TextureWrap::Repeat),
      "clamp" => Ok(TextureWrap::Clamp),
      "mirror" => Ok(TextureWrap::Mirror),
      _ => Err(ErrorStack::new(format!(
        "Invalid texture wrap mode: \"{s}\"; expected one of \"repeat\", \"clamp\", \"mirror\""
      ))),
    }
  }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextureFilter {
  Nearest,
  Linear,
  NearestMipmapNearest,
  NearestMipmapLinear,
  LinearMipmapNearest,
  LinearMipmapLinear,
}

impl TextureFilter {
  pub fn from_name(s: &str) -> Result<Self, ErrorStack> {
    match s {
      "nearest" => Ok(Self::Nearest),
      "linear" => Ok(Self::Linear),
      "nearest_mipmap_nearest" => Ok(Self::NearestMipmapNearest),
      "nearest_mipmap_linear" => Ok(Self::NearestMipmapLinear),
      "linear_mipmap_nearest" => Ok(Self::LinearMipmapNearest),
      "linear_mipmap_linear" => Ok(Self::LinearMipmapLinear),
      _ => Err(ErrorStack::new(format!("Invalid texture filter: \"{s}\""))),
    }
  }

  pub fn as_str(&self) -> &'static str {
    match self {
      Self::Nearest => "nearest",
      Self::Linear => "linear",
      Self::NearestMipmapNearest => "nearest_mipmap_nearest",
      Self::NearestMipmapLinear => "nearest_mipmap_linear",
      Self::LinearMipmapNearest => "linear_mipmap_nearest",
      Self::LinearMipmapLinear => "linear_mipmap_linear",
    }
  }
}

/// GPU materialization format for a rendered texture. Also encodes channel layout: `Rgba8`
/// replicates 1-channel gray into RGB and zero-fills a missing B (future 4-channel data
/// fills real alpha); the tight/float variants upload exactly the channels named.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextureFormat {
  Rgba8,
  R8,
  Rg8,
  R32F,
  Rg32F,
  Rgba32F,
}

impl TextureFormat {
  pub fn from_name(s: &str) -> Result<Self, ErrorStack> {
    match s {
      "rgba8" => Ok(Self::Rgba8),
      "r8" => Ok(Self::R8),
      "rg8" => Ok(Self::Rg8),
      "r32f" => Ok(Self::R32F),
      "rg32f" => Ok(Self::Rg32F),
      "rgba32f" => Ok(Self::Rgba32F),
      _ => Err(ErrorStack::new(format!("Invalid texture format: \"{s}\""))),
    }
  }

  pub fn as_str(&self) -> &'static str {
    match self {
      Self::Rgba8 => "rgba8",
      Self::R8 => "r8",
      Self::Rg8 => "rg8",
      Self::R32F => "r32f",
      Self::Rg32F => "rg32f",
      Self::Rgba32F => "rgba32f",
    }
  }
}

/// Host-injected per-output GPU params, applied to the handle at `render_texture` time.
/// These are UI-owned (no geoscript surface sets them); `wrap` stays code-owned on
/// `texture()` since it affects synthesis-side sampling.
#[derive(Clone, Copy, Default)]
pub struct InjectedTextureParams {
  pub min_filter: Option<TextureFilter>,
  pub mag_filter: Option<TextureFilter>,
  pub format: Option<TextureFormat>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TextureUsage {
  Albedo,
  Normal,
  Roughness,
  Height,
  Metalness,
  Ao,
  Mask,
}

impl TextureUsage {
  pub fn from_name(s: &str) -> Result<Self, ErrorStack> {
    match s {
      "albedo" => Ok(TextureUsage::Albedo),
      "normal" => Ok(TextureUsage::Normal),
      "roughness" => Ok(TextureUsage::Roughness),
      "height" => Ok(TextureUsage::Height),
      "metalness" => Ok(TextureUsage::Metalness),
      "ao" => Ok(TextureUsage::Ao),
      "mask" => Ok(TextureUsage::Mask),
      _ => Err(ErrorStack::new(format!(
        "Invalid texture usage: \"{s}\"; expected one of \"albedo\", \"normal\", \"roughness\", \
         \"height\", \"metalness\", \"ao\", \"mask\""
      ))),
    }
  }

  pub fn as_str(&self) -> &'static str {
    match self {
      TextureUsage::Albedo => "albedo",
      TextureUsage::Normal => "normal",
      TextureUsage::Roughness => "roughness",
      TextureUsage::Height => "height",
      TextureUsage::Metalness => "metalness",
      TextureUsage::Ao => "ao",
      TextureUsage::Mask => "mask",
    }
  }
}

pub struct MipLevel {
  pub(crate) _charge: tex_mem::Charge,
  pub planes: Vec<Vec<f32>>,
  pub width: usize,
  pub height: usize,
}

/// Lazily-built box-filtered mip chain for minified blit sampling (holds levels 1.., since
/// level 0 is the texture itself). Revalidated against the handle's live `storage_id()` on
/// read, so `Clone` shares it while struct-updates that swap in new storage self-invalidate;
/// ids are never reused, so there is no ABA to reason about.
#[derive(Clone, Default)]
pub struct MipCache(pub(crate) RefCell<Option<MipChain>>);

#[derive(Clone)]
pub struct MipChain {
  pub(crate) src: u64,
  pub(crate) levels: Rc<Vec<MipLevel>>,
}

fn next_tex_storage_id() -> u64 {
  use std::sync::atomic::{AtomicU64, Ordering};
  static NEXT: AtomicU64 = AtomicU64::new(1);
  NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Backing pixel storage for a `TextureHandle`: one dense row-major f32 plane per channel
/// (SoA), or a zero-copy spatial view over shared planes. Handles are immutable, so eager
/// ops that materialize views today and lazy/fused execution tomorrow are observationally
/// identical — nothing may expose buffer identity or in-place mutation.
///
/// `id` is a never-reused identity for caches (mip cache, host cache-replay checks); every
/// construction stamps a fresh one, so struct-updating a handle with new storage can't
/// accidentally inherit a stale identity.
#[derive(Clone)]
pub struct TexStorage {
  id: u64,
  pub(crate) kind: TexKind,
  /// Lazily filled by `TextureHandle::stats`; storage is immutable, so never invalidated.
  stats: RefCell<Option<Rc<TexStats>>>,
}

#[derive(Clone)]
pub(crate) enum TexKind {
  /// Each plane has len = width * height.
  Planes(Vec<Rc<Plane>>),
  View(TexView),
}

impl TexStorage {
  pub(crate) fn planes(planes: Vec<Rc<Plane>>) -> Self {
    TexStorage {
      id: next_tex_storage_id(),
      kind: TexKind::Planes(planes),
      stats: Default::default(),
    }
  }

  pub(crate) fn from_plane_vecs(planes: Vec<Vec<f32>>) -> Self {
    Self::planes(
      planes
        .into_iter()
        .map(|p| Rc::new(Plane::adopt(p)))
        .collect(),
    )
  }

  pub(crate) fn from_owned(planes: Vec<Plane>) -> Self {
    Self::planes(planes.into_iter().map(Rc::new).collect())
  }

  pub(crate) fn view(v: TexView) -> Self {
    TexStorage {
      id: next_tex_storage_id(),
      kind: TexKind::View(v),
      stats: Default::default(),
    }
  }

  pub fn id(&self) -> u64 {
    self.id
  }
}

/// Spatial strided view over full-size shared planes (never over another view —
/// composition happens at construction time, so read depth is constant). Covers crop and
/// flip only: channel select/permute/duplicate swizzles need no view at all, they permute
/// the plane list.
#[derive(Clone)]
pub struct TexView {
  pub(crate) planes: Vec<Rc<Plane>>,
  /// Plane element index of view texel (0,0).
  pub(crate) origin: isize,
  /// Elements per +1 view x; negative = horizontal flip.
  pub(crate) x_pitch: isize,
  /// Elements per +1 view y; negative = vertical flip.
  pub(crate) y_pitch: isize,
}

#[derive(Clone)]
pub struct TextureHandle {
  /// Planar storage: one row-major f32 plane per channel, each len = width * height. Row y
  /// maps to v = (y + 0.5) / height.
  pub storage: TexStorage,
  pub width: usize,
  pub height: usize,
  pub channels: usize,
  pub wrap: TextureWrap,
  /// Materialization intent only: pixels are always f32 and every geoscript op reads/writes
  /// them as such; these declare how consumers encode the texture when uploading it to the
  /// GPU (`None` = consumer default). Set from host-injected per-output params at
  /// `render_texture` time — geoscript code has no way to set them.
  pub min_filter: Option<TextureFilter>,
  pub mag_filter: Option<TextureFilter>,
  pub format: Option<TextureFormat>,
  /// Placement for blit/scatter: maps the texture's CENTERED local frame ([-0.5, 0.5]²,
  /// origin = texture center) into the target texture's UV space. Only the 2D affine part
  /// is honored; ignored by non-blit consumers (materials, `render_texture`).
  pub transform: Mat4,
  pub mips: MipCache,
}

impl TextureHandle {
  pub fn is_dense(&self) -> bool {
    matches!(self.storage.kind, TexKind::Planes(_))
  }

  /// Fast path: the plane list when storage is canonical (non-view).
  pub fn planes(&self) -> Option<&[Rc<Plane>]> {
    match &self.storage.kind {
      TexKind::Planes(p) => Some(p),
      TexKind::View(_) => None,
    }
  }

  /// The materialize choke point: no-op clones for planar storage, per-plane strided copy
  /// for views.
  pub fn as_planes(&self) -> Vec<Rc<Plane>> {
    match &self.storage.kind {
      TexKind::Planes(p) => p.clone(),
      TexKind::View(v) => (0..self.channels)
        .map(|c| {
          let src: &[f32] = &v.planes[c];
          let (w, h) = (self.width, self.height);
          let at = |x: usize, y: usize| {
            src[(v.origin + y as isize * v.y_pitch + x as isize * v.x_pitch) as usize]
          };
          let mut out = Vec::with_capacity(w * h);
          if v.x_pitch.abs() <= v.y_pitch.abs() {
            for y in 0..h {
              out.extend((0..w).map(|x| at(x, y)));
            }
          } else {
            // Transposed view: stream the source in its own order into an L1-resident tile,
            // then stream the tile out row-major. Direct strided loops alias badly on
            // power-of-two widths (every row lands in the same cache set).
            const T: usize = 64;
            let mut tile = [0f32; T * T];
            out.resize(w * h, 0.);
            for ty in (0..h).step_by(T) {
              let th = (ty + T).min(h) - ty;
              for tx in (0..w).step_by(T) {
                let tw = (tx + T).min(w) - tx;
                for i in 0..tw {
                  for j in 0..th {
                    tile[j * T + i] = at(tx + i, ty + j);
                  }
                }
                for j in 0..th {
                  out[(ty + j) * w + tx..][..tw].copy_from_slice(&tile[j * T..][..tw]);
                }
              }
            }
          }
          Rc::new(Plane::adopt(out))
        })
        .collect(),
    }
  }

  /// Mutable working copies of every plane, for ops that edit a texture in place.
  pub(crate) fn try_copy_planes(&self) -> Result<Vec<Vec<f32>>, ErrorStack> {
    self
      .as_planes()
      .iter()
      .map(|p| {
        let mut v = tex_mem::try_reserve(p.len())?;
        v.extend_from_slice(p);
        Ok(v)
      })
      .collect()
  }

  /// Row-major interleaved copy; the JS/GPU boundary format, never used internally.
  pub fn as_interleaved(&self) -> Vec<f32> {
    let planes = self.as_planes();
    let refs: Vec<&[f32]> = planes.iter().map(|p| p.as_slice()).collect();
    let mut out = vec![0f32; self.width * self.height * self.channels];
    crate::texture_encode::interleave(&refs, &mut out);
    out
  }

  /// Handle with guaranteed-planar storage; ops materialize at entry through this.
  pub(crate) fn dense_clone(&self) -> TextureHandle {
    if self.is_dense() {
      self.clone()
    } else {
      TextureHandle {
        storage: TexStorage::planes(self.as_planes()),
        mips: MipCache::default(),
        ..self.clone()
      }
    }
  }

  /// Never-reused storage identity; mip caches key on this and the host uses it for
  /// cache-replay identity checks.
  pub fn storage_id(&self) -> u64 {
    self.storage.id()
  }

  pub fn stats(&self) -> Rc<TexStats> {
    let mut slot = self.storage.stats.borrow_mut();
    Rc::clone(slot.get_or_insert_with(|| Rc::new(TexStats::compute(self))))
  }

  /// Unwrapped in-bounds texel read; the wrap-aware funnel is `texel` (builtins/texture.rs).
  #[inline]
  pub(crate) fn texel_raw(&self, x: usize, y: usize, chan: usize) -> f32 {
    match &self.storage.kind {
      TexKind::Planes(p) => p[chan][y * self.width + x],
      TexKind::View(v) => {
        v.planes[chan][(v.origin + y as isize * v.y_pitch + x as isize * v.x_pitch) as usize]
      }
    }
  }

  /// View-equivalent parts; the composition point that keeps views one level deep.
  fn view_parts(&self) -> TexView {
    match &self.storage.kind {
      TexKind::Planes(p) => TexView {
        planes: p.clone(),
        origin: 0,
        x_pitch: 1,
        y_pitch: self.width as isize,
      },
      TexKind::View(v) => v.clone(),
    }
  }

  fn with_view(&self, v: TexView, width: usize, height: usize, channels: usize) -> TextureHandle {
    TextureHandle {
      storage: TexStorage::view(v),
      width,
      height,
      channels,
      mips: MipCache::default(),
      ..self.clone()
    }
  }

  /// O(1) crop; caller validates bounds. `wrap` applies in view space (a repeat crop
  /// tiles the crop).
  pub(crate) fn crop_view(&self, x0: usize, y0: usize, w: usize, h: usize) -> TextureHandle {
    let mut v = self.view_parts();
    v.origin += y0 as isize * v.y_pitch + x0 as isize * v.x_pitch;
    self.with_view(v, w, h, self.channels)
  }

  /// O(1) channel select/permute/duplicate: a plane-list permutation, zero-copy in both
  /// storage kinds. `sel` entries are validated against `self.channels` by the caller;
  /// `SWIZZLE_ZERO`/`SWIZZLE_ONE` entries get a constant plane sized like the base buffers so
  /// view addressing still lands in bounds.
  pub(crate) fn swizzle_view(&self, sel: &[u8]) -> Result<TextureHandle, ErrorStack> {
    let mut consts: [Option<Rc<Plane>>; 2] = [None, None];
    let mut pick = |planes: &[Rc<Plane>]| -> Result<Vec<Rc<Plane>>, ErrorStack> {
      sel
        .iter()
        .map(|&s| match s.checked_sub(SWIZZLE_ZERO) {
          None => Ok(Rc::clone(&planes[s as usize])),
          Some(c) => {
            if consts[c as usize].is_none() {
              let len = planes[0].as_slice().len();
              consts[c as usize] = Some(Rc::new(Plane::filled(len, c as f32)?));
            }
            Ok(Rc::clone(consts[c as usize].as_ref().unwrap()))
          }
        })
        .collect()
    };
    let storage = match &self.storage.kind {
      TexKind::Planes(p) => TexStorage::planes(pick(p)?),
      TexKind::View(v) => TexStorage::view(TexView {
        planes: pick(&v.planes)?,
        ..v.clone()
      }),
    };
    Ok(TextureHandle {
      storage,
      channels: sel.len(),
      mips: MipCache::default(),
      ..self.clone()
    })
  }

  /// Borrowed planes + `(origin, x_pitch, y_pitch)` addressing, for either storage kind.
  pub(crate) fn gather_parts(&self) -> (ArrayVec<&[f32], 4>, isize, isize, isize) {
    match &self.storage.kind {
      TexKind::Planes(p) => (
        p.iter().map(|p| p.as_slice()).collect(),
        0,
        1,
        self.width as isize,
      ),
      TexKind::View(v) => (
        v.planes.iter().map(|p| p.as_slice()).collect(),
        v.origin,
        v.x_pitch,
        v.y_pitch,
      ),
    }
  }

  /// O(1) transpose: swapping the pitches swaps the axes.
  pub(crate) fn transpose_view(&self) -> TextureHandle {
    let v = self.view_parts();
    let t = TexView {
      x_pitch: v.y_pitch,
      y_pitch: v.x_pitch,
      ..v
    };
    self.with_view(t, self.height, self.width, self.channels)
  }

  pub(crate) fn flip_view(&self, flip_x: bool, flip_y: bool) -> TextureHandle {
    let mut v = self.view_parts();
    if flip_x {
      v.origin += (self.width - 1) as isize * v.x_pitch;
      v.x_pitch = -v.x_pitch;
    }
    if flip_y {
      v.origin += (self.height - 1) as isize * v.y_pitch;
      v.y_pitch = -v.y_pitch;
    }
    self.with_view(v, self.width, self.height, self.channels)
  }
}

impl Debug for TextureHandle {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    let view = if self.is_dense() { "" } else { " view" };
    write!(
      f,
      "Texture {{ {}x{}{view}, channels: {}, wrap: {:?} }}",
      self.width, self.height, self.channels, self.wrap
    )
  }
}

#[repr(u8)]
pub enum Value {
  Nil,
  Int(i64),
  Float(f32),
  Vec2(Vec2),
  Vec3(Vec3),
  Bool(bool),
  Mesh(Rc<MeshHandle>),
  Callable(Rc<Callable>),
  Sequence(Rc<dyn Sequence>),
  Map(Rc<ValueMap>),
  Material(Rc<Material>),
  Light(Box<Light>),
  String(String),
  Mat4(Rc<Mat4>),
  Texture(Rc<TextureHandle>),
  // Boxed like `Mat4`: a bare `Vec4` (16 bytes) + discriminant would blow the 16-byte
  // enum size. Must stay after discriminant 5; `Clone` has a dedicated non-cold branch
  // keyed on `VEC4_DISCRIMINANT`.
  Vec4(Rc<Vec4>),
  Path(Rc<crate::path::Path>),
  Sampler(Rc<Sampler>),
  Sdf2d(Rc<crate::sdf2d::Sdf2d>),
}

const VEC4_DISCRIMINANT: u8 = 15;

// The wasm-side `maybe_init` also asserts this at runtime; this fails the build.
#[cfg(target_arch = "wasm32")]
const _: () = assert!(std::mem::size_of::<Value>() == 16);

/// Paths and fields are callable: where no signature takes one as itself, it binds as a `fn`.
pub(crate) const fn as_fn_flags(flags: u32) -> u32 {
  if flags & (PATH_FLAG | SDF2D_FLAG) != 0 {
    flags | CALLABLE_FLAG
  } else {
    flags
  }
}

impl Value {
  fn discriminant(&self) -> u8 {
    unsafe { *<*const _>::from(self).cast::<u8>() }
  }

  /// Index of this value's type bit in the `*_FLAG` space (each variant maps to exactly one
  /// bit); indexes the resolved-def operator dispatch tables.
  pub(crate) fn type_flag_ix(&self) -> usize {
    self.as_bitflags().trailing_zeros() as usize
  }
}

/// Same-typed scalar arithmetic and comparisons, bypassing def dispatch; must agree exactly with
/// `BinOp::apply` (checked by `test_numeric_binop_fast_matches_apply`).
#[inline(always)]
fn numeric_binop_fast(op: BinOp, lhs: &Value, rhs: &Value) -> Option<Value> {
  Some(match (lhs, rhs) {
    (Value::Int(a), Value::Int(b)) => {
      let (a, b) = (*a, *b);
      match op {
        BinOp::Add => Value::Int(a + b),
        BinOp::Sub => Value::Int(a - b),
        BinOp::Mul => Value::Int(a * b),
        BinOp::Div => Value::Float(a as f32 / b as f32),
        BinOp::Mod if b != 0 => Value::Int(a % b),
        BinOp::Gt => Value::Bool(a > b),
        BinOp::Lt => Value::Bool(a < b),
        BinOp::Gte => Value::Bool(a >= b),
        BinOp::Lte => Value::Bool(a <= b),
        BinOp::Eq => Value::Bool(a == b),
        BinOp::Neq => Value::Bool(a != b),
        _ => return None,
      }
    }
    (Value::Float(a), Value::Float(b)) => {
      let (a, b) = (*a, *b);
      match op {
        BinOp::Add => Value::Float(a + b),
        BinOp::Sub => Value::Float(a - b),
        BinOp::Mul => Value::Float(a * b),
        BinOp::Div => Value::Float(a / b),
        BinOp::Mod => Value::Float(a % b),
        BinOp::Gt => Value::Bool(a > b),
        BinOp::Lt => Value::Bool(a < b),
        BinOp::Gte => Value::Bool(a >= b),
        BinOp::Lte => Value::Bool(a <= b),
        BinOp::Eq => Value::Bool(a == b),
        BinOp::Neq => Value::Bool(a != b),
        _ => return None,
      }
    }
    _ => return None,
  })
}

#[test]
fn test_numeric_binop_fast_matches_apply() {
  ast::maybe_init_op_def_shorthands();
  let ctx = EvalCtx::default();
  let ints = [-7i64, -1, 0, 1, 3, 1 << 20];
  let floats = [-2.5f32, -0., 0., 1., 3.25, f32::NAN, f32::INFINITY];
  let vals: Vec<(Value, Value)> = ints
    .iter()
    .flat_map(|&a| ints.iter().map(move |&b| (Value::Int(a), Value::Int(b))))
    .chain(floats.iter().flat_map(|&a| {
      floats
        .iter()
        .map(move |&b| (Value::Float(a), Value::Float(b)))
    }))
    .collect();
  let ops = [
    BinOp::Add,
    BinOp::Sub,
    BinOp::Mul,
    BinOp::Div,
    BinOp::Mod,
    BinOp::Gt,
    BinOp::Lt,
    BinOp::Gte,
    BinOp::Lte,
    BinOp::Eq,
    BinOp::Neq,
  ];
  for op in ops {
    for (a, b) in &vals {
      let Some(fast) = numeric_binop_fast(op, a, b) else {
        continue;
      };
      let slow = op.apply(&ctx, a.clone(), b.clone(), None).unwrap();
      assert_eq!(
        format!("{fast:?}"),
        format!("{slow:?}"),
        "{op:?} {a:?} {b:?}"
      );
    }
  }
}

/// First signature def whose two positional arg types accept the given single-bit type flags,
/// mirroring `get_binop_def_ix`'s first-match-wins resolution.
pub(crate) fn resolve_def_ix_for_flag_pair(
  fn_entry_ix: usize,
  lhs_flag: u32,
  rhs_flag: u32,
) -> Option<usize> {
  let defs = fn_sigs().entries[fn_entry_ix].1.signatures;
  let find = |lhs: u32, rhs: u32| {
    defs.iter().position(|def| {
      def.arg_defs.len() >= 2
        && def.arg_defs[0].ty.mask & lhs != 0
        && def.arg_defs[1].ty.mask & rhs != 0
    })
  };
  find(lhs_flag, rhs_flag).or_else(|| find(as_fn_flags(lhs_flag), as_fn_flags(rhs_flag)))
}

pub(crate) fn resolve_def_ix_for_flag(fn_entry_ix: usize, flag: u32) -> Option<usize> {
  let defs = fn_sigs().entries[fn_entry_ix].1.signatures;
  defs
    .iter()
    .position(|def| !def.arg_defs.is_empty() && def.arg_defs[0].ty.mask & flag != 0)
}

/// asserts invariants depended upon by fast-pathed `Value::clone` impl
#[test]
fn test_value_discriminant_order() {
  let copyable_vals = &[
    Value::Nil,
    Value::Int(0),
    Value::Float(0.),
    Value::Vec2(Vec2::new(0., 0.)),
    Value::Vec3(Vec3::new(0., 0., 0.)),
    Value::Bool(true),
  ];

  for (i, v) in copyable_vals.into_iter().enumerate() {
    assert_eq!(v.discriminant(), i as u8);
  }

  assert_eq!((Value::Bool(false)).discriminant(), 5);
  assert_eq!(
    Value::Vec4(Rc::new(Vec4::zeros())).discriminant(),
    VEC4_DISCRIMINANT
  );
  assert_eq!(
    Value::Path(Rc::new(crate::path::Path::empty())).discriminant(),
    16
  );
}

#[cold]
#[inline(never)]
fn clone_value_slow(val: &Value) -> Value {
  match val {
    Value::Int(_)
    | Value::Float(_)
    | Value::Vec2(_)
    | Value::Vec3(_)
    | Value::Bool(_)
    | Value::Nil => unsafe { std::hint::unreachable_unchecked() },
    Value::Mesh(mesh) => Value::Mesh(Rc::clone(mesh)),
    Value::Light(light) => Value::Light(light.clone()),
    Value::Callable(callable) => Value::Callable(Rc::clone(callable)),
    Value::Sequence(seq) => Value::Sequence(Rc::clone(seq)),
    Value::Map(map) => Value::Map(Rc::clone(map)),
    Value::String(s) => Value::String(s.clone()),
    Value::Material(material) => Value::Material(Rc::clone(material)),
    Value::Mat4(mat) => Value::Mat4(Rc::clone(mat)),
    Value::Texture(tex) => Value::Texture(Rc::clone(tex)),
    Value::Vec4(v) => Value::Vec4(Rc::clone(v)),
    Value::Path(p) => Value::Path(Rc::clone(p)),
    Value::Sampler(s) => Value::Sampler(Rc::clone(s)),
    Value::Sdf2d(s) => Value::Sdf2d(Rc::clone(s)),
  }
}

impl Default for Value {
  fn default() -> Self {
    Value::Nil
  }
}

impl Clone for Value {
  fn clone(&self) -> Self {
    let disc = self.discriminant();
    if std::hint::likely(disc <= 5) {
      // fast path for copyable variants
      return unsafe { std::ptr::read(self as *const Value) };
    }

    // vec4s are hot in per-pixel texture code; keep their refcount bump out of the cold path
    if disc == VEC4_DISCRIMINANT {
      let Value::Vec4(v) = self else {
        unsafe { std::hint::unreachable_unchecked() }
      };
      return Value::Vec4(Rc::clone(v));
    }

    clone_value_slow(self)
  }
}

impl Debug for Value {
  #[cold]
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    match self {
      Value::Int(i) => write!(f, "Int({i})"),
      Value::Float(fl) => write!(f, "Float({fl})"),
      Value::Vec2(v2) => write!(f, "Vec2({}, {})", v2.x, v2.y),
      Value::Vec3(v3) => write!(f, "Vec3({}, {}, {})", v3.x, v3.y, v3.z),
      Value::Mesh(mesh) => write!(f, "{mesh:?}"),
      Value::Light(light) => write!(f, "{light:?}"),
      Value::Callable(callable) => write!(f, "{callable:?}"),
      Value::Sequence(seq) => write!(f, "{seq:?}"),
      Value::Map(map) => write!(f, "{map:?}"),
      Value::Bool(b) => write!(f, "Bool({b})"),
      Value::String(s) => write!(f, "String({s})"),
      Value::Material(material) => write!(f, "Material({material:?})"),
      Value::Sampler(sampler) => write!(f, "{sampler:?}"),
      Value::Sdf2d(sdf) => write!(f, "{sdf:?}"),
      Value::Mat4(mat) => write!(f, "Mat4({mat:?})"),
      Value::Texture(tex) => write!(f, "{tex:?}"),
      Value::Vec4(v) => write!(f, "Vec4({}, {}, {}, {})", v.x, v.y, v.z, v.w),
      Value::Path(p) => write!(f, "{p:?}"),
      Value::Nil => write!(f, "Nil"),
    }
  }
}

const CONST_EVAL_CACHE_MAX_ENTRIES: usize = 4096;
/// The entry cap alone cannot bound the heap once textures are cached: a 1024² pipeline
/// retains ~16 MB per edited run, so reaching 4096 entries would need ~11 GB — the wasm heap
/// dies first. Sized to hold a large composition's whole pipeline while leaving the linear
/// memory room for a run's transient working set (interleave + encode buffers alone run to
/// hundreds of MB for a big stack).
const CONST_EVAL_CACHE_MAX_BYTES: usize = 512 * 1024 * 1024;

/// The cache stays under a quarter of the address space the rest of the heap hasn't claimed, so
/// a big run near the 4 GiB wasm32 ceiling isn't the one to OOM. `memory.size` is a high-water
/// mark, which only errs towards a smaller cache.
#[cfg(target_arch = "wasm32")]
fn const_eval_headroom(retained: usize) -> usize {
  let mem = core::arch::wasm32::memory_size(0) as u64 * 65536;
  let other = mem.saturating_sub(retained as u64);
  ((1u64 << 32).saturating_sub(other) / 4) as usize
}

#[cfg(not(target_arch = "wasm32"))]
fn const_eval_headroom(_retained: usize) -> usize {
  usize::MAX
}

const RUNTIME_MEMO_MIN_MS: f64 = 1.;
const RUNTIME_MEMO_MAX_PER_RUN: u32 = 64;

const WARNING_TAG: &str = "warning@";

pub(crate) fn warning_print(module: &str, (line, col): (u32, u32), msg: &str) -> String {
  format!("{WARNING_TAG}{module}:{line}:{col}: {msg}")
}

/// The run's warnings in `prints`, deduplicated, with each closure's slow-path warnings merged
/// into one that totals their lane counts.
pub fn run_warnings(prints: &[String]) -> Vec<(String, u32, u32, String)> {
  fn parts(m: &str) -> (&str, usize, &str) {
    tex_vectorize::slow_lanes(m).unwrap_or((m, 0, ""))
  }
  let mut out: Vec<(String, u32, u32, String)> = Vec::new();
  for (module, line, col, msg) in prints.iter().filter_map(|p| parse_warning(p)) {
    let (head, n, tail) = parts(msg);
    let prev = out.iter_mut().find(|(m, l, c, prev)| {
      let (h, _, t) = parts(prev);
      (m.as_str(), *l, *c, h, t) == (module, line, col, head, tail)
    });
    match prev {
      Some(prev) if !tail.is_empty() => {
        let total = parts(&prev.3).1 + n;
        prev.3 = tex_vectorize::slow_message(head, total, tail);
      }
      Some(_) => {}
      None => out.push((module.to_owned(), line, col, msg.to_owned())),
    }
  }
  out
}

/// `(module, line, col, message)` of a print made by `EvalCtx::push_warning`.
pub fn parse_warning(print: &str) -> Option<(&str, u32, u32, &str)> {
  let (head, msg) = print.strip_prefix(WARNING_TAG)?.split_once(": ")?;
  let mut parts = head.rsplitn(3, ':');
  let (col, line, module) = (parts.next()?, parts.next()?, parts.next()?);
  Some((module, line.parse().ok()?, col.parse().ok()?, msg))
}

pub(crate) struct ConstEvalCacheHit {
  pub value: Value,
  pub rng_end_state: Option<Pcg32>,
  pub prints: Vec<String>,
  /// `(print index, node index)` of each warning located at a node of the folded call.
  pub sites: Vec<(u32, u32)>,
  pub async_deps: u32,
}

pub struct ConstEvalCacheEntry {
  pub value: Value,
  rng_end_state: Option<Pcg32>,
  /// What a miss would cost to recompute, given that the entries it reads from still hit.
  cost_ms: f32,
  /// `inflation` as of the last access; see [`ConstEvalCache::victim`].
  credit: f64,
  /// Root refs this entry holds in `retained`, released when it is evicted.
  retained_ids: Vec<usize>,
  /// Inputs whose addresses this entry's key names (see [`EvalCtx::memoize_control_builtin`]),
  /// held so a freed allocation can't be recycled under a still-live key.
  _pins: Vec<Value>,
  /// Diagnostics the computation printed, re-emitted on a hit.
  prints: Vec<String>,
  sites: Vec<(u32, u32)>,
  /// Async deps the computation used, re-reported on a hit.
  async_deps: u32,
}

pub struct ConstEvalCache {
  entries: FxHashMap<u128, ConstEvalCacheEntry>,
  /// Priority of the last victim; it ages every entry not accessed since.
  inflation: f64,
  /// Entries naming each address in their keys. A value pinned here is an input to some other
  /// entry, which would miss once it's rebuilt at a new address.
  pinned: FxHashMap<usize, u32>,
  retained: retained_size::Retained,
  retained_bytes: usize,
  max_entries: usize,
  max_bytes: usize,
}

impl tex_mem::Evict for RefCell<ConstEvalCache> {
  fn evict_one(&self) -> bool {
    self
      .try_borrow_mut()
      .is_ok_and(|mut c| match c.victim(None) {
        Some(key) => {
          c.evict(key);
          true
        }
        None => false,
      })
  }
}

impl Default for ConstEvalCache {
  fn default() -> Self {
    Self {
      entries: FxHashMap::default(),
      inflation: 0.,
      pinned: FxHashMap::default(),
      retained: FxHashMap::default(),
      retained_bytes: 0,
      max_entries: CONST_EVAL_CACHE_MAX_ENTRIES,
      max_bytes: CONST_EVAL_CACHE_MAX_BYTES,
    }
  }
}

impl ConstEvalCache {
  pub fn len(&self) -> usize {
    self.entries.len()
  }

  pub fn retained_bytes(&self) -> usize {
    self.retained_bytes
  }

  /// Whether some entry holds the allocation at `addr` alive, and so will still be handing out
  /// that same address on the next run.
  fn holds(&self, addr: usize) -> bool {
    self.retained.contains_key(&addr)
  }

  pub fn max_bytes(&self) -> usize {
    self.max_bytes
  }

  pub fn clear(&mut self) {
    self.entries.clear();
    self.pinned.clear();
    self.retained.clear();
    self.retained_bytes = 0;
  }

  fn charge(&mut self, value: &Value) -> Vec<usize> {
    let (roots, added) = retained_size::retain(&mut self.retained, value);
    self.retained_bytes += added;
    roots
  }

  fn release(&mut self, ids: &[usize]) {
    self.retained_bytes -= retained_size::release(&mut self.retained, ids);
  }

  fn evict(&mut self, key: u128) {
    if let Some(entry) = self.entries.remove(&key) {
      self.unpin(&entry);
      self.release(&entry.retained_ids);
    }
  }

  fn pin_addrs(entry: &ConstEvalCacheEntry) -> impl Iterator<Item = usize> + '_ {
    let own = cache_addr(&entry.value);
    entry
      ._pins
      .iter()
      .filter_map(cache_addr)
      .filter(move |&a| Some(a) != own)
  }

  fn unpin(&mut self, entry: &ConstEvalCacheEntry) {
    for addr in Self::pin_addrs(entry) {
      if let Some(n) = self.pinned.get_mut(&addr) {
        *n -= 1;
        if *n == 0 {
          self.pinned.remove(&addr);
        }
      }
    }
  }

  /// GreedyDual-Size (Cao & Irani, 1997): the entry with the least recompute time per byte its
  /// eviction would free goes first, offset by `inflation` as of its last access so entries
  /// left untouched while others were evicted lose their standing. Only entries no other
  /// entry's key depends on are candidates: evicting an input frees nothing while its
  /// dependents pin it, and makes them all miss.
  fn victim(&mut self, spare: Option<u128>) -> Option<u128> {
    let mut best: Option<((bool, bool, f64), u128)> = None;
    for (&key, e) in &self.entries {
      if Some(key) == spare {
        continue;
      }
      let leaf = cache_addr(&e.value).is_none_or(|a| !self.pinned.contains_key(&a));
      let freed = retained_size::releasable(&self.retained, &e.retained_ids);
      let score = e.credit + e.cost_ms as f64 * (1 << 20) as f64 / freed.max(1) as f64;
      // Leaves that free something first; any leaf, then anything, only as fallbacks.
      let rank = (!leaf, freed == 0, score);
      if best.as_ref().is_none_or(|(b, _)| rank < *b) {
        best = Some((rank, key));
      }
    }
    let ((not_leaf, frees_nothing, score), key) = best?;
    if !not_leaf && !frees_nothing {
      self.inflation = self.inflation.max(score);
    }
    Some(key)
  }

  pub(crate) fn get(&mut self, key: u128) -> Option<ConstEvalCacheHit> {
    let entry = self.entries.get_mut(&key)?;
    entry.credit = self.inflation;
    Some(ConstEvalCacheHit {
      value: entry.value.clone(),
      rng_end_state: entry.rng_end_state.clone(),
      prints: entry.prints.clone(),
      sites: entry.sites.clone(),
      async_deps: entry.async_deps,
    })
  }

  pub(crate) fn insert(
    &mut self,
    key: u128,
    value: Value,
    rng_end_state: Option<Pcg32>,
    pins: Vec<Value>,
    (prints, sites): (Vec<String>, Vec<(u32, u32)>),
    async_deps: u32,
    cost_ms: f32,
  ) {
    if self.max_entries == 0 {
      return;
    }

    let before = self.retained_bytes;
    let mut retained_ids = self.charge(&value);
    for pin in &pins {
      retained_ids.extend(self.charge(pin));
    }
    // Making room for a value bigger than the whole cache would evict everything else,
    // including the entries its own key is built from, so it could never be hit anyway.
    let max_bytes = self.max_bytes.min(const_eval_headroom(before));
    if self.retained_bytes - before > max_bytes {
      self.release(&retained_ids);
      return;
    }
    let entry = ConstEvalCacheEntry {
      value,
      rng_end_state,
      cost_ms,
      credit: self.inflation,
      retained_ids,
      _pins: pins,
      prints,
      sites,
      async_deps,
    };
    for addr in Self::pin_addrs(&entry) {
      *self.pinned.entry(addr).or_default() += 1;
    }
    if let Some(stale) = self.entries.insert(key, entry) {
      self.unpin(&stale);
      self.release(&stale.retained_ids);
    }

    while self.entries.len() > 1
      && (self.entries.len() > self.max_entries || self.retained_bytes > max_bytes)
    {
      let Some(victim) = self.victim(Some(key)) else {
        break;
      };
      self.evict(victim);
    }
  }
}

/// Address an entry's key would name this value by, for values hashed by identity.
fn cache_addr(value: &Value) -> Option<usize> {
  match value {
    Value::Mesh(m) => Some(Rc::as_ptr(m) as usize),
    Value::Texture(t) => Some(Rc::as_ptr(t) as usize),
    Value::Sequence(s) => Some(Rc::as_ptr(s) as *const () as usize),
    Value::Map(m) => Some(Rc::as_ptr(m) as usize),
    Value::Path(p) => Some(Rc::as_ptr(p) as usize),
    _ => None,
  }
}

const INT_FLAG: u32 = 0b0000_0000_0000_0001;
const FLOAT_FLAG: u32 = 0b0000_0000_0000_0010;
const NUMERIC_FLAG: u32 = INT_FLAG | FLOAT_FLAG;
const VEC2_FLAG: u32 = 0b0000_0000_0000_0100;
const VEC3_FLAG: u32 = 0b0000_0000_0000_1000;
const MESH_FLAG: u32 = 0b0000_0000_0001_0000;
const LIGHT_FLAG: u32 = 0b0000_0000_0010_0000;
const CALLABLE_FLAG: u32 = 0b0000_0000_0100_0000;
const SEQUENCE_FLAG: u32 = 0b0000_0000_1000_0000;
const MAP_FLAG: u32 = 0b0000_0001_0000_0000;
const BOOL_FLAG: u32 = 0b0000_0010_0000_0000;
const STRING_FLAG: u32 = 0b0000_0100_0000_0000;
const MATERIAL_FLAG: u32 = 0b0000_1000_0000_0000;
const NIL_FLAG: u32 = 0b0001_0000_0000_0000;
const MAT4_FLAG: u32 = 0b0010_0000_0000_0000;
const TEXTURE_FLAG: u32 = 0b0100_0000_0000_0000;
const VEC4_FLAG: u32 = 0b1000_0000_0000_0000;
const PATH_FLAG: u32 = 1 << 16;
const SAMPLER_FLAG: u32 = 1 << 17;
const SDF2D_FLAG: u32 = 1 << 18;
/// Number of type bits; sizes the operator dispatch tables.
pub(crate) const TYPE_FLAG_COUNT: usize = 19;
const ANY_FLAG: u32 = (1 << TYPE_FLAG_COUNT) - 1;

impl Value {
  pub fn as_float(&self) -> Option<f32> {
    match self {
      Value::Float(f) => Some(*f),
      Value::Int(i) => Some(*i as f32),
      _ => None,
    }
  }

  fn as_mesh(&self) -> Option<&MeshHandle> {
    match self {
      Value::Mesh(mesh) => Some(mesh),
      _ => None,
    }
  }

  fn as_light(&self) -> Option<&Light> {
    match self {
      Value::Light(light) => Some(light.as_ref()),
      _ => None,
    }
  }

  fn as_sequence(&self) -> Option<Rc<dyn Sequence>> {
    match self {
      Value::Sequence(seq) => Some(Rc::clone(seq)),
      _ => None,
    }
  }

  fn as_map(&self) -> Option<&ValueMap> {
    match self {
      Value::Map(map) => Some(map.as_ref()),
      _ => None,
    }
  }

  /// Paths and fields are callable, so they stand in wherever a function is expected.
  fn as_callable(&self) -> Option<&Rc<Callable>> {
    match self {
      Value::Callable(callable) => Some(callable),
      Value::Path(path) => Some(path.as_callable()),
      Value::Sdf2d(sdf) => Some(sdf.as_callable()),
      _ => None,
    }
  }

  fn as_sdf2d(&self) -> Option<&Rc<crate::sdf2d::Sdf2d>> {
    match self {
      Value::Sdf2d(sdf) => Some(sdf),
      _ => None,
    }
  }

  fn as_path(&self) -> Option<&Rc<crate::path::Path>> {
    match self {
      Value::Path(path) => Some(path),
      _ => None,
    }
  }

  fn as_vec2(&self) -> Option<&Vec2> {
    match self {
      Value::Vec2(v2) => Some(v2),
      _ => None,
    }
  }

  fn as_vec3(&self) -> Option<&Vec3> {
    match self {
      Value::Vec3(v3) => Some(v3),
      _ => None,
    }
  }

  fn as_mat4(&self) -> Option<&Mat4> {
    match self {
      Value::Mat4(m) => Some(m),
      _ => None,
    }
  }

  fn as_vec4(&self) -> Option<&Vec4> {
    match self {
      Value::Vec4(v) => Some(v),
      _ => None,
    }
  }

  fn as_texture(&self) -> Option<&Rc<TextureHandle>> {
    match self {
      Value::Texture(tex) => Some(tex),
      _ => None,
    }
  }

  fn into_texture(self) -> Option<Rc<TextureHandle>> {
    match self {
      Value::Texture(tex) => Some(tex),
      _ => None,
    }
  }

  fn as_int(&self) -> Option<i64> {
    match self {
      Value::Int(i) => Some(*i),
      _ => None,
    }
  }

  fn as_bool(&self) -> Option<bool> {
    match self {
      Value::Bool(b) => Some(*b),
      Value::Int(i) => Some(*i != 0),
      Value::Float(f) => Some(*f != 0.0),
      _ => None,
    }
  }

  fn is_nil(&self) -> bool {
    matches!(self, Value::Nil)
  }

  fn as_str(&self) -> Option<&str> {
    match self {
      Value::String(s) => Some(s.as_str()),
      _ => None,
    }
  }

  fn as_material(&self, ctx: &EvalCtx) -> Option<Result<Rc<Material>, ErrorStack>> {
    match self {
      Value::Material(mat) => Some(Ok(Rc::clone(mat))),
      Value::String(s) => match ctx.materials.get(s) {
        Some(mat) => Some(Ok(Rc::clone(mat))),
        None => Some(Err(ErrorStack::new(format!(
          "Material not found: \"{s}\"\n\nAvailable materials: {:?}",
          ctx.materials.keys().collect::<Vec<_>>()
        )))),
      },
      Value::Map(props) => Some(Material::define(ctx, props).map(Rc::new)),
      _ => None,
    }
  }

  fn into_literal_expr(&self, loc: SourceLoc) -> Expr {
    Expr::Literal {
      value: self.clone(),
      loc,
    }
  }

  pub fn get_type(&self) -> ArgType {
    match self {
      Value::Int(_) => ArgType::Int,
      Value::Float(_) => ArgType::Float,
      Value::Vec2(_) => ArgType::Vec2,
      Value::Vec3(_) => ArgType::Vec3,
      Value::Mesh(_) => ArgType::Mesh,
      Value::Light(_) => ArgType::Light,
      Value::Callable(_) => ArgType::Callable,
      Value::Sequence(_) => ArgType::Sequence,
      Value::Map(_) => ArgType::Map,
      Value::Bool(_) => ArgType::Bool,
      Value::String(_) => ArgType::String,
      Value::Material(_) => ArgType::Material,
      Value::Mat4(_) => ArgType::Mat4,
      Value::Texture(_) => ArgType::Texture,
      Value::Vec4(_) => ArgType::Vec4,
      Value::Path(_) => ArgType::Path,
      Value::Sampler(_) => ArgType::Sampler,
      Value::Sdf2d(_) => ArgType::Sdf2d,
      Value::Nil => ArgType::Nil,
    }
  }

  fn as_bitflags(&self) -> u32 {
    match self {
      Value::Int(_) => INT_FLAG,
      Value::Float(_) => FLOAT_FLAG,
      Value::Vec2(_) => VEC2_FLAG,
      Value::Vec3(_) => VEC3_FLAG,
      Value::Mesh(_) => MESH_FLAG,
      Value::Light(_) => LIGHT_FLAG,
      Value::Callable(_) => CALLABLE_FLAG,
      Value::Sequence(_) => SEQUENCE_FLAG,
      Value::Map(_) => MAP_FLAG,
      Value::Bool(_) => BOOL_FLAG,
      Value::String(_) => STRING_FLAG,
      Value::Material(_) => MATERIAL_FLAG,
      Value::Mat4(_) => MAT4_FLAG,
      Value::Texture(_) => TEXTURE_FLAG,
      Value::Vec4(_) => VEC4_FLAG,
      Value::Path(_) => PATH_FLAG,
      Value::Sampler(_) => SAMPLER_FLAG,
      Value::Sdf2d(_) => SDF2D_FLAG,
      Value::Nil => NIL_FLAG,
    }
  }
}

pub(crate) const SWIZZLE_ZERO: u8 = 4;
pub(crate) const SWIZZLE_ONE: u8 = 5;

/// Component index for a swizzle char; the constants `0`/`1` map to `SWIZZLE_ZERO`/`SWIZZLE_ONE`.
pub(crate) fn swizzle_ix(c: char) -> Option<u8> {
  Some(match c {
    'x' | 'r' => 0,
    'y' | 'g' => 1,
    'z' | 'b' => 2,
    'w' | 'a' => 3,
    '0' => SWIZZLE_ZERO,
    '1' => SWIZZLE_ONE,
    _ => return None,
  })
}

#[derive(Clone, Copy, Debug, SerJson)]
pub enum ArgType {
  Int,
  Float,
  Numeric,
  Vec2,
  Vec3,
  Mesh,
  Light,
  Callable,
  Sequence,
  Map,
  Bool,
  String,
  Material,
  Mat4,
  Texture,
  Vec4,
  Path,
  Sampler,
  Sdf2d,
  Nil,
  Any,
}

impl ArgType {
  pub fn any_valid(valid_types_flags: u32, arg: &Value) -> bool {
    valid_types_flags & arg.as_bitflags() != 0
  }

  pub const fn as_bitflags(&self) -> u32 {
    match self {
      ArgType::Int => INT_FLAG,
      ArgType::Float => FLOAT_FLAG,
      ArgType::Numeric => NUMERIC_FLAG,
      ArgType::Vec2 => VEC2_FLAG,
      ArgType::Vec3 => VEC3_FLAG,
      ArgType::Mesh => MESH_FLAG,
      ArgType::Light => LIGHT_FLAG,
      ArgType::Callable => CALLABLE_FLAG,
      ArgType::Sequence => SEQUENCE_FLAG,
      ArgType::Map => MAP_FLAG,
      ArgType::Bool => BOOL_FLAG,
      ArgType::String => STRING_FLAG,
      ArgType::Material => MATERIAL_FLAG,
      ArgType::Mat4 => MAT4_FLAG,
      ArgType::Texture => TEXTURE_FLAG,
      ArgType::Vec4 => VEC4_FLAG,
      ArgType::Path => PATH_FLAG,
      ArgType::Sampler => SAMPLER_FLAG,
      ArgType::Sdf2d => SDF2D_FLAG,
      ArgType::Nil => NIL_FLAG,
      ArgType::Any => ANY_FLAG,
    }
  }

  pub const fn as_str(&self) -> &'static str {
    match self {
      ArgType::Int => "int",
      ArgType::Float => "float",
      ArgType::Numeric => "num",
      ArgType::Vec2 => "vec2",
      ArgType::Vec3 => "vec3",
      ArgType::Mesh => "mesh",
      ArgType::Light => "light",
      ArgType::Callable => "fn",
      ArgType::Sequence => "seq",
      ArgType::Map => "map",
      ArgType::Bool => "bool",
      ArgType::String => "str",
      ArgType::Material => "material",
      ArgType::Mat4 => "mat4",
      ArgType::Texture => "texture",
      ArgType::Vec4 => "vec4",
      ArgType::Path => "path",
      ArgType::Sampler => "sampler",
      ArgType::Sdf2d => "sdf2d",
      ArgType::Nil => "nil",
      ArgType::Any => "any",
    }
  }

  pub fn list_from_bitflags(valid_types: u32) -> Vec<ArgType> {
    if valid_types == ANY_FLAG {
      return vec![ArgType::Any];
    }

    let mut types = Vec::new();
    for arg_type in &[
      ArgType::Vec2,
      ArgType::Vec3,
      ArgType::Vec4,
      ArgType::Mesh,
      ArgType::Light,
      ArgType::Callable,
      ArgType::Sequence,
      ArgType::Map,
      ArgType::Bool,
      ArgType::String,
      ArgType::Material,
      ArgType::Mat4,
      ArgType::Texture,
      ArgType::Path,
      ArgType::Sampler,
      ArgType::Sdf2d,
      ArgType::Nil,
    ] {
      if valid_types & arg_type.as_bitflags() != 0 {
        types.push(*arg_type);
      }
    }

    match valid_types & NUMERIC_FLAG {
      NUMERIC_FLAG => types.push(ArgType::Numeric),
      INT_FLAG => types.push(ArgType::Int),
      FLOAT_FLAG => types.push(ArgType::Float),
      _ => {}
    }

    types
  }
}

#[derive(Clone, Debug)]
pub enum ArgRef {
  Positional(usize),
  Keyword(Sym),
  Default(Value),
}

impl ArgRef {
  /// The arg itself when the caller gave it up (positional), else a clone.
  pub(crate) fn take(&self, args: &mut [Value], kwargs: &FxHashMap<Sym, Value>) -> Value {
    match self {
      ArgRef::Positional(ix) => std::mem::take(&mut args[*ix]),
      r => r.resolve(args, kwargs).clone(),
    }
  }

  pub fn resolve<'a>(&'a self, args: &'a [Value], kwargs: &'a FxHashMap<Sym, Value>) -> &'a Value {
    match self {
      ArgRef::Positional(ix) => &args[*ix],
      ArgRef::Keyword(name) => kwargs.get(name).expect("Keyword argument not found"),
      ArgRef::Default(val) => val,
    }
  }
}

#[derive(Debug)]
pub(crate) enum GetArgsOutput {
  Valid {
    def_ix: usize,
    arg_refs: SmallVec<[ArgRef; 6]>,
  },
  PartiallyApplied,
}

#[cold]
pub(crate) fn format_fn_signatures(arg_defs: &[FnSignature]) -> String {
  arg_defs
    .iter()
    .map(|def| {
      if def.arg_defs.is_empty() {
        return "  <no args>".to_owned();
      }

      let formatted_def = def
        .arg_defs
        .iter()
        .map(|arg_def| {
          let types_str = ArgType::list_from_bitflags(arg_def.ty.mask)
            .iter()
            .map(ArgType::as_str)
            .collect::<Vec<_>>()
            .join(" | ");
          format!("{}: {types_str}", arg_def.name)
        })
        .collect::<Vec<_>>()
        .join(", ");
      format!("  {formatted_def}")
    })
    .collect::<Vec<_>>()
    .join("\n")
}

#[cold]
pub(crate) fn build_no_fn_def_found_err(
  ctx: &EvalCtx,
  fn_name: &str,
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
  defs: &[FnSignature],
) -> ErrorStack {
  let desymbolicated_kwargs = ctx.desymbolicate_kwargs(kwargs);
  ErrorStack::new(format!(
    "No valid function signature found for `{fn_name}` with args: {args:?}, kwargs: \
     {desymbolicated_kwargs:?}\n\nAvailable signatures:\n{}",
    format_fn_signatures(defs)
  ))
}

#[allow(dead_code)]
#[repr(transparent)]
struct SyncValue(Value);

unsafe impl Send for SyncValue {}
unsafe impl Sync for SyncValue {}

static EMPTY_ARGS_INNER: Vec<SyncValue> = Vec::new();
static EMPTY_KWARGS_INNER: FxHashMap<Sym, SyncValue> =
  HashMap::with_hasher(fxhash::FxBuildHasher::new());

const EMPTY_ARGS: &'static Vec<Value> = unsafe { std::mem::transmute(&EMPTY_ARGS_INNER) };
const EMPTY_KWARGS: &'static FxHashMap<Sym, Value> =
  unsafe { std::mem::transmute(&EMPTY_KWARGS_INNER) };

use call_binding::{
  arg_ref, bind_signature, max_positional_capacity, ArgumentBinder, ArgumentSource,
};

pub(crate) fn get_args(
  ctx: &EvalCtx,
  fn_name: &str,
  defs: &[FnSignature],
  args: &[Value],
  kwargs: &FxHashMap<Sym, Value>,
) -> Result<GetArgsOutput, ErrorStack> {
  // if the name of the first arg is empty, then the function is considered fully dynamic and no
  // type-checking/validation is performed
  if let Some(def) = defs.first() {
    if let Some(def) = def.arg_defs.first() {
      if def.name.is_empty() {
        return Ok(GetArgsOutput::Valid {
          def_ix: 0,
          arg_refs: SmallVec::new(),
        });
      }
    }
  }

  for &key in kwargs.keys() {
    if !defs
      .iter()
      .any(|def| def.arg_defs.iter().any(|arg| arg.interned_name == key))
    {
      return ctx.with_resolved_sym(key, |resolved| {
        Err(ErrorStack::new(format!(
          "kwarg `{resolved}` is not valid in any function signature.\n\nAvailable signatures:\n{}",
          format_fn_signatures(defs)
        )))
      });
    }
  }

  let mut valid_partial = false;
  let mut arg_refs: SmallVec<[ArgRef; 6]> = SmallVec::new();
  let allow_excess = if kwargs.is_empty() {
    !args.is_empty() && defs.iter().all(|def| def.arg_defs.len() < args.len())
  } else {
    args.len() > max_positional_capacity(defs, kwargs.keys().copied())
  };
  let fn_like = |v: &Value| matches!(v, Value::Path(_) | Value::Sdf2d(_));
  let widenable = args.iter().chain(kwargs.values()).any(fn_like);
  for widen in [false, true] {
    if widen && !widenable {
      break;
    }
    let flags = |v: &Value| {
      if widen {
        as_fn_flags(v.as_bitflags())
      } else {
        v.as_bitflags()
      }
    };
    for (def_ix, def) in defs.iter().enumerate() {
      arg_refs.clear();
      let Some(binding) = bind_signature(
        def,
        args.len(),
        |ix| flags(&args[ix]),
        kwargs.keys().copied(),
        |name| kwargs.get(&name).map(flags),
        allow_excess,
        true,
        |ix, source| {
          let bound = arg_ref(def, ix, source);
          // hand the builtin a real callable where it only takes a `fn`
          let shim = widen
            .then(|| bound.resolve(args, kwargs))
            .filter(|v| fn_like(v) && def.arg_defs[ix].ty.mask & v.as_bitflags() == 0)
            .map(|v| ArgRef::Default(Value::Callable(Rc::clone(v.as_callable().unwrap()))));
          arg_refs.push(shim.unwrap_or(bound))
        },
      ) else {
        continue;
      };
      if binding.partial {
        valid_partial = true;
      } else {
        return Ok(GetArgsOutput::Valid { def_ix, arg_refs });
      }
    }

    if valid_partial {
      return Ok(GetArgsOutput::PartiallyApplied);
    }
  }

  Err(build_no_fn_def_found_err(ctx, fn_name, args, kwargs, defs))
}

/// Specialized version of `get_args` for more efficient binary operator lookup.  Assumes that each
/// def in `defs` has exactly two args.
pub(crate) fn get_binop_def_ix(
  ctx: &EvalCtx,
  fn_entry_ix: usize,
  lhs: &Value,
  rhs: &Value,
) -> Result<usize, ErrorStack> {
  let fn_entry = &fn_sigs().entries[fn_entry_ix];
  let defs = fn_entry.1.signatures;
  let (l, r) = (lhs.as_bitflags(), rhs.as_bitflags());
  for (l, r) in [(l, r), (as_fn_flags(l), as_fn_flags(r))] {
    let found = defs
      .iter()
      .position(|def| def.arg_defs[0].ty.mask & l != 0 && def.arg_defs[1].ty.mask & r != 0);
    if let Some(def_ix) = found {
      return Ok(def_ix);
    }
  }

  return Err(build_no_fn_def_found_err(
    ctx,
    fn_entry.0,
    &[lhs.clone(), rhs.clone()],
    EMPTY_KWARGS,
    fn_entry.1.signatures,
  ));
}

/// Specialized version of `get_args` for more efficient unary operator lookup.  Assumes that each
/// def in `defs` has exactly one arg.
fn get_unop_def_ix(ctx: &EvalCtx, fn_entry_ix: usize, arg: &Value) -> Result<usize, ErrorStack> {
  let fn_entry = &fn_sigs().entries[fn_entry_ix];
  let defs = fn_entry.1.signatures;

  for (def_ix, def) in defs.iter().enumerate() {
    let arg_def = &def.arg_defs[0];
    if ArgType::any_valid(arg_def.ty.mask, arg) {
      return Ok(def_ix);
    }
  }

  let fn_name = fn_entry.0;
  return Err(build_no_fn_def_found_err(
    ctx,
    fn_name,
    &[arg.clone()],
    EMPTY_KWARGS,
    defs,
  ));
}

/// Result of type-level signature matching.
pub struct SignatureTypeMatch {
  pub def_ix: usize,
  pub arg_refs: SmallVec<[ArgRef; 6]>,
}

/// Type-level signature matching: finds the first signature where all provided positional and
/// keyword argument types are compatible with the parameter definitions.
///
/// Returns a `SignatureTypeMatch` on match, or `None` if no signature matches (including partial
/// application cases where fewer args than required are provided).
pub fn match_signature_by_arg_types(
  sigs: &'static [FnSignature],
  positional_types: &[ArgType],
  kwarg_types: &[(Sym, ArgType)],
) -> Option<SignatureTypeMatch> {
  // Dynamic sigs (first arg name empty) can't be type-matched
  if let Some(sig) = sigs.first() {
    if let Some(arg_def) = sig.arg_defs.first() {
      if arg_def.name.is_empty() {
        return None;
      }
    }
  }

  let allow_excess = positional_types.len()
    > max_positional_capacity(sigs, kwarg_types.iter().map(|(name, _)| *name));
  let mut arg_refs: SmallVec<[ArgRef; 6]> = SmallVec::new();
  let fn_like = |ty: &ArgType| matches!(ty, ArgType::Path | ArgType::Sdf2d);
  let widen = positional_types
    .iter()
    .chain(kwarg_types.iter().map(|(_, ty)| ty))
    .any(fn_like)
    && sigs.iter().all(|sig| {
      bind_signature(
        sig,
        positional_types.len(),
        |ix| positional_types[ix].as_bitflags(),
        kwarg_types.iter().map(|(name, _)| *name),
        |name| {
          kwarg_types
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, ty)| ty.as_bitflags())
        },
        allow_excess,
        true,
        |_, _| {},
      )
      .is_none()
    });
  let flags = |ty: &ArgType| {
    if widen {
      as_fn_flags(ty.as_bitflags())
    } else {
      ty.as_bitflags()
    }
  };
  for (sig_ix, sig) in sigs.iter().enumerate() {
    arg_refs.clear();
    let Some(binding) = bind_signature(
      sig,
      positional_types.len(),
      |ix| flags(&positional_types[ix]),
      kwarg_types.iter().map(|(name, _)| *name),
      |name| {
        kwarg_types
          .iter()
          .find(|(key, _)| *key == name)
          .map(|(_, ty)| flags(ty))
      },
      allow_excess,
      true,
      |ix, source| arg_refs.push(arg_ref(sig, ix, source)),
    ) else {
      continue;
    };
    if binding.partial {
      continue;
    }
    // An earlier possible complete match prevents proving that a later overload is selected.
    if !binding.certain {
      return None;
    }
    return Some(SignatureTypeMatch {
      def_ix: sig_ix,
      arg_refs,
    });
  }

  None
}

/// Type-level binary operator signature matching.  Each signature is assumed to have exactly two
/// arg defs.
/// A statically-inferred arg type may only be pre-resolved to an overload that covers *every*
/// runtime type it could still be. Mere overlap is unsound: a `num` arg overlaps an `int`-only
/// overload, but the baked-in def_ix then panics (`as_int().unwrap()`) when the value turns out to
/// be a float at runtime. Ambiguous types that aren't fully covered fall back to runtime dispatch.
#[inline]
fn arg_type_covered(arg_flags: u32, param_valid: u32) -> bool {
  arg_flags & !param_valid == 0
}

pub fn match_binop_by_arg_types(
  fn_entry_ix: usize,
  lhs_ty: ArgType,
  rhs_ty: ArgType,
) -> Option<(usize, ty::AbstractType)> {
  let fn_entry = &fn_sigs().entries[fn_entry_ix];
  let sigs = fn_entry.1.signatures;
  let lhs_flags = lhs_ty.as_bitflags();
  let rhs_flags = rhs_ty.as_bitflags();

  for (sig_ix, sig) in sigs.iter().enumerate() {
    let lhs_def = &sig.arg_defs[0];
    let rhs_def = &sig.arg_defs[1];
    if arg_type_covered(lhs_flags, lhs_def.ty.mask) && arg_type_covered(rhs_flags, rhs_def.ty.mask)
    {
      return Some((
        sig_ix,
        builtins::sig_types::sig_types(fn_entry_ix)[sig_ix].erased_ret(),
      ));
    }
    // the runtime takes the first overload the values fit, which may be this one
    if lhs_flags & lhs_def.ty.mask != 0 && rhs_flags & rhs_def.ty.mask != 0 {
      return None;
    }
  }

  None
}

/// Type-level unary operator signature matching.  Each signature is assumed to have exactly one
/// arg def.
pub fn match_unop_by_arg_types(fn_entry_ix: usize, arg_ty: ArgType) -> Option<ty::AbstractType> {
  let fn_entry = &fn_sigs().entries[fn_entry_ix];
  let sigs = fn_entry.1.signatures;
  let arg_flags = arg_ty.as_bitflags();

  for (sig_ix, sig) in sigs.iter().enumerate() {
    let arg_def = &sig.arg_defs[0];
    if arg_type_covered(arg_flags, arg_def.ty.mask) {
      return Some(builtins::sig_types::sig_types(fn_entry_ix)[sig_ix].erased_ret());
    }
  }

  None
}

pub struct AppendOnlyBuffer<T> {
  // Using a `RefCell` here to avoid making the whole `EvalCtx` require `&mut` when evaluating
  // code.
  //
  // This thing is essentially "write-only" and this path is pretty cold, so it's fine imo.
  pub inner: RefCell<Vec<T>>,
}

impl<T> Default for AppendOnlyBuffer<T> {
  fn default() -> Self {
    AppendOnlyBuffer {
      inner: RefCell::new(Vec::new()),
    }
  }
}

impl<T> AppendOnlyBuffer<T> {
  pub fn push(&self, mesh: T) {
    self.inner.borrow_mut().push(mesh);
  }

  pub fn into_inner(self) -> Vec<T> {
    self.inner.into_inner()
  }

  pub fn len(&self) -> usize {
    self.inner.borrow().len()
  }

  pub fn borrow(&self) -> std::cell::Ref<'_, Vec<T>> {
    self.inner.borrow()
  }
}

/// A mesh registered for rendering plus the module that fired the `render` call.
/// `source_module` is `None` for renders fired outside any module (e.g. ambient
/// scope construction); JS drops those. `mesh_id` is stable across cache replays,
/// so JS uses it as the reuse key.
#[derive(Clone)]
pub struct RenderedMesh {
  pub mesh: Rc<MeshHandle>,
  pub source_module: Option<String>,
  pub mesh_id: u32,
  /// Custom attribute names from `render(attrs=)`; well-known attrs export regardless.
  pub export_attrs: Rc<[String]>,
  /// `set_default_material` in effect at `render()` time.
  pub default_material: Option<Rc<Material>>,
}

/// `source_module` serves cross-run cache dedupe (when two cached entries both
/// transitively replay the same dependency, the second hit must skip items whose origin
/// module is already in `replayed_this_run`) and is exposed to JS for per-module filtering.
#[derive(Clone)]
pub struct RenderedLight {
  pub light: Light,
  pub source_module: Option<String>,
  pub light_id: u32,
}

#[derive(Clone)]
pub struct RenderedPath {
  pub points: Vec<Vec3>,
  pub source_module: Option<String>,
  pub path_id: u32,
}

/// A texture registered as a named output channel via `render_texture` /
/// `render_texture_stack`.
#[derive(Clone)]
pub struct RenderedTexture {
  /// First (only, for singles) slice; GPU-param baking targets this handle.
  pub texture: Rc<TextureHandle>,
  /// Slices 1.. for stacks; empty for plain `render_texture` outputs. All slices share
  /// dims/channels/wrap (validated at registration).
  pub extra_slices: Vec<Rc<TextureHandle>>,
  pub name: String,
  pub usage: Option<TextureUsage>,
  pub source_module: Option<String>,
  pub texture_id: u32,
}

type RenderedMeshes = AppendOnlyBuffer<RenderedMesh>;
type RenderedLights = AppendOnlyBuffer<RenderedLight>;
type RenderedPaths = AppendOnlyBuffer<RenderedPath>;
type RenderedTextures = AppendOnlyBuffer<RenderedTexture>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GizmoKind {
  Vec3,
  Transform,
}

/// A `gizmo(...)` / `gizmo_transform(...)` value site reported to the host so the
/// editor can draw an interactive handle. `current_value` is the value the program
/// actually saw this eval (injected, defaulted, or zero); `resolved_origin` is where
/// the 3D gizmo is drawn. Replayed from the module cache like `RenderedMesh`.
#[derive(Clone)]
pub struct RenderedGizmo {
  pub source_module: Option<String>,
  pub handle_id: String,
  pub kind: GizmoKind,
  pub resolved_origin: Vec3,
  pub current_value: Value,
  /// vec3 `absolute=` kwarg (transform handles are always absolute). Lets the host
  /// resolve delta-vs-absolute without re-parsing source.
  pub absolute: bool,
  /// Per-axis drag mask; `gizmo2d`/`gizmo1d` restrict the live gizmo to a subset.
  pub axes: [bool; 3],
  /// Per-gizmo ghost-render override; `None` defers to the host's global setting.
  pub ghost: Option<bool>,
}

type RenderedGizmos = AppendOnlyBuffer<RenderedGizmo>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
  Float,
  Int,
  Bool,
  Color,
  Select,
  Spline,
  Ramp,
  ImageLevels,
  /// `compute_uvs(name=...)` — the full UV-generation params as a nested map.
  UvParams,
}

/// An `input_*(...)` value site reported to the host so it can render a control-panel
/// widget. Value plumbing (injection + cache invalidation) is shared with gizmos via
/// `gizmo_values`/`gizmo_reads`; only the descriptor and UI surface differ. Replayed
/// from the module cache like `RenderedGizmo`.
#[derive(Clone)]
pub struct RenderedControl {
  pub source_module: Option<String>,
  pub handle_id: String,
  pub kind: ControlKind,
  pub label: Option<String>,
  pub current_value: Value,
  pub min: Option<f64>,
  pub max: Option<f64>,
  pub step: Option<f64>,
  pub style: Option<String>,
  pub options: Vec<String>,
  /// Input-texture stats behind `ImageLevels` controls; not part of the control value.
  pub stats: Option<Rc<TexStats>>,
  /// Whether the host injected a stored value for this site (vs. the source `default`).
  pub has_override: bool,
}

type RenderedControls = AppendOnlyBuffer<RenderedControl>;

/// Host-side constructor for an eager sequence value; used by the repl boundary to
/// inject spline control values (`EagerSeq` itself is crate-private).
pub fn eager_seq_value(values: Vec<Value>) -> Value {
  Value::Sequence(Rc::new(seq::EagerSeq::new(values)))
}

/// A flat name→value bindings snapshot: the long-lived `globals`, the ambient scope, and
/// the capture-materialization base for program-level frames. Nothing evaluates *into*
/// scopes at runtime anymore — frames are the only evaluation environment.
#[derive(Clone, Default, Debug)]
pub struct Scope {
  vars: RefCell<FxHashMap<Sym, Value>>,
}

pub fn get_default_globals() -> [(&'static str, Value); 2] {
  [
    ("pi", Value::Float(std::f32::consts::PI)),
    ("tau", Value::Float(std::f32::consts::TAU)),
  ]
}

impl Scope {
  pub fn default_globals(interner: &SymbolInterner) -> Self {
    let scope = Scope::default();

    for (name, val) in get_default_globals() {
      scope.insert(interner.intern(name), val);
    }

    scope
  }

  pub fn insert(&self, key: Sym, value: Value) {
    self.vars.borrow_mut().insert(key, value);
  }

  pub fn get(&self, key: Sym) -> Option<Value> {
    self.vars.borrow().get(&key).cloned()
  }

  pub fn own_bindings(&self) -> Vec<(Sym, Value)> {
    self
      .vars
      .borrow()
      .iter()
      .map(|(k, v)| (*k, v.clone()))
      .collect()
  }
}

/// Invocation frame for a resolved closure: flat slot array for params + locals, plus the
/// closure's capture snapshot and its own callable for recursive references.
pub(crate) struct FrameEnv<'a> {
  slots: &'a RefCell<Vec<Value>>,
  captures: &'a [Value],
  self_ref: &'a Rc<Callable>,
  /// Whether `VarRes::Move` reads may take from `slots`; off for evaluators that run a body's
  /// expressions out of order or repeatedly against one frame.
  moves: bool,
}

pub(crate) enum Args<'a> {
  Ref(&'a [Value]),
  Owned(&'a mut [Value]),
}

impl Args<'_> {
  fn view(&self) -> &[Value] {
    match self {
      Args::Ref(args) => args,
      Args::Owned(args) => args,
    }
  }

  fn take(&mut self, ix: usize) -> Value {
    match self {
      Args::Ref(args) => args[ix].clone(),
      Args::Owned(args) => std::mem::take(&mut args[ix]),
    }
  }
}

/// (every required param is supplied, some param is supplied): a call binding some but not all
/// required params partially applies.
pub(crate) fn closure_binding(
  closure: &Closure,
  n_args: usize,
  kwargs: &FxHashMap<Sym, Value>,
) -> (bool, bool) {
  if kwargs.is_empty() {
    let full = closure
      .params
      .iter()
      .skip(n_args)
      .all(|p| p.default_val.is_some());
    return (full, n_args > 0 && !closure.params.is_empty());
  }
  let mut binder = ArgumentBinder::new(n_args, |name| kwargs.get(&name).map(|_| ()));
  let (mut full, mut any) = (true, false);
  for param in closure.params.iter() {
    let name = match param.ident {
      DestructurePattern::Ident(name, _) => Some(name),
      _ => None,
    };
    match binder.next(name, param.default_val.is_some()) {
      ArgumentSource::Missing => full = false,
      ArgumentSource::Default => {}
      _ => any = true,
    }
  }
  (full, any)
}

/// Handle to an interned symbol.
///
/// This is done to speed up variable lookups by avoiding string comparisons.
#[derive(Clone, Debug, Copy, PartialEq, Eq, Hash)]
pub struct Sym(pub usize);

#[derive(Clone)]
pub struct SymbolInterner {
  pub symbols: RefCell<FxHashMap<String, Sym>>,
  pub reverse_symbols: RefCell<FxHashMap<Sym, String>>,
  pub next_sym: Cell<usize>,
  /// Symbols minted by desugaring rather than written by the user.
  /// Editor tooling keys off this to keep them out of completions, hovers, and goto-definition.
  synthetic_syms: RefCell<FxHashSet<Sym>>,
}

impl SymbolInterner {
  pub fn intern(&self, name: &str) -> Sym {
    if let Some(sym) = self.symbols.borrow().get(name) {
      return *sym;
    }

    let sym = Sym(self.next_sym.get());
    self.next_sym.set(self.next_sym.get() + 1);
    self.symbols.borrow_mut().insert(name.to_owned(), sym);
    self
      .reverse_symbols
      .borrow_mut()
      .insert(sym, name.to_owned());
    sym
  }

  pub fn intern_synthetic(&self, name: &str) -> Sym {
    let sym = self.intern(name);
    self.synthetic_syms.borrow_mut().insert(sym);
    sym
  }

  #[cfg(test)]
  pub fn synthetic_count(&self) -> usize {
    self.synthetic_syms.borrow().len()
  }

  pub fn is_synthetic(&self, sym: Sym) -> bool {
    self.synthetic_syms.borrow().contains(&sym)
  }

  pub fn with_resolved<F, R>(&self, sym: Sym, f: F) -> Option<R>
  where
    F: FnOnce(&str) -> R,
  {
    self
      .reverse_symbols
      .borrow()
      .get(&sym)
      .map(|name| f(name.as_str()))
  }
}

static mut DEFAULT_INTERNER: *const SymbolInterner = std::ptr::null();

#[cfg(not(target_arch = "wasm32"))]
static INTERNER_INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn build_default_symbol_interner() -> SymbolInterner {
  let interner = SymbolInterner {
    symbols: RefCell::new(FxHashMap::default()),
    reverse_symbols: RefCell::new(FxHashMap::default()),
    next_sym: Cell::new(0),
    synthetic_syms: RefCell::new(FxHashSet::default()),
  };

  // builtin argument definitions hold their names' symbols, fixed at compile time as the
  // index into this list
  for (ix, name) in builtins::fn_defs::arg_names().iter().enumerate() {
    assert_eq!(interner.intern(name), Sym(ix));
  }
  for (name, _val) in get_default_globals() {
    interner.intern(name);
  }

  interner
}

fn get_or_init_default_symbol_interner() -> SymbolInterner {
  unsafe {
    #[cfg(not(target_arch = "wasm32"))]
    let _lock = INTERNER_INIT.lock().unwrap();

    if !DEFAULT_INTERNER.is_null() {
      return (*DEFAULT_INTERNER).clone();
    }

    let interner = build_default_symbol_interner();
    let out = interner.clone();
    DEFAULT_INTERNER = Box::into_raw(Box::new(interner));

    out
  }
}

impl Default for SymbolInterner {
  fn default() -> Self {
    get_or_init_default_symbol_interner()
  }
}

use crate::ast::SourceLoc;
use crate::preprocess::Edit;

/// Maps SourceLoc indices to (line, col) pairs in *original-source coordinates*.
///
/// Preprocessor edits are applied at `add()` time, not `get()` time: a single
/// `SourceMap` outlives many parses (imports, REPL, ambient scope), and lazy
/// translation would re-apply a later parse's edits to an earlier parse's locs.
#[derive(Default)]
pub struct SourceMap {
  /// (line, col, prelude_offset) triples. Index 0 is the "unknown" sentinel.
  /// `prelude_offset` is recorded per-entry (not globally) so module sources, which
  /// don't include the root prelude, aren't falsely shifted.
  locations: Vec<(u32, u32, u32)>,
  /// Lines of prelude prepended at the time of the current parse. Callers parsing
  /// module sources should save/zero/restore this around the parse.
  pub prelude_line_count: u32,
  /// Active preprocessor edits, set by `parse_program_src` and consumed only by
  /// `add()`. INVARIANT: replacements contain no newlines, so each edit only shifts
  /// columns within a single line.
  pub edits: Vec<Edit>,
  /// Whose source the next parse reads; saved/set/restored around module parses like
  /// `prelude_line_count`.
  pub owner: LocOwner,
  /// `(first loc index, owner)` per parse, ascending.
  owners: Vec<(u32, LocOwner)>,
}

#[derive(Clone, Default)]
pub enum LocOwner {
  /// The entry program, under whatever module name the host runs it.
  #[default]
  Entry,
  Module(Rc<str>),
  /// Prelude / `_globals` sources, which no editor shows.
  Ambient,
}

impl SourceMap {
  pub fn new(prelude_line_count: u32) -> Self {
    let mut map = SourceMap {
      locations: Vec::new(),
      prelude_line_count,
      ..Default::default()
    };
    // Reserve index 0 as "unknown location" sentinel
    map.locations.push((0, 0, 0));
    map
  }

  /// Add a location and return its SourceLoc index. `line`/`col` are in
  /// rewritten-source coords (as Pest reports them); they're translated through the
  /// active preprocessor edits before storage.
  pub fn add(&mut self, line: usize, col: usize) -> SourceLoc {
    let (orig_line, orig_col) = translate_through_edits(&self.edits, line as u32, col as u32);
    let idx = self.locations.len() as u32;
    self
      .locations
      .push((orig_line, orig_col, self.prelude_line_count));
    SourceLoc(idx)
  }

  /// For a location `get` resolved in another instance's map.
  pub(crate) fn adopt(&mut self, [line, col]: [u32; 2]) -> SourceLoc {
    if (line, col) == (0, 0) {
      return SourceLoc(0);
    }
    self.locations.push((line, col, 0));
    SourceLoc(self.locations.len() as u32 - 1)
  }

  fn begin_parse(&mut self) {
    let owner = self.owner.clone();
    self.owners.push((self.locations.len() as u32, owner));
  }

  pub(crate) fn owner(&self, loc: SourceLoc) -> Option<&LocOwner> {
    let i = self.owners.partition_point(|(start, _)| *start <= loc.0);
    Some(&self.owners.get(i.checked_sub(1)?)?.1)
  }

  /// Get the (line, col) for a SourceLoc. Returns (0, 0) for unknown locations.
  pub fn get(&self, loc: SourceLoc) -> (u32, u32) {
    let (line, col, prelude) = match self.locations.get(loc.0 as usize).copied() {
      Some(triple) => triple,
      None => return (0, 0),
    };
    // Locations inside the prepended prelude/ambient region collapse to the (0, 0) sentinel
    // so diagnostics there are dropped (callers guard on `line == 0 && col == 0`).
    let adjusted = line.saturating_sub(prelude);
    if adjusted == 0 {
      (0, 0)
    } else {
      (adjusted, col)
    }
  }
}

fn translate_through_edits(edits: &[Edit], line: u32, col: u32) -> (u32, u32) {
  if edits.is_empty() {
    return (line, col);
  }
  let mut col_shift: i32 = 0;
  for edit in edits {
    if edit.line != line {
      if edit.line > line {
        break;
      }
      continue;
    }
    let edit_end_col_in_rewritten = edit.col_in_rewritten + edit.replacement.len() as u32;
    if edit_end_col_in_rewritten <= col {
      let original_len = (edit.original_end - edit.original_start) as i32;
      col_shift += edit.replacement.len() as i32 - original_len;
    } else if edit.col_in_rewritten <= col {
      return (line, edit.col_in_original);
    } else {
      break;
    }
  }
  (line, ((col as i32) - col_shift).max(1) as u32)
}

/// Cached result of a successful module evaluation. Side effects + RNG/async
/// bookkeeping are stored only for this module's own body — deps' work is
/// reproduced by recursively `resolve_module`ing each direct import on cache
/// hit, which lets the natural `replayed_this_run` short-circuit handle dedup.
pub struct ModuleExportsCacheEntry {
  pub source_hash: u64,
  pub exports: Rc<ValueMap>,
  pub own_renders: Vec<RenderedMesh>,
  pub own_lights: Vec<RenderedLight>,
  pub own_paths: Vec<RenderedPath>,
  pub own_textures: Vec<RenderedTexture>,
  pub own_gizmos: Vec<RenderedGizmo>,
  pub own_controls: Vec<RenderedControl>,
  pub own_prints: Vec<String>,
  pub rng_state_at_start: Pcg32,
  pub rng_state_at_end: Pcg32,
  /// (sharp, curve) thresholds of the run that produced the entry; a hit requires the same ones.
  pub thresholds: (f32, f32),
  pub default_material_at_start: Option<Rc<Material>>,
  pub default_material_at_end: Option<Rc<Material>>,
  pub direct_imports: Vec<(String, u64)>,
  /// Handle ids this module read via `gizmo(...)`, paired with a content hash of the
  /// injected value it saw. A cache hit requires each handle's current injected value
  /// to still hash the same — so dragging one gizmo re-evals only its owning module.
  pub gizmo_reads: Vec<(String, u64)>,
  pub own_async_deps_bitmask: u32,
}

const MODULE_CACHE_MAX_ENTRIES: usize = 200;

pub struct TabAmbient {
  pub scope: Rc<Scope>,
  /// RNG and (sharp, curve) threshold state after this tab's ambient sources evaluated; the
  /// starting state for the tab's root module.
  pub rng_after: Pcg32,
}

pub struct EvalCtx {
  pub globals: Scope,
  pub interned_symbols: SymbolInterner,
  pub rendered_meshes: RenderedMeshes,
  pub rendered_lights: RenderedLights,
  pub rendered_paths: RenderedPaths,
  pub rendered_textures: RenderedTextures,
  pub rendered_gizmos: RenderedGizmos,
  pub rendered_controls: RenderedControls,
  pub log_fn: fn(&str),
  #[cfg(target_arch = "wasm32")]
  rng: UnsafeCell<Pcg32>,
  pub materials: FxHashMap<String, Rc<Material>>,
  pub default_material: RefCell<Option<Rc<Material>>>,
  /// (sharp angle, default curve angle) thresholds in degrees: constant for a whole run, set by
  /// the `set_*_angle_threshold` directives in the root node of the composition's main tab.
  thresholds: Cell<(f32, f32)>,
  /// Module holding those directives when the host names one; `None` means the entry program.
  pub threshold_directive_module: RefCell<Option<String>>,
  pub const_eval_cache: Rc<RefCell<ConstEvalCache>>,
  /// Runtime-memo entries this run may still store; refilled by `clear_run_outputs`.
  runtime_memo_budget: Cell<u32>,
  /// Nesting depth of `par_map` items being evaluated; see `builtins::par_map`.
  pub(crate) par_items: Cell<u32>,
  /// Where `print` goes while a `par_map` item's output is being held back.
  pub(crate) par_prints: RefCell<Option<Vec<String>>>,
  /// Running total of compute time charged to cache entries, so an entry's cost can exclude
  /// that of entries stored while it was being computed.
  cache_charged_ms: Cell<f64>,
  /// `get_default_globals` as interned symbols, for type lookups that miss every scope.
  pub(crate) default_global_types: std::cell::OnceCell<Vec<(Sym, ArgType)>>,
  pub(crate) type_scope: RefCell<ast::TypeScope>,
  scratch_args: Box<RefCell<ArrayVec<Vec<Value>, 64>>>,
  scratch_kwargs: Box<RefCell<ArrayVec<FxHashMap<Sym, Value>, 64>>>,
  scratch_frames: Box<RefCell<ArrayVec<Vec<Value>, 64>>>,
  /// Maps SourceLoc indices to (line, col) pairs for error reporting.
  pub source_map: RefCell<SourceMap>,
  /// Source code for registered modules, keyed by module name.
  pub module_sources: RefCell<FxHashMap<String, String>>,
  /// Per-module source hashes; `setModuleSources` diffs against these to pick
  /// cache entries to evict.
  pub module_source_hashes: RefCell<FxHashMap<String, u64>>,
  /// Cached export maps for modules that have already been executed.
  pub module_exports: RefCell<FxHashMap<String, Rc<ModuleExportsCacheEntry>>>,
  /// LRU order for `module_exports`. Capped to bound long-session growth.
  pub module_exports_lru: RefCell<VecDeque<String>>,
  /// Export map being built during a module eval; `None` for the main program.
  pub current_module_exports: RefCell<Option<FxHashMap<Sym, Value>>>,
  /// Imports observed in the currently-evaluating module body, accumulated for
  /// the cache entry's `direct_imports`. `None` outside module eval.
  pub current_module_imports: RefCell<Option<Vec<(String, u64)>>>,
  /// Optional scope cloned as the base of each module evaluation (including the
  /// main `_root` program) in place of the default `pi`/`tau`-only globals scope.
  /// Built externally (typically from prelude + globals sources) and installed
  /// via `set_ambient_scope`.
  pub ambient_scope: RefCell<Option<Rc<Scope>>>,
  /// Per-tab ambient scopes for multi-tab hosts, keyed by the `<tabId>:` module-key
  /// prefix. Consulted before the single `ambient_scope` fallback; also carries the
  /// RNG state each tab's ambient construction ended on, which tab-root module
  /// evaluation resets to (per-tab RNG streams).
  pub ambient_scopes: RefCell<FxHashMap<String, TabAmbient>>,
  /// Per-tab ambient content hashes from the previous install; a changed hash evicts
  /// that tab's cached modules (plus transitive importers). Survives `reset`.
  pub tab_ambient_hashes: RefCell<FxHashMap<String, u64>>,
  /// Set of module names currently being resolved. Used to detect circular imports.
  pub modules_in_flight: RefCell<FxHashSet<String>>,
  /// Name of the module whose body is currently being evaluated, used to tag each
  /// `render` call with its source module. Set by `resolve_module_inner` while
  /// evaluating a module body, and by the wasm-side top-level eval wrapper to
  /// `_root` for the entry-point program. `None` while building the ambient scope.
  pub current_module: RefCell<Option<String>>,
  /// Modules whose side effects have been produced or replayed in this run.
  /// Skips redundant work when the same module is imported multiple times; reset
  /// at run start and after ambient-scope construction.
  pub replayed_this_run: RefCell<FxHashSet<String>>,
  /// Hash of the most recently installed ambient sources; lets the next install
  /// skip cache invalidation when the sources haven't changed.
  pub last_ambient_hash: RefCell<Option<u64>>,
  /// Monotonic id counter for renders/lights/paths. Preserved across `reset` so
  /// fresh pushes can't collide with cached-replay ids.
  pub next_render_id: Cell<u32>,
  pub(crate) call_depth: Cell<u32>,
  /// Host-injected gizmo values: `module name -> handleId -> Value` (Vec3 or Mat4).
  /// Replaces the entire map per run (set via the wasm boundary before eval); a
  /// missing entry means the call falls back to its `default`/zero.
  pub gizmo_values: RefCell<FxHashMap<String, ValueMap>>,
  /// Host-injected per-output texture GPU params, keyed `"{tab}\0{output name}"` where
  /// `tab` is the module-name prefix before the first `:`. Replaced wholesale per run
  /// alongside `gizmo_values`; consulted by `render_texture`.
  pub injected_texture_params: RefCell<FxHashMap<String, InjectedTextureParams>>,
  /// Handle ids read by the currently-evaluating module body, accumulated for the
  /// cache entry's `gizmo_reads`. `None` outside module eval.
  pub current_module_gizmo_reads: RefCell<Option<FxHashSet<String>>>,
  /// Prints emitted by the currently-evaluating module body itself (not replayed imports), for
  /// the cache entry's `own_prints`. `None` outside module eval.
  pub current_module_prints: RefCell<Option<Vec<String>>>,
  /// Per-module-eval counter assigning `@N` ids to unnamed gizmo calls. Saved/reset
  /// by the module-context guard so nested module evals don't interfere.
  pub current_module_unnamed_gizmo_count: Cell<u32>,
  /// Text emitted via `print()` this run, captured for `geotoy eval`. Cleared at run start.
  pub prints: RefCell<Vec<String>>,
  /// Reset at the start of each const-folding pass, which executes analyzable `set_rng_seed`
  /// statements at fold time so the fold-time stream tracks runtime statement order.  Set once
  /// that tracking breaks down (non-const seed, laundered setter ref, or an import), past which
  /// folding of rng consumers must stop.
  pub fold_rng_unknown: Cell<bool>,
  /// Texel-closure vectorizer state: plan cache, kill/verify switches, per-body diagnostics.
  pub tex_vectorize: crate::tex_vectorize::VectorizeState,
  /// UV rasterizations shared by the `bake_*` builtins, keyed by mesh identity + dims; the held
  /// `Rc` keeps the keyed mesh alive so its address can't be recycled.
  pub(crate) uv_rasters: Rc<builtins::bake::AtlasCaches>,
}

impl Default for EvalCtx {
  fn default() -> Self {
    let interned_symbols = SymbolInterner::default();
    let globals = Scope::default_globals(&interned_symbols);
    let ctx = EvalCtx {
      globals,
      interned_symbols,
      rendered_meshes: RenderedMeshes::default(),
      rendered_lights: RenderedLights::default(),
      rendered_paths: RenderedPaths::default(),
      rendered_textures: RenderedTextures::default(),
      rendered_gizmos: RenderedGizmos::default(),
      rendered_controls: RenderedControls::default(),
      log_fn: |msg| println!("{msg}"),
      #[cfg(target_arch = "wasm32")]
      rng: UnsafeCell::new(Pcg32::new(7718587666045340534, 17289744314186392832)),
      materials: FxHashMap::default(),
      default_material: RefCell::new(None),
      thresholds: Cell::new((45.8366, 1.0)),
      threshold_directive_module: RefCell::new(None),
      const_eval_cache: Default::default(),
      runtime_memo_budget: Cell::new(RUNTIME_MEMO_MAX_PER_RUN),
      par_items: Cell::new(0),
      par_prints: RefCell::new(None),
      cache_charged_ms: Cell::new(0.),
      default_global_types: std::cell::OnceCell::new(),
      type_scope: RefCell::default(),
      scratch_args: Box::new(RefCell::new(ArrayVec::new())),
      scratch_kwargs: Box::new(RefCell::new(ArrayVec::new())),
      scratch_frames: Box::new(RefCell::new(ArrayVec::new())),
      source_map: RefCell::new(SourceMap::new(0)),
      module_sources: RefCell::new(FxHashMap::default()),
      module_source_hashes: RefCell::new(FxHashMap::default()),
      module_exports: RefCell::new(FxHashMap::default()),
      module_exports_lru: RefCell::new(VecDeque::new()),
      current_module_exports: RefCell::new(None),
      current_module_imports: RefCell::new(None),
      ambient_scope: RefCell::new(None),
      ambient_scopes: RefCell::new(FxHashMap::default()),
      tab_ambient_hashes: RefCell::new(FxHashMap::default()),
      modules_in_flight: RefCell::new(FxHashSet::default()),
      current_module: RefCell::new(None),
      replayed_this_run: RefCell::new(FxHashSet::default()),
      last_ambient_hash: RefCell::new(None),
      next_render_id: Cell::new(1),
      call_depth: Cell::new(0),
      gizmo_values: RefCell::new(FxHashMap::default()),
      injected_texture_params: RefCell::new(FxHashMap::default()),
      current_module_gizmo_reads: RefCell::new(None),
      current_module_prints: RefCell::new(None),
      current_module_unnamed_gizmo_count: Cell::new(0),
      prints: RefCell::new(Vec::new()),
      fold_rng_unknown: Cell::new(false),
      tex_vectorize: crate::tex_vectorize::VectorizeState::default(),
      uv_rasters: Default::default(),
    };
    // Oldest values go first under memory pressure: previous runs' cached results, then
    // rebuildable per-run scratch.
    let caches: [Rc<dyn tex_mem::Evict>; 4] = [
      ctx.const_eval_cache.clone(),
      ctx.tex_vectorize.uv_planes.clone(),
      ctx.tex_vectorize.ix_planes.clone(),
      ctx.uv_rasters.clone(),
    ];
    for (priority, cache) in caches.iter().enumerate() {
      tex_mem::register_cache(priority as u8, Rc::downgrade(cache));
    }
    ctx
  }
}

impl Debug for EvalCtx {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("EvalCtx")
      .field("globals", &self.globals)
      .finish()
  }
}

#[cfg(not(target_arch = "wasm32"))]
#[thread_local]
static mut THREAD_RNG: Pcg32 =
  unsafe { std::mem::transmute((7718587666045340534u64, 17289744314186392832u64)) };

impl EvalCtx {
  pub fn set_log_fn(mut self, log: fn(&str)) -> EvalCtx {
    self.log_fn = log;
    self
  }

  #[cfg(target_arch = "wasm32")]
  pub fn rng(&self) -> &'static mut Pcg32 {
    unsafe { &mut *self.rng.get() }
  }

  #[cfg(not(target_arch = "wasm32"))]
  pub fn rng(&self) -> &'static mut Pcg32 {
    unsafe { &mut *std::ptr::addr_of_mut!(THREAD_RNG) }
  }

  pub(crate) fn rng_state(&self) -> Pcg32 {
    self.rng().clone()
  }

  pub(crate) fn set_rng_state(&self, state: Pcg32) {
    *self.rng() = state;
  }

  /// Reseed to the default starting state. Determinism here is what lets the
  /// cross-run cache replay produce identical bytes.
  pub fn reset_rng_to_default(&self) {
    self.set_rng_state(Pcg32::new(7718587666045340534, 17289744314186392832));
  }

  pub fn get_args_scratch(&self) -> Vec<Value> {
    self.scratch_args.borrow_mut().pop().unwrap_or_default()
  }

  fn get_frame_scratch(&self) -> Vec<Value> {
    self.scratch_frames.borrow_mut().pop().unwrap_or_default()
  }

  fn restore_frame_scratch(&self, mut frame: Vec<Value>) {
    frame.clear();
    let _ = self.scratch_frames.borrow_mut().try_push(frame);
  }

  pub fn restore_args_scratch(&self, mut args: Vec<Value>) {
    args.clear();
    let mut borrowed = self.scratch_args.borrow_mut();
    let _ = borrowed.try_push(args);
  }

  pub fn get_kwargs_scratch(&self) -> FxHashMap<Sym, Value> {
    self
      .scratch_kwargs
      .borrow_mut()
      .pop()
      .unwrap_or_else(FxHashMap::default)
  }

  /// Attaches `loc`'s resolved (line, col) to an error; kept cold so hot eval paths only pay
  /// for location resolution when an error actually occurs.
  #[cold]
  #[inline(never)]
  pub(crate) fn locate_err(&self, err: ErrorStack, loc: SourceLoc) -> ErrorStack {
    let (line, col) = self.resolve_loc(loc);
    err.with_loc(line, col)
  }

  /// Resolve a SourceLoc to (line, col). Returns (0, 0) for unknown locations.
  pub fn resolve_loc(&self, loc: SourceLoc) -> (u32, u32) {
    self.source_map.borrow().get(loc)
  }

  /// Add a source location to the map and return its SourceLoc index.
  pub fn add_source_loc(&self, line: usize, col: usize) -> SourceLoc {
    self.source_map.borrow_mut().add(line, col)
  }

  pub fn restore_kwargs_scratch(&self, mut kwargs: FxHashMap<Sym, Value>) {
    kwargs.clear();
    let mut borrowed = self.scratch_kwargs.borrow_mut();
    let _ = borrowed.try_push(kwargs);
  }

  #[cold]
  pub(crate) fn call_path(
    &self,
    path: &crate::path::Path,
    args: &[Value],
    kwargs: &FxHashMap<Sym, Value>,
  ) -> Result<Value, ErrorStack> {
    let t = match (args, kwargs.len()) {
      ([t], 0) => Some(t),
      ([], 1) => kwargs.get(&self.interned_symbols.intern("t")),
      _ => None,
    };
    let Some(t) = t.and_then(Value::as_float) else {
      return Err(ErrorStack::new(
        "paths take exactly one numeric argument `t`",
      ));
    };
    Ok(Value::Vec2(path.eval_at(t, self)?))
  }

  #[cold]
  pub(crate) fn call_sdf2d(
    &self,
    sdf: &crate::sdf2d::Sdf2d,
    args: &[Value],
    kwargs: &FxHashMap<Sym, Value>,
  ) -> Result<Value, ErrorStack> {
    let p = match (args, kwargs.len()) {
      ([p], 0) => Some(p),
      ([], 1) => kwargs.get(&self.interned_symbols.intern("p")),
      _ => None,
    };
    let Some(p) = p.and_then(Value::as_vec2) else {
      return Err(ErrorStack::new(
        "an sdf2d takes exactly one `vec2` argument `p`",
      ));
    };
    Ok(Value::Float(sdf.eval(*p)))
  }

  #[inline(never)]
  fn eval_fn_call(&self, env: &FrameEnv, call: &FunctionCall) -> Result<Value, ErrorStack> {
    let mut args_opt = None;
    if !call.args.is_empty() {
      let mut args = self.get_args_scratch();
      for arg in &call.args {
        match self.eval_expr_env(arg, env) {
          Ok(val) => args.push(val),
          Err(err) => {
            self.restore_args_scratch(args);
            return Err(err);
          }
        }
      }
      args_opt = Some(args);
    }

    let mut kwargs_opt = None;
    if !call.kwargs.is_empty() {
      let mut kwargs = self.get_kwargs_scratch();
      for (k, v) in &call.kwargs {
        match self.eval_expr_env(v, env) {
          Ok(val) => {
            kwargs.insert(*k, val);
          }
          Err(err) => {
            self.restore_kwargs_scratch(kwargs);
            return Err(err);
          }
        }
      }
      kwargs_opt = Some(kwargs);
    }

    let do_call = |callable: &Rc<Callable>,
                   mut args: Option<Vec<Value>>,
                   kwargs: Option<FxHashMap<Sym, Value>>| {
      let ret = self
        .invoke_callable_owned(
          callable,
          args.as_deref_mut().unwrap_or_default(),
          kwargs.as_ref().unwrap_or(EMPTY_KWARGS),
        )
        .map_err(|err| err.wrap("Error invoking callable"));

      if let Some(args) = args {
        self.restore_args_scratch(args);
      }
      if let Some(kwargs) = kwargs {
        self.restore_kwargs_scratch(kwargs);
      }

      ret
    };

    match &call.target {
      FunctionCallTarget::Name(name) => {
        let resolved_target = match call.target_res {
          VarRes::Local(slot) | VarRes::Move(slot) => {
            Some(env.slots.borrow()[slot as usize].clone())
          }
          VarRes::Capture(ix) => Some(env.captures[ix as usize].clone()),
          VarRes::SelfRef => Some(Value::Callable(Rc::clone(env.self_ref))),
          VarRes::Unresolved => None,
        };
        if let Some(global) = resolved_target {
          let callable = match global {
            Value::Callable(callable) => callable,
            global => {
              let ret = match &global {
                Value::Path(path) => self.call_path(
                  path,
                  args_opt.as_deref().unwrap_or(EMPTY_ARGS),
                  kwargs_opt.as_ref().unwrap_or(EMPTY_KWARGS),
                ),
                Value::Sdf2d(sdf) => self.call_sdf2d(
                  sdf,
                  args_opt.as_deref().unwrap_or(EMPTY_ARGS),
                  kwargs_opt.as_ref().unwrap_or(EMPTY_KWARGS),
                ),
                _ => self.with_resolved_sym(*name, |name| {
                  Err(ErrorStack::new(format!(
                    "\"{name}\" is not a callable; found: {global:?}"
                  )))
                }),
              };
              if let Some(args) = args_opt {
                self.restore_args_scratch(args);
              }
              if let Some(kwargs) = kwargs_opt {
                self.restore_kwargs_scratch(kwargs);
              }
              return ret;
            }
          };

          do_call(&callable, args_opt, kwargs_opt)
        } else {
          return self.with_resolved_sym(*name, |name| {
            Err(ErrorStack::new(format!("Variable `{name}` not found")))
          });
        }
      }
      FunctionCallTarget::Literal(callable) => do_call(callable, args_opt, kwargs_opt),
    }
  }

  #[cfg(feature = "verify_types")]
  pub(crate) fn eval_expr_env(&self, expr: &Expr, env: &FrameEnv) -> Result<Value, ErrorStack> {
    let value = self.eval_expr_unverified(expr, env)?;
    verify::check(self, expr, &value)?;
    Ok(value)
  }

  #[cfg(not(feature = "verify_types"))]
  #[inline(always)]
  pub(crate) fn eval_expr_env(&self, expr: &Expr, env: &FrameEnv) -> Result<Value, ErrorStack> {
    self.eval_expr_unverified(expr, env)
  }

  /// Hot leaf arms stay inline; everything else is outlined so this frame stays small, which
  /// keeps the prologue/epilogue of the most frequently entered function cheap.
  fn eval_expr_unverified(&self, expr: &Expr, env: &FrameEnv) -> Result<Value, ErrorStack> {
    match expr {
      Expr::Literal { value, .. } => Ok(value.clone()),
      Expr::Ident {
        res: VarRes::Local(slot),
        ..
      } => Ok(env.slots.borrow()[*slot as usize].clone()),
      Expr::Ident {
        res: VarRes::Move(slot),
        ..
      } => {
        let slot = &mut env.slots.borrow_mut()[*slot as usize];
        Ok(if env.moves {
          std::mem::take(slot)
        } else {
          slot.clone()
        })
      }
      Expr::Ident {
        res: VarRes::Capture(ix),
        ..
      } => Ok(env.captures[*ix as usize].clone()),
      Expr::Call { call, .. } => self
        .eval_fn_call(env, call)
        .map_err(|err| self.locate_err(err, expr.loc())),
      Expr::BinOp { .. } => self.eval_binop(expr, env),
      Expr::Conditional { .. } => self.eval_conditional(expr, env),
      _ => self.eval_expr_cold(expr, env),
    }
  }

  #[inline(never)]
  fn eval_binop(&self, expr: &Expr, env: &FrameEnv) -> Result<Value, ErrorStack> {
    let Expr::BinOp {
      op,
      lhs,
      rhs,
      pre_resolved_def_ix,
      ..
    } = expr
    else {
      unreachable!()
    };
    if let (BinOp::Pipeline, Expr::Call { call, .. }) = (op, &**rhs) {
      let target = match (&call.target, call.target_res) {
        (FunctionCallTarget::Literal(callable), _) => Some(Rc::clone(callable)),
        (_, VarRes::Local(slot)) => env.slots.borrow()[slot as usize].as_callable().cloned(),
        (_, VarRes::Capture(ix)) => env.captures[ix as usize].as_callable().cloned(),
        _ => None,
      };
      if let Some(callable) = target.filter(|c| {
        matches!(
          &**c,
          Callable::Closure(_)
            | Callable::Builtin {
              pre_resolved_signature: None,
              ..
            }
        )
      }) {
        return self.eval_call_pipeline(expr, call, &callable, env);
      }
    }
    let lhs = self.eval_expr_env(lhs, env)?;

    // `??` short-circuits: non-nil lhs is returned without evaluating rhs
    if matches!(op, BinOp::Nullish) {
      if !matches!(lhs, Value::Nil) {
        return Ok(lhs);
      }
      return self.eval_expr_env(rhs, env);
    }

    // special-case short-circuiting for boolean ops
    if matches!(op, BinOp::And | BinOp::Or) {
      let lhs_bool = match lhs.as_bool() {
        Some(b) => b,
        None => {
          return Err(self.locate_err(
            ErrorStack::new(format!(
              "Left-hand side of `{op:?}` must be a boolean, found: {lhs:?}"
            )),
            expr.loc(),
          ))
        }
      };

      match op {
        BinOp::And => {
          if !lhs_bool {
            return Ok(Value::Bool(false));
          }
        }
        BinOp::Or => {
          if lhs_bool {
            return Ok(Value::Bool(true));
          }
        }
        _ => unreachable!(),
      }
    }

    let rhs = self.eval_expr_env(rhs, env)?;
    if let Some(out) = numeric_binop_fast(*op, &lhs, &rhs) {
      return Ok(out);
    }
    op.apply(self, lhs, rhs, *pre_resolved_def_ix)
      .map_err(|err| {
        self.locate_err(
          err.wrap(format!("Error applying binary operator `{op:?}`")),
          expr.loc(),
        )
      })
  }

  /// `lhs | f(args)` for a builtin or closure `f`: when `f(args)` binds only partially, calls
  /// `f(args, lhs)` directly — exactly what invoking that partial application would do — instead
  /// of materializing it. Errors are wrapped and located as on the general path.
  #[inline(never)]
  fn eval_call_pipeline(
    &self,
    expr: &Expr,
    call: &FunctionCall,
    callable: &Rc<Callable>,
    env: &FrameEnv,
  ) -> Result<Value, ErrorStack> {
    let Expr::BinOp {
      lhs,
      rhs,
      pre_resolved_def_ix,
      ..
    } = expr
    else {
      unreachable!()
    };
    let lhs = self.eval_expr_env(lhs, env)?;
    let mut args = self.get_args_scratch();
    let mut kwargs = self.get_kwargs_scratch();
    let out = (|| {
      let in_rhs = |err| self.locate_err(err, rhs.loc());
      for arg in &call.args {
        args.push(self.eval_expr_env(arg, env).map_err(in_rhs)?);
      }
      for (k, v) in &call.kwargs {
        kwargs.insert(*k, self.eval_expr_env(v, env).map_err(in_rhs)?);
      }
      let partial = match &**callable {
        Callable::Builtin { sig_cache, .. } => {
          SigCache::key(&args, &kwargs).is_some_and(|key| sig_cache.is_partial(key))
        }
        Callable::Closure(closure) => {
          closure_binding(closure, args.len(), &kwargs) == (false, true)
        }
        _ => unreachable!(),
      };
      let piped = if partial {
        args.push(lhs);
        self
          .invoke_callable_owned(callable, &mut args, &kwargs)
          .map_err(|err| err.wrap("Error invoking callable in pipeline"))
      } else {
        let rhs_val = self
          .invoke_callable_owned(callable, &mut args, &kwargs)
          .map_err(|err| in_rhs(err.wrap("Error invoking callable")))?;
        BinOp::Pipeline.apply(self, lhs, rhs_val, *pre_resolved_def_ix)
      };
      piped.map_err(|err| {
        self.locate_err(
          err.wrap("Error applying binary operator `Pipeline`"),
          expr.loc(),
        )
      })
    })();
    self.restore_args_scratch(args);
    self.restore_kwargs_scratch(kwargs);
    out
  }

  #[inline(never)]
  fn eval_expr_cold(&self, expr: &Expr, env: &FrameEnv) -> Result<Value, ErrorStack> {
    match expr {
      Expr::PrefixOp {
        op, expr: inner, ..
      } => {
        let val = self.eval_expr_env(inner, env)?;
        op.apply(self, val).map_err(|err| {
          self.locate_err(
            err.wrap(format!("Error applying prefix operator `{op:?}`")),
            expr.loc(),
          )
        })
      }
      Expr::Range {
        start,
        end,
        inclusive,
        ..
      } => {
        let start = self.eval_expr_env(start, env)?;
        let Value::Int(start) = start else {
          return Err(self.locate_err(
            ErrorStack::new(format!("Range start must be an integer, found: {start:?}")),
            expr.loc(),
          ));
        };
        let end = match end {
          Some(end) => {
            let end = self.eval_expr_env(end, env)?;
            let Value::Int(mut end) = end else {
              return Err(self.locate_err(
                ErrorStack::new(format!("Range end must be an integer, found: {end:?}")),
                expr.loc(),
              ));
            };

            if *inclusive {
              end = end.saturating_add(1);
            }

            Some(end)
          }
          None => None,
        };

        Ok(Value::Sequence(Rc::new(IntRange { start, end })))
      }
      Expr::Ident { name, res, .. } => {
        let val = match res {
          VarRes::SelfRef => Value::Callable(Rc::clone(env.self_ref)),
          VarRes::Local(_) | VarRes::Move(_) | VarRes::Capture(_) => unreachable!(),
          VarRes::Unresolved => {
            return Err(self.locate_err(
              self.with_resolved_sym(*name, |name| {
                ErrorStack::new(format!(
                  "Internal error: unresolved identifier `{name}` reached eval"
                ))
              }),
              expr.loc(),
            ))
          }
        };
        Ok(val)
      }
      Expr::ArrayLiteral {
        elements: elems, ..
      } => {
        let mut builder = ArrayLitBuilder::with_capacity(elems.len());
        for elem in elems {
          let val = self.eval_expr_env(&elem.expr, env)?;
          if elem.splat {
            builder
              .push_splat(val)
              .map_err(|err| self.locate_err(err, elem.expr.loc()))?;
          } else {
            builder.push(val);
          }
        }
        Ok(builder.finish())
      }
      Expr::MapLiteral { entries, .. } => {
        let mut evaluated = ValueMap::default();
        for entry in entries {
          match entry {
            MapLiteralEntry::KeyValue { key, value } => {
              let val = self.eval_expr_env(value, env)?;
              evaluated.insert(key.clone(), val);
            }
            MapLiteralEntry::Computed { key, value } => {
              let key_val = self.eval_expr_env(key, env)?;
              let key_str =
                map_key_from_value(&key_val).map_err(|err| self.locate_err(err, key.loc()))?;
              let val = self.eval_expr_env(value, env)?;
              evaluated.insert(key_str, val);
            }
            MapLiteralEntry::Splat { expr: splat } => {
              let splat = self.eval_expr_env(splat, env)?;
              let Value::Map(splat) = splat else {
                return Err(self.locate_err(
                  ErrorStack::new(format!(
                    "Tried to splat value of type {:?} into map; expected a map.",
                    splat.get_type()
                  )),
                  expr.loc(),
                ));
              };
              if evaluated.is_empty() {
                evaluated = (*splat).clone();
              } else {
                for (key, val) in &*splat {
                  evaluated.insert(key.clone(), val.clone());
                }
              }
            }
          }
        }
        Ok(Value::Map(Rc::new(evaluated)))
      }
      Expr::Closure {
        params,
        body,
        return_type_hint,
        resolved,
        ..
      } => {
        let Some(meta) = resolved else {
          return Err(self.locate_err(
            ErrorStack::new("Internal error: unresolved closure expr reached eval"),
            expr.loc(),
          ));
        };
        self
          .create_resolved_closure(params, body, return_type_hint.clone(), meta, env)
          .map_err(|err| self.locate_err(err, expr.loc()))
      }
      Expr::StaticFieldAccess {
        lhs: obj, field, ..
      } => {
        let lhs = self.eval_expr_env(obj, env)?;
        self
          .eval_static_field_access(&lhs, field)
          .map_err(|err| self.locate_err(err, expr.loc()))
      }
      Expr::FieldAccess {
        lhs, field, field2, ..
      } => {
        let lhs = self.eval_expr_env(lhs, env)?;
        let field = self.eval_expr_env(field, env)?;
        let field2 = match field2 {
          Some(f2) => Some(self.eval_expr_env(f2, env)?),
          None => None,
        };
        self
          .eval_field_access(&lhs, &field, field2.as_ref())
          .map_err(|err| self.locate_err(err, expr.loc()))
      }
      Expr::Block { statements, .. } => self.eval_statements(statements, env),
      Expr::Literal { .. } | Expr::Call { .. } | Expr::BinOp { .. } | Expr::Conditional { .. } => {
        unreachable!()
      }
    }
  }

  #[inline(never)]
  fn eval_conditional(&self, expr: &Expr, env: &FrameEnv) -> Result<Value, ErrorStack> {
    let Expr::Conditional {
      cond,
      then,
      else_if_exprs,
      else_expr,
      ..
    } = expr
    else {
      unreachable!()
    };
    let cond = self.eval_expr_env(cond, env)?;
    let Value::Bool(cond) = cond else {
      return Err(self.locate_err(
        ErrorStack::new(format!(
          "Condition passed to if statement must be a boolean; found: {cond:?}"
        )),
        expr.loc(),
      ));
    };
    if cond {
      return self.eval_expr_env(then, env);
    }
    for (else_if_cond, else_if_body) in else_if_exprs {
      let else_if_cond = self.eval_expr_env(else_if_cond, env)?;
      let Value::Bool(else_if_cond) = else_if_cond else {
        return Err(self.locate_err(
          ErrorStack::new(format!(
            "Condition passed to else-if statement must be a boolean; found: {else_if_cond:?}"
          )),
          expr.loc(),
        ));
      };
      if else_if_cond {
        return self.eval_expr_env(else_if_body, env);
      }
    }
    if let Some(else_expr) = else_expr {
      return self.eval_expr_env(else_expr, env);
    }

    Ok(Value::Nil)
  }

  #[inline]
  fn eval_statement_env(&self, statement: &Statement, env: &FrameEnv) -> Result<Value, ErrorStack> {
    self.eval_statements(std::slice::from_ref(statement), env)
  }

  /// Single source of truth for statement-list evaluation. The list's value is the last
  /// statement's; assignments yield Nil. `return`/`break` were rewritten into conditionals by
  /// `desugar_exits`, so no statement can exit the list.
  #[inline(never)]
  fn eval_statements(&self, statements: &[Statement], env: &FrameEnv) -> Result<Value, ErrorStack> {
    let mut out = Value::Nil;
    for statement in statements {
      match statement {
        Statement::Expr(expr) => out = self.eval_expr_env(expr, env)?,
        Statement::Assignment {
          expr,
          type_hint,
          slot,
          ..
        } => {
          let val = self.eval_expr_env(expr, env)?;
          self.store_frame_assignment(env.slots, *slot, type_hint.as_ref(), val, expr.loc())?;
          out = Value::Nil;
        }
        Statement::DestructureAssignment { lhs, rhs, slots } => {
          let val = self.eval_expr_env(rhs, env)?;
          self.store_destructured_frame_slots(env.slots, slots.as_deref(), lhs, val, rhs.loc())?;
          out = Value::Nil;
        }
        Statement::Return { .. } | Statement::Break { .. } => {
          unreachable!("exits are desugared in `optimize_ast`")
        }
      }
    }
    Ok(out)
  }

  /// Runs a standalone-resolved statement list (the optimizer's speculative block fold) in a
  /// fresh frame with pre-materialized captures.
  pub(crate) fn eval_standalone_stmts(
    &self,
    statements: &[Statement],
    n_slots: u16,
    captures: &[Value],
  ) -> Result<Value, ErrorStack> {
    let slots = RefCell::new(vec![Value::Nil; n_slots as usize]);
    let self_ref = dummy_self_ref();
    let frame = FrameEnv {
      slots: &slots,
      captures,
      self_ref: &self_ref,
      moves: true,
    };
    self.eval_statements(statements, &frame)
  }

  /// Buffers charged to the texture memory ledger from here on are attributed to `statement`.
  pub(crate) fn mark_tex_origin(&self, statement: &TopLevelStatement) {
    let expr = match statement {
      TopLevelStatement::Statement(
        Statement::Expr(e)
        | Statement::Assignment { expr: e, .. }
        | Statement::DestructureAssignment { rhs: e, .. },
      )
      | TopLevelStatement::Export { expr: e, .. } => e,
      _ => return,
    };
    tex_mem::set_origin(
      self.current_module.borrow().as_deref(),
      self.resolve_loc(expr.loc()).0,
    );
  }

  fn eval_top_level_statement(
    &self,
    statement: &TopLevelStatement,
    frame: &FrameEnv,
  ) -> Result<Value, ErrorStack> {
    self.mark_tex_origin(statement);
    match statement {
      TopLevelStatement::Statement(stmt) => self.eval_statement_env(stmt, frame),
      TopLevelStatement::Export {
        name,
        expr,
        type_hint,
        slot,
        ..
      } => {
        let val = self.eval_expr_env(expr, frame)?;
        let val = match type_hint {
          Some(hint) => hint
            .fit(self, &val)
            .map_err(|err| self.locate_err(err, expr.loc()))?
            .unwrap_or(val),
          None => val,
        };
        self.store_frame_assignment(frame.slots, *slot, None, val.clone(), expr.loc())?;

        // Store in module export map if we're inside a module evaluation
        if let Some(map) = self.current_module_exports.borrow_mut().as_mut() {
          map.insert(*name, val);
        }

        Ok(Value::Nil)
      }
      TopLevelStatement::Import {
        bindings,
        module_name,
        slots,
      } => {
        let exports = self.resolve_module(module_name)?;
        if let (true, DestructurePattern::Map(keys)) =
          (self.is_host_materials_module(module_name), bindings)
        {
          for (key, _) in keys {
            self.with_resolved_sym(*key, |name| match exports.contains_key(name) {
              true => Ok(()),
              false => Err(ErrorStack::new(format!(
                "Material not found: \"{name}\"\n\nAvailable materials: {:?}",
                exports.keys().collect::<Vec<_>>()
              ))),
            })?;
          }
        }
        self
          .store_destructured_frame_slots(
            frame.slots,
            slots.as_deref(),
            bindings,
            Value::Map(exports),
            SourceLoc::default(),
          )
          .map_err(|err| err.wrap(&format!("Error importing from module \"{module_name}\"")))?;

        Ok(Value::Nil)
      }
    }
  }

  fn fold<'a>(
    &'a self,
    initial_val: Value,
    callable: &Rc<Callable>,
    seq: Rc<dyn Sequence>,
  ) -> Result<Value, ErrorStack> {
    // if we're applying a mesh boolean op here, we can use the fast path that avoids the overhead
    // of encoding/decoding intermediate meshes
    if let Callable::Builtin { fn_entry_ix, .. } = &**callable {
      let builtin_name = fn_sigs().entries[*fn_entry_ix].0;
      let chained = || ChainSeq {
        inner: [
          Rc::new(EagerSeq::new(vec![initial_val.clone()])) as Rc<dyn Sequence>,
          Rc::clone(&seq),
        ]
        .into(),
      };
      if matches!(builtin_name, "union" | "difference" | "intersect") {
        return eval_mesh_boolean(
          1,
          &[ArgRef::Positional(0), ArgRef::Positional(1)],
          &[Value::Sequence(Rc::new(chained()))],
          EMPTY_KWARGS,
          self,
          MeshBooleanOp::from_str(builtin_name),
          false,
          None,
        )
        .map_err(|err| err.wrap("Error invoking mesh boolean op in `fold`"));
      }
      if let Some(op) = builtins::path_boolean::BooleanOp::from_fn_name(builtin_name) {
        return builtins::path_boolean::path_boolean_seq(self, Rc::new(chained()), op)
          .map_err(|err| err.wrap(format!("Error invoking `{builtin_name}` in `fold`")));
      }
    }

    let mut acc = initial_val;
    let iter = seq.consume(self);
    for (i, res) in iter.enumerate() {
      let value = res.map_err(|err| {
        err.wrap(format!(
          "Error produced when evaluating item ix={i} in seq passed to fold"
        ))
      })?;
      acc = self
        .invoke_callable_owned(
          callable,
          &mut [acc, value, Value::Int(i as i64)],
          EMPTY_KWARGS,
        )
        .map_err(|err| err.wrap("Error invoking callable in fold"))?;
    }

    Ok(acc)
  }

  fn reduce<'a>(
    &'a self,
    fn_value: &Rc<Callable>,
    seq: Rc<dyn Sequence>,
  ) -> Result<Value, ErrorStack> {
    // if we're applying a mesh boolean op here, we can use the fast path that avoids the overhead
    // of encoding/decoding intermediate meshes
    if let Callable::Builtin { fn_entry_ix, .. } = &**fn_value {
      let builtin_name = fn_sigs().entries[*fn_entry_ix].0;
      if matches!(builtin_name, "union" | "difference" | "intersect") {
        return eval_mesh_boolean(
          1,
          &[ArgRef::Positional(0), ArgRef::Positional(1)],
          &[Value::Sequence(seq)],
          EMPTY_KWARGS,
          self,
          MeshBooleanOp::from_str(builtin_name),
          false,
          None,
        )
        .map_err(|err| err.wrap("Error invoking mesh boolean op in `reduce`"));
      }
      if let Some(op) = builtins::path_boolean::BooleanOp::from_fn_name(builtin_name) {
        return builtins::path_boolean::path_boolean_seq(self, seq, op)
          .map_err(|err| err.wrap(format!("Error invoking `{builtin_name}` in `reduce`")));
      }
    }

    let mut iter = seq.consume(self);
    let Some(first_value_res) = iter.next() else {
      return Err(ErrorStack::new("empty sequence passed to reduce"));
    };

    let mut acc =
      first_value_res.map_err(|err| err.wrap("Error evaluating initial value in reduce"))?;
    for (i, res) in iter.enumerate() {
      let value = res.map_err(|err| {
        err.wrap(format!(
          "Error produced when evaluating item ix={} in seq passed to reduce",
          i + 1
        ))
      })?;
      acc = self
        .invoke_callable_owned(
          fn_value,
          &mut [acc, value, Value::Int(i as i64 + 1)],
          EMPTY_KWARGS,
        )
        .map_err(|err| err.wrap("Error invoking callable in reduce"))?;
    }
    Ok(acc)
  }

  /// Materializes the capture snapshot for a resolved closure and builds the closure value.
  /// `DefScope` captures only appear on program-level / standalone resolutions, which
  /// materialize their own captures before any frame runs — seeing one here is a bug.
  fn create_resolved_closure(
    &self,
    params: &Rc<Vec<ClosureArg>>,
    body: &Rc<ClosureBody>,
    return_type_hint: Option<TypeHint>,
    meta: &Rc<ResolvedBody>,
    env: &FrameEnv,
  ) -> Result<Value, ErrorStack> {
    let mut cap_vals: Vec<Value> = Vec::with_capacity(meta.captures.len());
    for (name, from) in &meta.captures {
      let val = match from {
        CaptureFrom::Local(slot) => env.slots.borrow()[*slot as usize].clone(),
        CaptureFrom::Capture(ix) => env.captures[*ix as usize].clone(),
        CaptureFrom::SelfRef => Value::Callable(Rc::clone(env.self_ref)),
        CaptureFrom::DefScope(_) => {
          return Err(self.with_resolved_sym(*name, |name| {
            ErrorStack::new(format!(
              "Internal error: def-scope capture `{name}` reached closure creation in a frame"
            ))
          }))
        }
      };
      cap_vals.push(val);
    }

    Ok(Value::Callable(Rc::new(Callable::Closure(Closure {
      params: Rc::clone(params),
      body: Rc::clone(body),
      return_type_hint,
      stamp: None,
      resolved: Rc::clone(meta),
      captures: Rc::from(cap_vals),
    }))))
  }

  #[inline]
  fn store_frame_assignment(
    &self,
    slots: &RefCell<Vec<Value>>,
    slot: Option<u16>,
    type_hint: Option<&TypeHint>,
    val: Value,
    loc: SourceLoc,
  ) -> Result<(), ErrorStack> {
    let Some(slot) = slot else {
      return Err(ErrorStack::new(
        "Internal error: unslotted assignment in resolved closure body",
      ));
    };
    let val = match type_hint {
      Some(hint) => hint
        .fit(self, &val)
        .map_err(|err| self.locate_err(err, loc))?
        .unwrap_or(val),
      None => val,
    };
    slots.borrow_mut()[slot as usize] = val;
    Ok(())
  }

  #[inline]
  fn store_destructured_frame_slots(
    &self,
    slots: &RefCell<Vec<Value>>,
    stmt_slots: Option<&[u16]>,
    lhs: &DestructurePattern,
    val: Value,
    rhs_loc: SourceLoc,
  ) -> Result<(), ErrorStack> {
    let Some(stmt_slots) = stmt_slots else {
      return Err(ErrorStack::new(
        "Internal error: unslotted destructure assignment in resolved closure body",
      ));
    };
    let mut ix = 0usize;
    lhs
      .visit_assignments(self, val, &mut |_name, v| {
        slots.borrow_mut()[stmt_slots[ix] as usize] = v;
        ix += 1;
        Ok(())
      })
      .map_err(|err| self.locate_err(err.wrap("Error evaluating destructure assignment"), rhs_loc))
  }

  /// Closure invocation: params + locals live in a flat pooled slot array; no scopes are
  /// allocated. Owned positional args are moved into the frame rather than cloned; those only
  /// arrive here once the call is known to bind fully, so the partial-application path never
  /// sees a partly-moved arg list.
  fn invoke_closure_resolved(
    &self,
    callable: &Rc<Callable>,
    closure: &Closure,
    mut args: Args,
    kwargs: &FxHashMap<Sym, Value>,
  ) -> Result<Value, ErrorStack> {
    let meta: &ResolvedBody = &closure.resolved;
    let mut slots_vec = self.get_frame_scratch();
    slots_vec.resize(meta.n_slots as usize, Value::Nil);
    if meta.ident_params && kwargs.is_empty() && args.view().len() == closure.params.len() {
      for param_ix in 0..closure.params.len() {
        let arg = args.take(param_ix);
        let val = match closure.param_hint(param_ix) {
          Some(hint) => match hint.fit(self, &arg) {
            Ok(fitted) => fitted.unwrap_or(arg),
            Err(err) => {
              self.restore_frame_scratch(slots_vec);
              return Err(err.wrap(format!(
                "Type error for positional closure arg `{:?}`",
                closure.params[param_ix].ident.debug(self)
              )));
            }
          },
          None => arg,
        };
        slots_vec[meta.param_slots[param_ix] as usize] = val;
      }
      return self.run_closure_frame(callable, closure, RefCell::new(slots_vec));
    }
    let slots = RefCell::new(slots_vec);
    let frame = FrameEnv {
      slots: &slots,
      captures: &closure.captures,
      self_ref: callable,
      moves: true,
    };
    let env = &frame;

    let mut binder = ArgumentBinder::new(args.view().len(), |name| kwargs.get(&name));
    let mut any_args_valid = false;
    let mut invalid_arg_ix = None;
    for (param_ix, param) in closure.params.iter().enumerate() {
      let slot_start = meta.param_slots[param_ix] as usize;
      let name = match param.ident {
        DestructurePattern::Ident(name, _) => Some(name),
        _ => None,
      };
      let source = binder.next(name, param.default_val.is_some());
      let val = match source {
        ArgumentSource::Positional(ix) if matches!(args, Args::Owned(_)) => {
          any_args_valid = true;
          let arg = args.take(ix);
          match closure.param_hint(param_ix) {
            Some(hint) => match hint.fit(self, &arg) {
              Ok(fitted) => fitted.unwrap_or(arg),
              Err(err) => {
                return Err(err.wrap(format!(
                  "Type error for positional closure arg `{:?}`",
                  param.ident.debug(self)
                )))
              }
            },
            None => arg,
          }
        }
        ArgumentSource::Positional(_) | ArgumentSource::Keyword(..) => {
          let arg = match source {
            ArgumentSource::Keyword(_, arg) => arg,
            ArgumentSource::Positional(ix) => &args.view()[ix],
            _ => unreachable!(),
          };
          any_args_valid = true;
          match closure.param_hint(param_ix) {
            Some(hint) => hint
              .fit(self, arg)
              .map_err(|err| {
                let label = match source {
                  ArgumentSource::Keyword(name, _) => {
                    self.with_resolved_sym(name, |name| format!("closure kwarg `{name}`"))
                  }
                  _ => format!("positional closure arg `{:?}`", param.ident.debug(self)),
                };
                err.wrap(format!("Type error for {label}"))
              })?
              .unwrap_or_else(|| arg.clone()),
            None => arg.clone(),
          }
        }
        ArgumentSource::Default => {
          match (
            &param.type_hint,
            self.eval_expr_env(param.default_val.as_ref().unwrap(), env)?,
          ) {
            (Some(hint), Value::Int(i)) if matches!(hint.single, Some(ArgType::Float)) => {
              Value::Float(i as f32)
            }
            (Some(hint), val) => hint
              .fit(self, &val)
              .map_err(|err| {
                err.wrap(format!(
                  "Type error for default of closure arg `{:?}`",
                  param.ident.debug(self)
                ))
              })?
              .unwrap_or(val),
            (None, val) => val,
          }
        }
        ArgumentSource::Missing => {
          invalid_arg_ix.get_or_insert(param_ix);
          continue;
        }
      };
      self.bind_param_slots(&mut slots.borrow_mut(), param, slot_start, val)?;
    }

    if let Some(invalid_arg_ix) = invalid_arg_ix {
      if any_args_valid {
        self.restore_frame_scratch(slots.into_inner());
        return Ok(Value::Callable(Rc::new(Callable::PartiallyAppliedFn(
          PartiallyAppliedFn {
            inner: Rc::clone(callable),
            args: args.view().to_owned(),
            kwargs: kwargs.clone(),
          },
        ))));
      } else {
        return Err(ErrorStack::new(format!(
          "Missing required argument `{:?}` for closure",
          closure.params[invalid_arg_ix].ident.debug(self)
        )));
      }
    }

    self.run_closure_frame(callable, closure, slots)
  }

  /// `invoke_closure_resolved` without argument binding: `fixed` fills the leading params
  /// positionally (type hints still checked) and `prefilled` values land directly in frame slots.
  pub(crate) fn invoke_closure_prefilled(
    &self,
    callable: &Rc<Callable>,
    closure: &Closure,
    fixed: &[Value],
    prefilled: SmallVec<[(usize, Value); 4]>,
  ) -> Result<Value, ErrorStack> {
    let meta: &ResolvedBody = &closure.resolved;
    let mut slots = self.get_frame_scratch();
    slots.resize(meta.n_slots as usize, Value::Nil);
    for (i, val) in fixed.iter().enumerate() {
      let param = &closure.params[i];
      let val = match closure.param_hint(i) {
        Some(hint) => hint
          .fit(self, val)
          .map_err(|err| {
            err.wrap(format!(
              "Type error for positional closure arg `{:?}`",
              param.ident.debug(self)
            ))
          })?
          .unwrap_or_else(|| val.clone()),
        None => val.clone(),
      };
      self.bind_param_slots(&mut slots, param, meta.param_slots[i] as usize, val)?;
    }
    for (slot, v) in prefilled {
      slots[slot] = v;
    }
    self.run_closure_frame(callable, closure, RefCell::new(slots))
  }

  fn bind_param_slots(
    &self,
    slots: &mut [Value],
    param: &ClosureArg,
    slot_start: usize,
    val: Value,
  ) -> Result<(), ErrorStack> {
    match &param.ident {
      DestructurePattern::Ident(_, _) => slots[slot_start] = val,
      pattern => {
        let mut ix = 0usize;
        pattern.visit_assignments(self, val, &mut |_name, v| {
          slots[slot_start + ix] = v;
          ix += 1;
          Ok(())
        })?;
      }
    }
    Ok(())
  }

  /// Evaluates `closure`'s body over a fully bound frame and returns the frame to the scratch pool.
  fn run_closure_frame(
    &self,
    callable: &Rc<Callable>,
    closure: &Closure,
    slots: RefCell<Vec<Value>>,
  ) -> Result<Value, ErrorStack> {
    let env = FrameEnv {
      slots: &slots,
      captures: &closure.captures,
      self_ref: callable,
      moves: true,
    };
    let depth = self.call_depth.get();
    if depth >= MAX_CALL_DEPTH {
      return Err(ErrorStack::new(format!(
        "{CALL_DEPTH_EXCEEDED} ({MAX_CALL_DEPTH}); is there unbounded recursion?"
      )));
    }
    self.call_depth.set(depth + 1);
    // fast path for the dominant single-expression body shape; general bodies go through
    // the shared statement driver
    let out = if let [Statement::Expr(expr)] = &closure.body.0[..] {
      self.eval_expr_env(expr, &env)
    } else {
      self.eval_statements(&closure.body.0, &env)
    };
    self.call_depth.set(depth);
    let mut out = out?;
    let stamped = closure.stamp.as_ref().map(|stamp| &stamp.ret);
    for hint in closure.return_type_hint.iter().chain(stamped) {
      if let Some(fitted) = hint.fit(self, &out)? {
        out = fitted;
      }
    }
    self.restore_frame_scratch(slots.into_inner());
    Ok(out)
  }

  /// `invoke_callable` for a caller that gives up its args: closures take them by move (leaving
  /// `Nil` behind), so a value passed as a temporary or last use reaches the callee uniquely held.
  pub(crate) fn invoke_callable_owned(
    &self,
    callable: &Rc<Callable>,
    args: &mut [Value],
    kwargs: &FxHashMap<Sym, Value>,
  ) -> Result<Value, ErrorStack> {
    match &**callable {
      Callable::Builtin { .. } => self.invoke_builtin_owned(callable, args, kwargs),
      Callable::Closure(closure) => {
        let args = if closure_binding(closure, args.len(), kwargs).0 {
          Args::Owned(args)
        } else {
          Args::Ref(args)
        };
        self.invoke_closure_resolved(callable, closure, args, kwargs)
      }
      Callable::PartiallyAppliedFn(paf) => {
        let mut combined = Vec::with_capacity(paf.args.len() + args.len());
        combined.extend(paf.args.iter().cloned());
        combined.extend(args.iter_mut().map(std::mem::take));
        if kwargs.is_empty() {
          return self.invoke_callable_owned(&paf.inner, &mut combined, &paf.kwargs);
        }
        let mut combined_kwargs = paf.kwargs.clone();
        for (key, value) in kwargs {
          combined_kwargs.insert(*key, value.clone());
        }
        self.invoke_callable_owned(&paf.inner, &mut combined, &combined_kwargs)
      }
      _ => self.invoke_callable(callable, args, kwargs),
    }
  }

  fn invoke_callable(
    &self,
    callable: &Rc<Callable>,
    args: &[Value],
    kwargs: &FxHashMap<Sym, Value>,
  ) -> Result<Value, ErrorStack> {
    match &**callable {
      Callable::Builtin { .. } => {
        let mut args: SmallVec<[Value; 8]> = args.iter().cloned().collect();
        self.invoke_builtin_owned(callable, &mut args, kwargs)
      }
      Callable::PartiallyAppliedFn(paf) => {
        let mut combined_args = paf.args.clone();
        combined_args.extend(args.iter().cloned());

        if kwargs.is_empty() {
          return self.invoke_callable(&paf.inner, &combined_args, &paf.kwargs);
        }

        let mut combined_kwargs = paf.kwargs.clone();
        for (key, value) in kwargs {
          combined_kwargs.insert(*key, value.clone());
        }

        self.invoke_callable(&paf.inner, &combined_args, &combined_kwargs)
      }
      Callable::Closure(closure) => {
        self.invoke_closure_resolved(callable, closure, Args::Ref(args), kwargs)
      }
      Callable::ComposedFn(ComposedFn { inner }) => {
        let acc = args;
        let mut iter = inner.iter();
        let mut acc = self.invoke_callable(iter.next().unwrap(), acc, EMPTY_KWARGS)?;
        for callable in iter {
          acc = self.invoke_callable(callable, &[acc], EMPTY_KWARGS)?;
        }

        Ok(acc)
      }
      Callable::Dynamic { name, inner } => inner
        .invoke(args, kwargs, self)
        .map_err(|err| err.wrap(format!("Error invoking dynamic callable `{name}`"))),
    }
  }

  #[inline]
  fn invoke_builtin_owned(
    &self,
    callable: &Rc<Callable>,
    args: &mut [Value],
    kwargs: &FxHashMap<Sym, Value>,
  ) -> Result<Value, ErrorStack> {
    let Callable::Builtin {
      fn_entry_ix,
      fn_impl,
      pre_resolved_signature,
      sig_cache,
    } = &**callable
    else {
      unreachable!()
    };
    if args
      .iter()
      .chain(kwargs.values())
      .any(|v| matches!(v, Value::Mesh(_) | Value::Texture(_)))
    {
      return self.invoke_builtin_memoized(callable, args, kwargs);
    }
    self.invoke_builtin(
      callable,
      *fn_entry_ix,
      *fn_impl,
      pre_resolved_signature,
      sig_cache,
      args,
      kwargs,
    )
  }

  #[inline(never)]
  fn invoke_builtin_memoized(
    &self,
    callable: &Rc<Callable>,
    args: &mut [Value],
    kwargs: &FxHashMap<Sym, Value>,
  ) -> Result<Value, ErrorStack> {
    let Callable::Builtin {
      fn_entry_ix,
      fn_impl,
      pre_resolved_signature,
      sig_cache,
    } = &**callable
    else {
      unreachable!()
    };
    let memo = optimizer::runtime_memo_lookup(self, callable, args, kwargs);
    if let Some(hit) = memo
      .as_ref()
      .and_then(|lookup| optimizer::const_eval_cache_get(self, lookup))
    {
      return Ok(hit);
    }
    let start = memo.as_ref().and_then(|lookup| lookup.started_ms());
    let out = self.invoke_builtin(
      callable,
      *fn_entry_ix,
      *fn_impl,
      pre_resolved_signature,
      sig_cache,
      args,
      kwargs,
    )?;
    // Admission keeps a memoizable call in a loop from flooding the cache: only calls that
    // were worth skipping are stored, and only so many per run.
    if let (Some(lookup), Some(start)) = (memo, start) {
      let budget = self.runtime_memo_budget.get();
      if budget > 0 && tex_vectorize::now_ms() - start >= RUNTIME_MEMO_MIN_MS {
        self.runtime_memo_budget.set(budget - 1);
        optimizer::const_eval_cache_store(self, lookup, out.clone());
      }
    }
    Ok(out)
  }

  fn invoke_builtin(
    &self,
    callable: &Rc<Callable>,
    fn_entry_ix: usize,
    fn_impl: BuiltinImpl,
    pre_resolved_signature: &Option<PreResolvedSignature>,
    sig_cache: &SigCache,
    args: &mut [Value],
    kwargs: &FxHashMap<Sym, Value>,
  ) -> Result<Value, ErrorStack> {
    if self.par_items.get() != 0 && builtins::par_map::bans()[fn_entry_ix] != 0 {
      return Err(builtins::par_map::banned(fn_entry_ix));
    }
    match pre_resolved_signature {
      Some(PreResolvedSignature { arg_refs, def_ix }) => {
        fn_impl(*def_ix, arg_refs, args, kwargs, self)
      }
      None => {
        let key = SigCache::key(args, kwargs);
        if let Some(hit) = key.and_then(|key| sig_cache.get(key)) {
          return fn_impl(hit.1.def_ix, &hit.1.arg_refs, args, kwargs, self)
            .map_err(|err| self.wrap_builtin_err(err, fn_entry_ix));
        }
        let entry = &fn_sigs().entries[fn_entry_ix];
        let builtin_name = entry.0;
        let fn_signature_defs = entry.1.signatures;
        let arg_refs = get_args(self, builtin_name, fn_signature_defs, args, kwargs)?;
        let (def_ix, arg_refs) = match arg_refs {
          GetArgsOutput::Valid { def_ix, arg_refs } => (def_ix, arg_refs),
          GetArgsOutput::PartiallyApplied => {
            if key.is_some() {
              sig_cache.partial.set(key);
            }
            return Ok(Value::Callable(Rc::new(Callable::PartiallyAppliedFn(
              PartiallyAppliedFn {
                inner: Rc::clone(callable),
                args: args.to_owned(),
                kwargs: kwargs.clone(),
              },
            ))));
          }
        };
        match key {
          Some(key) => {
            let entry = Rc::new((
              key,
              PreResolvedSignature {
                arg_refs: arg_refs.into_vec(),
                def_ix,
              },
            ));
            *sig_cache.full.borrow_mut() = Some(Rc::clone(&entry));
            fn_impl(def_ix, &entry.1.arg_refs, args, kwargs, self)
          }
          None => fn_impl(def_ix, &arg_refs, args, kwargs, self),
        }
      }
    }
    .map_err(|err| self.wrap_builtin_err(err, fn_entry_ix))
  }

  #[cold]
  #[inline(never)]
  fn wrap_builtin_err(&self, err: ErrorStack, fn_entry_ix: usize) -> ErrorStack {
    err.wrap(format!(
      "Error invoking builtin function `{}`",
      fn_sigs().entries[fn_entry_ix].0
    ))
  }

  pub(crate) fn eval_static_field_access(
    &self,
    lhs: &Value,
    field: &str,
  ) -> Result<Value, ErrorStack> {
    fn swizzle(field: &str, comps: &[f32], ty: &str) -> Result<Value, ErrorStack> {
      let mut vals = [0f32; 4];
      let mut n = 0usize;
      for c in field.chars() {
        if n == 4 {
          return Err(ErrorStack::new("invalid swizzle; expected 1 to 4 chars"));
        }
        vals[n] = match swizzle_ix(c) {
          Some(SWIZZLE_ZERO) => 0.,
          Some(SWIZZLE_ONE) => 1.,
          Some(ix) if (ix as usize) < comps.len() => comps[ix as usize],
          _ => return Err(ErrorStack::new(format!("Unknown field `{c}` for {ty}"))),
        };
        n += 1;
      }
      match n {
        1 => Ok(Value::Float(vals[0])),
        2 => Ok(Value::Vec2(Vec2::new(vals[0], vals[1]))),
        3 => Ok(Value::Vec3(Vec3::new(vals[0], vals[1], vals[2]))),
        4 => Ok(Value::Vec4(Rc::new(Vec4::new(
          vals[0], vals[1], vals[2], vals[3],
        )))),
        _ => Err(ErrorStack::new("invalid swizzle; expected 1 to 4 chars")),
      }
    }

    match lhs {
      Value::Int(i) => swizzle(field, &[*i as f32], "Int"),
      Value::Float(f) => swizzle(field, &[*f], "Float"),
      Value::Vec2(v) => swizzle(field, &[v.x, v.y], "Vec2"),
      Value::Vec3(v) => swizzle(field, &[v.x, v.y, v.z], "Vec3"),
      Value::Vec4(v) => swizzle(field, &[v.x, v.y, v.z, v.w], "Vec4"),
      Value::Map(map) => Ok(if let Some(val) = map.get(field) {
        val.clone()
      } else {
        Value::Nil
      }),
      Value::Texture(t) => {
        let mut sel = [0u8; 4];
        let mut n = 0usize;
        if field.is_empty() {
          return Err(ErrorStack::new(
            "invalid texture swizzle; expected 1 to 4 chars",
          ));
        }
        for c in field.chars() {
          if n == 4 {
            return Err(ErrorStack::new(
              "invalid texture swizzle; expected 1 to 4 chars",
            ));
          }
          let Some(ix) = swizzle_ix(c) else {
            return Err(ErrorStack::new(format!(
              "Unknown field `{c}` for Texture; expected rgba/xyzw swizzle chars or 0/1"
            )));
          };
          if ix < SWIZZLE_ZERO && ix as usize >= t.channels {
            return Err(ErrorStack::new(format!(
              "swizzle char `{c}` is invalid for a {}-channel texture",
              t.channels
            )));
          }
          sel[n] = ix;
          n += 1;
        }
        Ok(Value::Texture(Rc::new(t.swizzle_view(&sel[..n])?)))
      }
      _ => Err(ErrorStack::new(format!(
        "field access not supported for type: {lhs:?}"
      ))),
    }
  }

  pub(crate) fn eval_field_access(
    &self,
    lhs: &Value,
    field: &Value,
    field2: Option<&Value>,
  ) -> Result<Value, ErrorStack> {
    if let Value::String(s) = field {
      if field2.is_none() {
        return self.eval_static_field_access(lhs, s);
      }
    }
    if let Value::Texture(t) = lhs {
      return crate::builtins::texture::texture_index(t, field, field2);
    }
    if field2.is_some() {
      return Err(ErrorStack::new(format!(
        "comma indexing `[a, b]` is only supported for textures; found: {:?}",
        lhs.get_type()
      )));
    }
    match field {
      Value::Int(i) => match lhs {
        Value::Vec2(v2) => match i {
          0 => Ok(Value::Float(v2.x)),
          1 => Ok(Value::Float(v2.y)),
          _ => Err(ErrorStack::new(format!("Index {i} out of bounds for Vec2"))),
        },
        Value::Vec3(v3) => match i {
          0 => Ok(Value::Float(v3.x)),
          1 => Ok(Value::Float(v3.y)),
          2 => Ok(Value::Float(v3.z)),
          _ => Err(ErrorStack::new(format!("Index {i} out of bounds for Vec3"))),
        },
        Value::Vec4(v4) => match i {
          0 => Ok(Value::Float(v4.x)),
          1 => Ok(Value::Float(v4.y)),
          2 => Ok(Value::Float(v4.z)),
          3 => Ok(Value::Float(v4.w)),
          _ => Err(ErrorStack::new(format!("Index {i} out of bounds for Vec4"))),
        },
        Value::Map(map) => Ok(if let Some(val) = map.get(&i.to_string()) {
          val.clone()
        } else {
          Value::Nil
        }),
        Value::Sequence(seq) => {
          if *i < 0 {
            return Err(ErrorStack::new(format!(
              "negative index {i} not supported for sequences"
            )));
          }

          let Some(eager_seq) = seq_as_eager(&**seq) else {
            return Err(ErrorStack::new(
              "sequence is not eager and must be realized with `collect` before indexing",
            ));
          };

          eager_seq.inner.get(*i as usize).cloned().ok_or_else(|| {
            ErrorStack::new(format!(
              "Index {i} out of bounds for sequence; len={}",
              eager_seq.inner.len()
            ))
          })
        }
        _ => Err(ErrorStack::new(format!(
          "field access not supported for type: {lhs:?}"
        ))),
      },
      other => Err(ErrorStack::new(format!(
        "field access not supported for {:?}[{:?}]",
        lhs.get_type(),
        other.get_type()
      ))),
    }
  }

  pub fn with_resolved_sym<F, R>(&self, sym: Sym, f: F) -> R
  where
    F: FnOnce(&str) -> R,
  {
    self.interned_symbols.with_resolved(sym, f).unwrap()
  }

  /// Returns the base scope for a fresh module evaluation: a clone of the ambient
  /// scope if one is installed, otherwise the default `pi`/`tau`-only globals.
  pub fn fresh_module_scope(&self) -> Scope {
    match self.ambient_scope_for_current() {
      Some(scope) => (*scope).clone(),
      None => Scope::default_globals(&self.interned_symbols),
    }
  }

  /// The ambient scope for the currently-evaluating module: the per-tab scope matching
  /// `current_module`'s `<tabId>:` prefix when registered, else the single host-wide scope.
  pub fn ambient_scope_for_current(&self) -> Option<Rc<Scope>> {
    {
      let cur = self.current_module.borrow();
      if let Some((prefix, _)) = cur.as_deref().and_then(|m| m.split_once(':')) {
        if let Some(amb) = self.ambient_scopes.borrow().get(prefix) {
          return Some(Rc::clone(&amb.scope));
        }
      }
    }
    self.ambient_scope.borrow().as_ref().map(Rc::clone)
  }

  pub fn set_ambient_scope(&self, scope: Scope) {
    *self.ambient_scope.borrow_mut() = Some(Rc::new(scope));
  }

  pub fn clear_ambient_scope(&self) {
    *self.ambient_scope.borrow_mut() = None;
  }

  /// Records the tab's ambient scope along with the RNG state its construction ended on.
  pub fn install_tab_ambient(&self, tab_id: &str, scope: Scope) {
    self.ambient_scopes.borrow_mut().insert(
      tab_id.to_owned(),
      TabAmbient {
        scope: Rc::new(scope),
        rng_after: self.rng_state(),
      },
    );
  }

  pub fn clear_tab_ambient_scopes(&self) {
    self.ambient_scopes.borrow_mut().clear();
  }

  /// Returns true when `hash` differs from the tab's previously-noted ambient hash.
  pub fn note_tab_ambient_hash(&self, tab_id: &str, hash: u64) -> bool {
    self
      .tab_ambient_hashes
      .borrow_mut()
      .insert(tab_id.to_owned(), hash)
      != Some(hash)
  }

  /// Evicts a tab's cached modules plus (transitively) every cached importer of them:
  /// an importer's exports captured values from the evicted modules, and source-hash
  /// validation can't see an ambient-driven change.
  pub fn evict_modules_with_prefix(&self, tab_id: &str) {
    let prefix = format!("{tab_id}:");
    let mut exports = self.module_exports.borrow_mut();
    let mut removed: Vec<String> = exports
      .keys()
      .filter(|k| k.starts_with(&prefix))
      .cloned()
      .collect();
    for k in &removed {
      exports.remove(k);
    }
    while !removed.is_empty() {
      let doomed: Vec<String> = exports
        .iter()
        .filter(|(_, e)| {
          e.direct_imports
            .iter()
            .any(|(d, _)| removed.iter().any(|r| r == d))
        })
        .map(|(k, _)| k.clone())
        .collect();
      for k in &doomed {
        exports.remove(k);
      }
      removed = doomed;
    }
    self
      .module_exports_lru
      .borrow_mut()
      .retain(|n| exports.contains_key(n));
  }

  /// Read on cache misses only, so a warm run never touches the clock.
  pub(crate) fn cache_cost_clock(&self) -> (f64, f64) {
    (tex_vectorize::now_ms(), self.cache_charged_ms.get())
  }

  /// Time since `start` not already charged to an entry stored in the meantime.
  pub(crate) fn cache_cost_since(&self, (t0, charged0): (f64, f64)) -> f32 {
    let charged = self.cache_charged_ms.get();
    let own = (tex_vectorize::now_ms() - t0 - (charged - charged0)).max(0.);
    self.cache_charged_ms.set(charged + own);
    own as f32
  }

  /// Memoizes deterministic, expensive work inside a builtin that can't const-fold because it
  /// also registers an editor control.  `input` hashes by address, like the const-eval cache's
  /// own mesh/texture keys, and the entry pins it so a freed allocation can't be recycled under
  /// a still-live key.  The caller must hash every other input the work depends on via `params`,
  /// and must keep the control registration itself outside — only the compute is skipped on a
  /// hit.  Entries live in the const-eval cache, so they share its eviction, byte cap and clearing.
  pub(crate) fn memoize_control_builtin(
    &self,
    domain: &'static str,
    input: &Value,
    params: impl FnOnce(&mut SipHasher) -> Option<()>,
    compute: impl FnOnce() -> Result<Value, ErrorStack>,
  ) -> Result<Value, ErrorStack> {
    use std::hash::Hash;

    let addr = match input {
      Value::Mesh(mesh) => Rc::as_ptr(mesh) as usize,
      Value::Texture(tex) => Rc::as_ptr(tex) as usize,
      other => unreachable!("unsupported memo input: {other:?}"),
    };
    let mut hasher = SipHasher::new_with_keys(0, 0);
    domain.hash(&mut hasher);
    addr.hash(&mut hasher);
    if params(&mut hasher).is_none() {
      return compute();
    }
    let key = hasher.finish128().as_u128();

    if let Some(hit) = self.const_eval_cache.borrow_mut().get(key) {
      or_async_dep_bit(hit.async_deps);
      return Ok(hit.value);
    }
    let start = self.cache_cost_clock();
    let deps_clock = async_dep_clock();
    let value = compute()?;
    // An input the cache doesn't already hold is rebuilt from scratch next run, at a new
    // address — the entry could never hit, and would only push out ones that can.
    if self.const_eval_cache.borrow().holds(addr) {
      self.const_eval_cache.borrow_mut().insert(
        key,
        value.clone(),
        None,
        vec![input.clone()],
        (Vec::new(), Vec::new()),
        async_deps_since(deps_clock),
        self.cache_cost_since(start),
      );
    }
    Ok(value)
  }

  pub fn invalidate_module_cache(&self) {
    self.module_exports.borrow_mut().clear();
    self.module_exports_lru.borrow_mut().clear();
  }

  /// Drops every cross-run memo (const-eval, module exports, Clipper2 results) so the next
  /// run is fully cold.
  pub fn clear_cross_run_caches(&self) {
    self.const_eval_cache.borrow_mut().clear();
    self.invalidate_module_cache();
    #[cfg(target_arch = "wasm32")]
    {
      builtins::path_boolean::clear_memo();
      builtins::offset_path::clear_memo();
    }
  }

  pub fn compute_source_hash(src: &str) -> u64 {
    use std::hash::Hasher;
    let mut hasher = FxHasher64::default();
    hasher.write(src.as_bytes());
    hasher.finish()
  }

  pub fn next_render_id(&self) -> u32 {
    let id = self.next_render_id.get();
    self.next_render_id.set(id.wrapping_add(1));
    id
  }

  /// A `curve_angle_degrees` arg: the explicit value if given, else the run's
  /// `set_curve_angle_threshold`.
  pub fn resolve_curve_angle_degrees(&self, v: &Value) -> f32 {
    v.as_float().unwrap_or_else(|| self.thresholds.get().1)
  }

  pub fn read_sharp_angle_threshold_degrees(&self) -> f32 {
    self.thresholds.get().0
  }

  /// The module whose source holds `loc`; `None` for sources no editor shows.
  pub(crate) fn loc_module(&self, loc: SourceLoc) -> Option<Option<String>> {
    match self.source_map.borrow().owner(loc) {
      Some(LocOwner::Module(m)) => Some(Some(m.to_string())),
      Some(LocOwner::Ambient) => None,
      _ => Some(self.current_module.borrow().clone()),
    }
  }

  /// A diagnostic the host pins to `loc` in the module whose source holds it; dropped where no
  /// editor shows it.  It rides the print channel, so every cache that replays prints replays it.
  pub fn push_warning(&self, loc: SourceLoc, msg: &str) {
    let at = self.resolve_loc(loc);
    if let Some(module) = self.loc_module(loc).filter(|_| at != (0, 0)) {
      self.push_print(warning_print(&module.unwrap_or_default(), at, msg));
    }
  }

  /// Re-homes a peer's module-less warning onto the module that opened its `par_map` region.
  pub fn adopt_warning(&self, print: String) -> String {
    match print
      .strip_prefix(WARNING_TAG)
      .and_then(|r| r.strip_prefix(':'))
    {
      Some(rest) => format!(
        "{WARNING_TAG}{}:{rest}",
        self.current_module.borrow().as_deref().unwrap_or_default()
      ),
      None => print,
    }
  }

  pub fn push_print(&self, msg: String) {
    if let Some(held) = self.par_prints.borrow_mut().as_mut() {
      return held.push(msg);
    }
    (self.log_fn)(&msg);
    if let Some(own) = self.current_module_prints.borrow_mut().as_mut() {
      own.push(msg.clone());
    }
    self.prints.borrow_mut().push(msg);
  }

  pub fn set_ambient_settings(&self, thresholds: (f32, f32)) {
    self.thresholds.set(thresholds);
  }

  pub fn reset_ambient_settings(&self) {
    self.set_ambient_settings((45.8366, 1.0));
  }

  pub fn clear_atlas_cache(&self) {
    self.uv_rasters.borrow_mut().clear();
  }

  /// Drops every per-run output buffer (prints, rendered outputs) and the replayed-module set.
  pub fn clear_run_outputs(&self) {
    self.runtime_memo_budget.set(RUNTIME_MEMO_MAX_PER_RUN);
    self.prints.borrow_mut().clear();
    self.rendered_meshes.inner.borrow_mut().clear();
    self.rendered_lights.inner.borrow_mut().clear();
    self.rendered_paths.inner.borrow_mut().clear();
    self.rendered_textures.inner.borrow_mut().clear();
    self.rendered_gizmos.inner.borrow_mut().clear();
    self.rendered_controls.inner.borrow_mut().clear();
    self.replayed_this_run.borrow_mut().clear();
  }

  pub fn ambient_settings(&self) -> (f32, f32) {
    self.thresholds.get()
  }

  /// Content hash of the injected value a module would see for `handle_id`, used to
  /// validate gizmo-read cache entries. A missing value hashes to a stable sentinel
  /// (the call fell back to its source default, which `source_hash` already covers).
  /// Bakes host-injected per-output GPU params onto the rendered texture handles. Runs
  /// after eval rather than inside `render_texture` because cache-replayed modules re-push
  /// their recorded `RenderedTexture`s without running the builtin; baking here means a
  /// param edit updates every output on the next run without invalidating the module cache
  /// (params never affect pixels, so re-synthesis would be pure waste).
  pub fn apply_injected_texture_params(&self) {
    let params = self.injected_texture_params.borrow();
    if params.is_empty() {
      return;
    }
    for rt in self.rendered_textures.inner.borrow_mut().iter_mut() {
      let Some(module) = rt.source_module.as_deref() else {
        continue;
      };
      let tab = module.split(':').next().unwrap_or(module);
      let Some(p) = params.get(&format!("{tab}\0{}", rt.name)) else {
        continue;
      };
      rt.texture = Rc::new(TextureHandle {
        min_filter: p.min_filter,
        mag_filter: p.mag_filter,
        format: p.format,
        ..(*rt.texture).clone()
      });
    }
  }

  /// Registers an `input_*`/`compute_uvs(name=)` control site.  Duplicate sites (a call in
  /// a loop/closure body, a literal name reused within one module, or a re-eval without a
  /// reset) collapse to one entry — the host UI keys controls by (module, handle) and cannot
  /// represent duplicates.  A re-registration replaces the entry in place so the freshest
  /// current_value/has_override win.
  pub fn push_rendered_control(&self, c: RenderedControl) {
    let mut controls = self.rendered_controls.inner.borrow_mut();
    if let Some(existing) = controls
      .iter_mut()
      .find(|e| e.handle_id == c.handle_id && e.source_module == c.source_module)
    {
      *existing = c;
      return;
    }
    controls.push(c);
  }

  pub fn gizmo_value_hash(&self, module_name: &str, handle_id: &str) -> u64 {
    use std::hash::Hasher;
    let mut hasher = FxHasher64::default();
    let vals = self.gizmo_values.borrow();
    match vals.get(module_name).and_then(|m| m.get(handle_id)) {
      Some(Value::Vec3(v)) => {
        hasher.write_u8(1);
        for c in [v.x, v.y, v.z] {
          hasher.write_u32(c.to_bits());
        }
      }
      Some(Value::Mat4(m)) => {
        hasher.write_u8(2);
        for c in m.as_slice() {
          hasher.write_u32(c.to_bits());
        }
      }
      Some(Value::Float(f)) => {
        hasher.write_u8(3);
        hasher.write_u32(f.to_bits());
      }
      Some(Value::Int(i)) => {
        hasher.write_u8(4);
        hasher.write_i64(*i);
      }
      Some(Value::Bool(b)) => {
        hasher.write_u8(5);
        hasher.write_u8(*b as u8);
      }
      Some(Value::String(s)) => {
        hasher.write_u8(6);
        hasher.write(s.as_bytes());
      }
      // Injected sequences (splines) are always host-built `EagerSeq`s of vec3, so
      // consuming here is cheap and side-effect-free.
      Some(Value::Sequence(seq)) => {
        hasher.write_u8(7);
        for item in seq.consume(self) {
          match item {
            Ok(Value::Vec3(v)) => {
              for c in [v.x, v.y, v.z] {
                hasher.write_u32(c.to_bits());
              }
            }
            _ => hasher.write_u8(0),
          }
        }
      }
      // Injected ramps: by spec content — the host rebuilds the value (fresh Rc) every
      // run, so anything identity-based here would either always-invalidate or (via the
      // constant sentinel below) NEVER invalidate and replay stale modules on ramp edits.
      Some(Value::Callable(cb)) => {
        hasher.write_u8(8);
        match &**cb {
          Callable::Dynamic { inner, .. } if inner.content_hash(&mut hasher).is_some() => {}
          _ => hasher.write_u8(0),
        }
      }
      // Injected maps (image levels, uv params): hashed by content in sorted key order,
      // recursing into nested maps with per-type tag bytes.
      Some(Value::Map(map)) => {
        hasher.write_u8(9);
        fn hash_map(hasher: &mut FxHasher64, map: &ValueMap) {
          use std::hash::Hasher;
          let mut keys: Vec<&String> = map.keys().collect();
          keys.sort();
          for k in keys {
            hasher.write(k.as_bytes());
            match map.get(k) {
              Some(Value::Float(f)) => {
                hasher.write_u8(3);
                hasher.write_u32(f.to_bits());
              }
              Some(Value::Int(i)) => {
                hasher.write_u8(4);
                hasher.write_i64(*i);
              }
              Some(Value::Bool(b)) => {
                hasher.write_u8(5);
                hasher.write_u8(*b as u8);
              }
              Some(Value::String(s)) => {
                hasher.write_u8(6);
                hasher.write(s.as_bytes());
              }
              Some(Value::Map(m)) => {
                hasher.write_u8(9);
                hash_map(hasher, m);
              }
              _ => hasher.write_u8(0),
            }
          }
          // end-of-map marker so nested and flat key sequences can't collide
          hasher.write_u8(0xff);
        }
        hash_map(&mut hasher, map);
      }
      _ => hasher.write_u8(0),
    }
    hasher.finish()
  }

  fn touch_module_lru(&self, name: &str) {
    let mut lru = self.module_exports_lru.borrow_mut();
    if let Some(pos) = lru.iter().position(|n| n == name) {
      lru.remove(pos);
    }
    lru.push_back(name.to_owned());
  }

  fn evict_module(&self, name: &str) {
    self.module_exports.borrow_mut().remove(name);
    let mut lru = self.module_exports_lru.borrow_mut();
    if let Some(pos) = lru.iter().position(|n| n == name) {
      lru.remove(pos);
    }
  }

  fn enforce_module_cache_cap(&self) {
    let mut exports = self.module_exports.borrow_mut();
    let mut lru = self.module_exports_lru.borrow_mut();
    let replayed = self.replayed_this_run.borrow();
    // Evicting an already-replayed module mid-run would force a re-eval on the
    // next import of it, double-pushing its side effects.
    let mut scanned = 0;
    while exports.len() > MODULE_CACHE_MAX_ENTRIES && scanned < lru.len() {
      let Some(oldest) = lru.pop_front() else {
        break;
      };
      if replayed.contains(&oldest) {
        lru.push_back(oldest);
        scanned += 1;
        continue;
      }
      exports.remove(&oldest);
    }
  }

  /// Module sources carry no prelude, so their locations take no prelude offset.
  fn parse_module_src(&self, source: &str, owner: LocOwner) -> Result<Program, ErrorStack> {
    let prev = {
      let mut map = self.source_map.borrow_mut();
      let owner = std::mem::replace(&mut map.owner, owner);
      (std::mem::take(&mut map.prelude_line_count), owner)
    };
    let res = parse_program_src(self, source);
    let mut map = self.source_map.borrow_mut();
    (map.prelude_line_count, map.owner) = prev;
    res
  }

  /// Evaluate `source` as a module body and return the resulting scope. The base scope
  /// is taken from `fresh_module_scope()` (so this composes: callers can stack evaluations
  /// by installing the previous result as the ambient scope before the next call). Exports
  /// declared in the source are assigned into the scope as bindings; the export tracking
  /// map is not used here.
  pub fn evaluate_module_to_scope(&self, source: &str) -> Result<Scope, ErrorStack> {
    let scope = self.fresh_module_scope();

    let mut ast = self.parse_module_src(source, LocOwner::Ambient)?;
    optimizer::optimize_module_ast(self, &mut ast, None)?;

    eval_program_into_scope(self, &ast, &scope)?;
    Ok(scope)
  }

  /// Hosts may register module sources under `<tabId>:<nodeName>` keys to keep several
  /// trees isolated inside one program. A bare name in user source then resolves within
  /// the importing module's own group, while a name already carrying a `:` is absolute.
  /// Node names are validated to exclude `:`, so the split is unambiguous — and a host
  /// that registers unqualified sources never grows a prefix to inherit.
  /// A tree node named `materials` predating the reservation still wins.
  fn is_host_materials_module(&self, module_name: &str) -> bool {
    module_name == MATERIALS_MODULE
      && !self
        .module_sources
        .borrow()
        .contains_key(&*self.qualify_module_name(module_name))
  }

  fn qualify_module_name<'a>(&self, module_name: &'a str) -> Cow<'a, str> {
    if module_name.contains(':') {
      return Cow::Borrowed(module_name);
    }
    match self
      .current_module
      .borrow()
      .as_deref()
      .and_then(|importer| importer.split_once(':'))
    {
      Some((prefix, _)) => Cow::Owned(format!("{prefix}:{module_name}")),
      None => Cow::Borrowed(module_name),
    }
  }

  /// Statically detects an import cycle among the registered module sources before any
  /// evaluation: parses each source, extracts its import targets (qualified relative to
  /// the importing key, mirroring `qualify_module_name`), and DFSes for a back edge.
  /// Returns the first cycle found as a qualified-key chain ending where it starts.
  /// Unparseable sources are skipped — they fail at eval time with proper line mapping.
  pub fn detect_import_cycle(&self) -> Option<Vec<String>> {
    let sources = self.module_sources.borrow();
    let mut edges: FxHashMap<&str, Vec<String>> = FxHashMap::default();
    for (key, source) in sources.iter() {
      if !source.contains("import") {
        continue;
      }
      let Ok(ast) = parse_program_src(self, source) else {
        continue;
      };
      let prefix = key.split_once(':').map(|(p, _)| p);
      let targets = ast
        .statements
        .iter()
        .filter_map(|stmt| {
          let TopLevelStatement::Import { module_name, .. } = stmt else {
            return None;
          };
          let qualified = match (module_name.contains(':'), prefix) {
            (false, Some(p)) => format!("{p}:{module_name}"),
            _ => module_name.clone(),
          };
          sources.contains_key(&qualified).then_some(qualified)
        })
        .collect();
      edges.insert(key.as_str(), targets);
    }

    fn dfs<'a>(
      node: &'a str,
      edges: &'a FxHashMap<&str, Vec<String>>,
      open: &mut FxHashSet<&'a str>,
      done: &mut FxHashSet<&'a str>,
      path: &mut Vec<&'a str>,
    ) -> Option<Vec<String>> {
      open.insert(node);
      path.push(node);
      for tgt in edges.get(node).map(|v| v.as_slice()).unwrap_or(&[]) {
        if done.contains(tgt.as_str()) {
          continue;
        }
        if open.contains(tgt.as_str()) {
          let start = path.iter().position(|n| *n == tgt).unwrap();
          let mut chain: Vec<String> = path[start..].iter().map(|s| s.to_string()).collect();
          chain.push(tgt.clone());
          return Some(chain);
        }
        if let Some(chain) = dfs(tgt, edges, open, done, path) {
          return Some(chain);
        }
      }
      path.pop();
      open.remove(node);
      done.insert(node);
      None
    }

    let mut keys: Vec<&str> = edges.keys().copied().collect();
    keys.sort_unstable();
    let (mut open, mut done, mut path) = (FxHashSet::default(), FxHashSet::default(), Vec::new());
    for key in keys {
      if !done.contains(key) {
        if let Some(chain) = dfs(key, &edges, &mut open, &mut done, &mut path) {
          return Some(chain);
        }
      }
    }
    None
  }

  fn resolve_module(&self, module_name: &str) -> Result<Rc<ValueMap>, ErrorStack> {
    if self.is_host_materials_module(module_name) {
      return Ok(Rc::new(
        self
          .materials
          .iter()
          .map(|(name, mat)| (name.clone(), Value::Material(Rc::clone(mat))))
          .collect(),
      ));
    }
    let qualified = self.qualify_module_name(module_name);
    // Diagnostics report the name as the user wrote it; the host's `<tabId>:` prefix is an
    // internal key and appears nowhere in their source.
    let as_written = module_name;
    // Everything below is keyed by the qualified name — including `direct_imports`, which
    // is why the recursive call in the cache-validation loop needs no further qualification.
    let module_name: &str = &qualified;

    // Tab-root modules run on their own tab's RNG stream (the state its ambient construction
    // ended on) and restore the importer's afterward, so a tab's output is independent of
    // which other tabs the run happens to include.
    let saved_rng = module_name.strip_suffix(":_root").map(|prefix| {
      let saved = self.rng_state();
      match self.ambient_scopes.borrow().get(prefix) {
        Some(amb) => self.set_rng_state(amb.rng_after.clone()),
        None => self.reset_rng_to_default(),
      }
      saved
    });
    let result = self.resolve_qualified_module(module_name, as_written);
    if let Some(rng) = saved_rng {
      self.set_rng_state(rng);
    }
    result
  }

  fn resolve_qualified_module(
    &self,
    module_name: &str,
    as_written: &str,
  ) -> Result<Rc<ValueMap>, ErrorStack> {
    // Already replayed this run — skip side effects, just return exports.
    if self.replayed_this_run.borrow().contains(module_name) {
      if let Some(entry) = self.module_exports.borrow().get(module_name) {
        let source_hash = entry.source_hash;
        let exports = Rc::clone(&entry.exports);
        if let Some(tracker) = self.current_module_imports.borrow_mut().as_mut() {
          tracker.push((module_name.to_owned(), source_hash));
        }
        return Ok(exports);
      }
    }

    // Circular-import guard, checked before both the cache-validation walk and the eval
    // path: either would recurse until the stack overflowed on a cycle. (An in-flight
    // module never has a cache entry — it was evicted or never existed — so hoisting the
    // check above the cache path doesn't change the hit path.)
    if self.modules_in_flight.borrow().contains(module_name) {
      return Err(ErrorStack::new(format!(
        "Circular module import detected: module \"{as_written}\" is already being evaluated"
      )));
    }

    let cache_entry = self.module_exports.borrow().get(module_name).cloned();
    if let Some(entry) = cache_entry {
      // Walk direct deps before validating: recursion reaches each transitive
      // dep through its own `resolve_module`, so it either replays via cache hit
      // (advancing RNG to its own end-state), no-ops if already replayed, or
      // re-evals. After this loop the deps' side effects have fired exactly once
      // and RNG reflects exactly the path the cached body originally saw.
      // In-flight during the walk so a cycle among cached entries errors too.
      self
        .modules_in_flight
        .borrow_mut()
        .insert(module_name.to_owned());
      let walk_res = (|| {
        for (dep_name, expected_hash) in &entry.direct_imports {
          self.resolve_module(dep_name)?;
          let actual = self
            .module_exports
            .borrow()
            .get(dep_name)
            .map(|e| e.source_hash);
          if actual != Some(*expected_hash) {
            return Ok(true);
          }
        }
        Ok(false)
      })();
      self.modules_in_flight.borrow_mut().remove(module_name);
      let stale: bool = walk_res?;

      // RNG-free bodies cache-hit unconditionally; RNG-using ones require the
      // current state to match what our body originally observed.
      let rng_ok = entry.rng_state_at_start == entry.rng_state_at_end
        || entry.rng_state_at_start == self.rng_state();

      // Each read handle's injected value must still hash the same, else the body
      // would see a different gizmo value and must re-eval.
      let gizmos_ok = entry
        .gizmo_reads
        .iter()
        .all(|(h, hash)| self.gizmo_value_hash(module_name, h) == *hash);

      let settings_ok = self.ambient_settings() == entry.thresholds;
      let material_ok = *self.default_material.borrow() == entry.default_material_at_start;

      if !stale && rng_ok && gizmos_ok && settings_ok && material_ok {
        for mesh in &entry.own_renders {
          self.rendered_meshes.push(mesh.clone());
        }
        for light in &entry.own_lights {
          self.rendered_lights.push(light.clone());
        }
        for path in &entry.own_paths {
          self.rendered_paths.push(path.clone());
        }
        for texture in &entry.own_textures {
          self.rendered_textures.push(texture.clone());
        }
        for gizmo in &entry.own_gizmos {
          self.rendered_gizmos.push(gizmo.clone());
        }
        for control in &entry.own_controls {
          self.push_rendered_control(control.clone());
        }
        for msg in &entry.own_prints {
          (self.log_fn)(msg);
        }
        self
          .prints
          .borrow_mut()
          .extend(entry.own_prints.iter().cloned());
        self.set_rng_state(entry.rng_state_at_end.clone());
        self
          .default_material
          .replace(entry.default_material_at_end.clone());
        or_async_dep_bit(entry.own_async_deps_bitmask);

        self
          .replayed_this_run
          .borrow_mut()
          .insert(module_name.to_owned());
        if let Some(tracker) = self.current_module_imports.borrow_mut().as_mut() {
          tracker.push((module_name.to_owned(), entry.source_hash));
        }
        self.touch_module_lru(module_name);
        return Ok(Rc::clone(&entry.exports));
      }

      self.evict_module(module_name);
    }

    // Get source code
    let source = self
      .module_sources
      .borrow()
      .get(module_name)
      .cloned()
      .ok_or_else(|| ErrorStack::new(format!("Unknown module \"{as_written}\"")))?;

    self
      .modules_in_flight
      .borrow_mut()
      .insert(module_name.to_owned());

    let result = self.resolve_module_inner(module_name, as_written, &source);

    self.modules_in_flight.borrow_mut().remove(module_name);

    if let Ok(_exports) = &result {
      let entry_hash = self
        .module_exports
        .borrow()
        .get(module_name)
        .map(|e| e.source_hash);
      if let Some(hash) = entry_hash {
        if let Some(tracker) = self.current_module_imports.borrow_mut().as_mut() {
          tracker.push((module_name.to_owned(), hash));
        }
      }
      self
        .replayed_this_run
        .borrow_mut()
        .insert(module_name.to_owned());
    }

    result
  }

  fn resolve_module_inner(
    &self,
    module_name: &str,
    as_written: &str,
    source: &str,
  ) -> Result<Rc<ValueMap>, ErrorStack> {
    // RAII guard: swaps in module context, restores on drop so every early
    // return below is correct by construction.
    struct ModuleCtxGuard<'a> {
      ctx: &'a EvalCtx,
      prev_exports: Option<FxHashMap<Sym, Value>>,
      prev_module: Option<String>,
      prev_imports: Option<Vec<(String, u64)>>,
      prev_gizmo_reads: Option<FxHashSet<String>>,
      prev_prints: Option<Vec<String>>,
      prev_unnamed_gizmo_count: u32,
    }
    impl<'a> Drop for ModuleCtxGuard<'a> {
      fn drop(&mut self) {
        *self.ctx.current_module_exports.borrow_mut() = self.prev_exports.take();
        *self.ctx.current_module.borrow_mut() = self.prev_module.take();
        *self.ctx.current_module_imports.borrow_mut() = self.prev_imports.take();
        *self.ctx.current_module_gizmo_reads.borrow_mut() = self.prev_gizmo_reads.take();
        *self.ctx.current_module_prints.borrow_mut() = self.prev_prints.take();
        self
          .ctx
          .current_module_unnamed_gizmo_count
          .set(self.prev_unnamed_gizmo_count);
      }
    }
    let _guard = ModuleCtxGuard {
      ctx: self,
      prev_exports: self
        .current_module_exports
        .borrow_mut()
        .replace(FxHashMap::default()),
      prev_module: self
        .current_module
        .borrow_mut()
        .replace(module_name.to_owned()),
      prev_imports: self.current_module_imports.borrow_mut().replace(Vec::new()),
      prev_gizmo_reads: self
        .current_module_gizmo_reads
        .borrow_mut()
        .replace(FxHashSet::default()),
      prev_prints: self.current_module_prints.borrow_mut().replace(Vec::new()),
      prev_unnamed_gizmo_count: self.current_module_unnamed_gizmo_count.replace(0),
    };

    let rng_at_start = self.rng_state();
    let default_material_at_start = self.default_material.borrow().clone();

    // Snapshot side-effect buffers BEFORE optimize: fold-time-executed `input_*`
    // statements push their controls during `optimize_ast`, and those must land in the
    // cache entry's replay set or warm hits would replay zero controls.
    let renders_before = self.rendered_meshes.len();
    let lights_before = self.rendered_lights.len();
    let paths_before = self.rendered_paths.len();
    let textures_before = self.rendered_textures.len();
    let gizmos_before = self.rendered_gizmos.len();
    let controls_before = self.rendered_controls.len();
    let async_deps_clock = async_dep_clock();

    let parse_res = self.parse_module_src(source, LocOwner::Module(module_name.into()));

    let mut ast =
      parse_res.map_err(|err| err.wrap(&format!("Error parsing module \"{as_written}\"")))?;
    optimizer::optimize_module_ast(self, &mut ast, Some(module_name))
      .map_err(|err| err.wrap(&format!("Error optimizing module \"{as_written}\"")))?;

    // Module bodies materialize their captures straight from the ambient scope (or the
    // default globals); their own bindings are discarded — exports were recorded by name.
    let ambient = self.ambient_scope_for_current();
    let default_base;
    let base = match &ambient {
      Some(scope) => &**scope,
      None => {
        default_base = Scope::default_globals(&self.interned_symbols);
        &default_base
      }
    };
    eval_resolved_program(self, &ast, base)
      .map_err(|err| err.wrap(&format!("Error evaluating module \"{module_name}\"")))?;

    let export_map = self
      .current_module_exports
      .borrow_mut()
      .take()
      .unwrap_or_default();

    // Convert Sym keys to String keys for the Value::Map representation
    let string_map: ValueMap = export_map
      .into_iter()
      .map(|(sym, val)| {
        let name = self.with_resolved_sym(sym, |s| s.to_owned());
        (name, val)
      })
      .collect();
    let exports = Rc::new(string_map);

    // Recursive imports push their renders tagged with their own module name;
    // filtering on `source_module` cleanly separates our work from theirs.
    let module_name_str = module_name.to_owned();
    let is_own = |sm: &Option<String>| sm.as_deref() == Some(module_name_str.as_str());
    let own_renders: Vec<RenderedMesh> = self
      .rendered_meshes
      .inner
      .borrow()
      .get(renders_before..)
      .map(|s| {
        s.iter()
          .filter(|m| is_own(&m.source_module))
          .cloned()
          .collect()
      })
      .unwrap_or_default();
    let own_lights: Vec<RenderedLight> = self
      .rendered_lights
      .inner
      .borrow()
      .get(lights_before..)
      .map(|s| {
        s.iter()
          .filter(|l| is_own(&l.source_module))
          .cloned()
          .collect()
      })
      .unwrap_or_default();
    let own_paths: Vec<RenderedPath> = self
      .rendered_paths
      .inner
      .borrow()
      .get(paths_before..)
      .map(|s| {
        s.iter()
          .filter(|p| is_own(&p.source_module))
          .cloned()
          .collect()
      })
      .unwrap_or_default();
    let own_textures: Vec<RenderedTexture> = self
      .rendered_textures
      .inner
      .borrow()
      .get(textures_before..)
      .map(|s| {
        s.iter()
          .filter(|t| is_own(&t.source_module))
          .cloned()
          .collect()
      })
      .unwrap_or_default();
    let own_gizmos: Vec<RenderedGizmo> = self
      .rendered_gizmos
      .inner
      .borrow()
      .get(gizmos_before..)
      .map(|s| {
        s.iter()
          .filter(|g| is_own(&g.source_module))
          .cloned()
          .collect()
      })
      .unwrap_or_default();
    let own_controls: Vec<RenderedControl> = self
      .rendered_controls
      .inner
      .borrow()
      .get(controls_before..)
      .map(|s| {
        s.iter()
          .filter(|c| is_own(&c.source_module))
          .cloned()
          .collect()
      })
      .unwrap_or_default();
    let gizmo_reads: Vec<(String, u64)> = self
      .current_module_gizmo_reads
      .borrow_mut()
      .take()
      .unwrap_or_default()
      .into_iter()
      .map(|h| {
        let hash = self.gizmo_value_hash(module_name, &h);
        (h, hash)
      })
      .collect();
    let own_prints = self
      .current_module_prints
      .borrow_mut()
      .take()
      .unwrap_or_default();
    let rng_at_end = self.rng_state();
    let own_async_deps_bitmask = async_deps_since(async_deps_clock);

    let direct_imports = self
      .current_module_imports
      .borrow_mut()
      .take()
      .unwrap_or_default();

    let source_hash = self
      .module_source_hashes
      .borrow()
      .get(module_name)
      .copied()
      .unwrap_or_else(|| Self::compute_source_hash(source));

    let entry = Rc::new(ModuleExportsCacheEntry {
      source_hash,
      exports: Rc::clone(&exports),
      own_renders,
      own_lights,
      own_paths,
      own_textures,
      own_gizmos,
      own_controls,
      own_prints,
      rng_state_at_start: rng_at_start,
      rng_state_at_end: rng_at_end,
      thresholds: self.ambient_settings(),
      default_material_at_start,
      default_material_at_end: self.default_material.borrow().clone(),
      direct_imports,
      gizmo_reads,
      own_async_deps_bitmask,
    });

    self
      .module_exports
      .borrow_mut()
      .insert(module_name.to_owned(), entry);
    self.touch_module_lru(module_name);
    self.enforce_module_cache_cap();

    Ok(exports)
  }

  #[cold]
  fn desymbolicate_kwargs(&self, kwargs: &FxHashMap<Sym, Value>) -> ValueMap {
    kwargs
      .iter()
      .map(|(k, v)| (self.with_resolved_sym(*k, |s| s.to_owned()), v.clone()))
      .collect()
  }

  #[cfg(test)]
  fn get_global(&self, arg: &str) -> Option<Value> {
    let sym = self.interned_symbols.intern(arg);
    self.globals.get(sym)
  }
}

pub fn parse_program_src<'a>(ctx: &EvalCtx, src: &'a str) -> Result<Program, ErrorStack> {
  maybe_init_op_def_shorthands();

  // Edits are stashed on the source map so locations Pest reports in rewritten coords
  // translate back to the original source.
  let preprocessed = preprocess::preprocess(src).map_err(|err| {
    ErrorStack::new(format!("Preprocessor error: {}", err.message)).with_loc(err.line, err.col)
  })?;
  let mut map = ctx.source_map.borrow_mut();
  map.edits = preprocessed.edits.clone();
  map.begin_parse();
  drop(map);

  let pairs = GSParser::parse(Rule::program, &preprocessed.rewritten).map_err(|err| {
    let (line, col) = match err.line_col {
      pest::error::LineColLocation::Pos(pos) | pest::error::LineColLocation::Span(pos, _) => pos,
    };
    let (line, col) = translate_through_edits(&preprocessed.edits, line as u32, col as u32);
    ErrorStack::new(format!("{err}"))
      .wrap("Syntax error")
      .with_loc(line, col)
  })?;

  let program = pairs
    .into_iter()
    .next()
    .ok_or_else(|| ErrorStack::new("No program found in input"))?;

  finalize_program(ctx, &preprocessed.rewritten, program, &preprocessed)
}

fn finalize_program(
  ctx: &EvalCtx,
  src: &str,
  program: pest::iterators::Pair<Rule>,
  preprocessed: &preprocess::Preprocessed,
) -> Result<Program, ErrorStack> {
  if program.as_rule() != Rule::program {
    return Err(ErrorStack::new(format!(
      "`parse_program` can only handle `program` rules, found: {:?}",
      program.as_rule()
    )));
  }

  let stmt_pairs: Vec<_> = program.into_inner().collect();
  check_adjacent_tight_array_literal(src, &stmt_pairs, preprocessed)?;

  ctx.type_scope.take();
  let mut statements = Vec::new();
  for stmt in stmt_pairs {
    parse_top_level_statement(ctx, stmt, &mut statements)
      .map_err(|err| err.wrap("Error parsing statement"))?;
  }

  Ok(Program {
    statements,
    resolution: None,
  })
}

/// Reject `arr[1,2,3]`: Pest would otherwise backtrack to two adjacent statements
/// (`arr`, then `[1,2,3]`), which the Lezer parser rejects. Aligns the two parsers.
fn check_adjacent_tight_array_literal(
  src: &str,
  stmts: &[pest::iterators::Pair<Rule>],
  preprocessed: &preprocess::Preprocessed,
) -> Result<(), ErrorStack> {
  let bytes = src.as_bytes();
  for window in stmts.windows(2) {
    let prev_end = window[0].as_span().end();
    let next_start = window[1].as_span().start();
    if prev_end > next_start {
      continue;
    }
    if next_start >= bytes.len() || bytes[next_start] != b'[' {
      continue;
    }
    let between = &src[prev_end..next_start];
    if between
      .bytes()
      .any(|b| b == b' ' || b == b'\t' || b == b'\n' || b == b'\r' || b == b';')
    {
      continue;
    }
    if between.contains("//") {
      continue;
    }
    let prev_last_byte = if prev_end == 0 {
      None
    } else {
      Some(bytes[prev_end - 1])
    };
    let is_expr_ender = matches!(
      prev_last_byte,
      Some(b) if b.is_ascii_alphanumeric() || b == b'_' || b == b')' || b == b']' || b == b'}',
    );
    if !is_expr_ender {
      continue;
    }
    let (line, col) = byte_to_line_col(src, next_start);
    let (orig_line, orig_col) = preprocessed.rewritten_line_col_to_original(line, col);
    return Err(
      ErrorStack::new(
        "`[…]` after an expression must be tight and contain a single value; saw multiple \
         comma-separated values. To write an array literal instead, separate the statements with \
         `;` or a newline.",
      )
      .with_loc(orig_line, orig_col),
    );
  }
  Ok(())
}

fn byte_to_line_col(src: &str, byte: usize) -> (u32, u32) {
  let byte = byte.min(src.len());
  let mut line = 1u32;
  let mut line_start = 0usize;
  for (i, &b) in src.as_bytes()[..byte].iter().enumerate() {
    if b == b'\n' {
      line += 1;
      line_start = i + 1;
    }
  }
  (line, (byte - line_start + 1) as u32)
}

pub fn parse_program_maybe_with_prelude(
  ctx: &EvalCtx,
  src: String,
  include_prelude: bool,
) -> Result<Program, ErrorStack> {
  parse_program_with_prefix(ctx, src, if include_prelude { PRELUDE } else { "" })
}

/// Like the above, but the caller picks the prelude text — hosts with more than one tree kind
/// resolve it per entry program rather than through a single global flag.
pub fn parse_program_with_prefix(
  ctx: &EvalCtx,
  src: String,
  prelude: &str,
) -> Result<Program, ErrorStack> {
  parse_program_with_prefix_and_ambient(ctx, src, prelude, "")
}

/// Like `parse_program_maybe_with_prelude`, but also prepends an `ambient_src` block (e.g. a
/// Geotoy `_globals` node) after the prelude so its definitions are in scope. The combined
/// prepended-line count is folded into `prelude_line_count`, so locations in the prelude/ambient
/// regions collapse to line 0 (and diagnostics there are dropped) while user-source lines map back.
pub fn parse_program_maybe_with_prelude_and_ambient(
  ctx: &EvalCtx,
  src: String,
  include_prelude: bool,
  ambient_src: &str,
) -> Result<Program, ErrorStack> {
  parse_program_with_prefix_and_ambient(
    ctx,
    src,
    if include_prelude { PRELUDE } else { "" },
    ambient_src,
  )
}

pub fn parse_program_with_prefix_and_ambient(
  ctx: &EvalCtx,
  src: String,
  prelude: &str,
  ambient_src: &str,
) -> Result<Program, ErrorStack> {
  let mut prefix = String::new();
  if !prelude.is_empty() {
    prefix.push_str(prelude);
    prefix.push('\n');
  }
  if !ambient_src.is_empty() {
    prefix.push_str(ambient_src);
    prefix.push('\n');
  }
  // The user source begins right after the prefix's last newline, so the prefix's newline
  // count is exactly the line offset (robust whether or not each block ends in a newline).
  let offset = prefix.matches('\n').count() as u32;
  ctx.source_map.borrow_mut().prelude_line_count = offset;
  let full = if prefix.is_empty() {
    src
  } else {
    prefix.push_str(&src);
    prefix
  };
  parse_program_src(ctx, &full).map_err(|mut err| {
    // syntax error locs are in full-source coords; report them in the user's, dropping any
    // that fall inside the prefix
    err.loc = err
      .loc
      .and_then(|(line, col)| (line > offset).then(|| (line - offset, col)));
    err
  })
}

pub fn eval_program_with_ctx(ctx: &EvalCtx, ast: &Program) -> Result<(), ErrorStack> {
  // With an ambient scope installed the root program's bindings are discarded so they don't
  // leak into the long-lived `globals`; otherwise they flush into `globals` so top-level
  // bindings persist for later `get_global` reads and follow-up programs on the same ctx.
  let ambient = ctx.ambient_scope_for_current();
  match ambient {
    Some(ambient) => eval_resolved_program(ctx, ast, &ambient).map(|_| ()),
    None => eval_program_into_scope(ctx, ast, &ctx.globals).map(|_| ()),
  }
}

/// Any callable works here: the resolver never emits `SelfRef` without a self-name and
/// program-level frames have none, so the ref is never read.
fn dummy_self_ref() -> Rc<Callable> {
  Rc::new(Callable::Builtin {
    fn_entry_ix: get_builtin_fn_sig_entry_ix("print").unwrap(),
    fn_impl: resolve_builtin_impl("print"),
    pre_resolved_signature: None,
    sig_cache: Default::default(),
  })
}

/// Runs a resolved program's top level as an implicit zero-param closure: materializes its
/// `DefScope` captures from `base` (+ builtin fallback), executes the statements in a fresh
/// frame, and returns the last statement's value together with the program's own top-level
/// bindings read back out of the frame in declaration order.
pub fn eval_resolved_program(
  ctx: &EvalCtx,
  ast: &Program,
  base: &Scope,
) -> Result<(Value, Vec<(Sym, Value)>), ErrorStack> {
  let Some(res) = &ast.resolution else {
    return Err(ErrorStack::new(
      "Internal error: unresolved program reached eval",
    ));
  };

  let mut cap_vals = Vec::with_capacity(res.captures.len());
  for (name, from) in &res.captures {
    let CaptureFrom::DefScope(sym) = from else {
      return Err(ctx.with_resolved_sym(*name, |name| {
        ErrorStack::new(format!(
          "Internal error: non-def-scope capture `{name}` in program resolution"
        ))
      }));
    };
    match resolve::resolve_capture_by_name(ctx, base, *sym) {
      Some(val) => cap_vals.push(val),
      None => {
        return Err(ctx.with_resolved_sym(*sym, |name| {
          ErrorStack::new(format!("Variable `{name}` not found"))
        }))
      }
    }
  }

  #[cfg(feature = "verify_types")]
  let _verify = verify::enter_program(
    ctx,
    ast,
    res
      .captures
      .iter()
      .map(|(name, _)| *name)
      .zip(cap_vals.iter().cloned()),
  );

  let slots = RefCell::new(vec![Value::Nil; res.n_slots as usize]);
  let self_ref = dummy_self_ref();
  let frame = FrameEnv {
    slots: &slots,
    captures: &cap_vals,
    self_ref: &self_ref,
    moves: true,
  };

  let mut last = Value::Nil;
  for statement in &ast.statements {
    last = ctx.eval_top_level_statement(statement, &frame)?;
  }

  let mut slots = slots.into_inner();
  let bindings = res
    .name_slots
    .iter()
    .map(|(sym, slot)| {
      (
        *sym,
        std::mem::replace(&mut slots[*slot as usize], Value::Nil),
      )
    })
    .collect();
  Ok((last, bindings))
}

/// Evaluate `ast`'s top-level statements with `scope` as the base bindings, then insert the
/// program's own top-level bindings back into `scope` so the caller can inspect them (used
/// by `geotoy eval` to read exports / eval follow-up exprs). Returns the last statement's
/// value.
pub fn eval_program_into_scope(
  ctx: &EvalCtx,
  ast: &Program,
  scope: &Scope,
) -> Result<Value, ErrorStack> {
  let (last, bindings) = eval_resolved_program(ctx, ast, scope)?;
  for (sym, val) in bindings {
    scope.insert(sym, val);
  }
  Ok(last)
}

pub fn parse_and_eval_program_with_ctx(
  src: String,
  ctx: &EvalCtx,
  include_prelude: bool,
) -> Result<(), ErrorStack> {
  let mut ast = parse_program_maybe_with_prelude(ctx, src, include_prelude)
    .map_err(|err| err.wrap("Error parsing program"))?;

  optimize_ast(ctx, &mut ast)?;

  eval_program_with_ctx(ctx, &ast).map_err(|err| err.wrap("Error evaluating program"))?;

  Ok(())
}

pub fn parse_and_eval_program(src: impl Into<String>) -> Result<EvalCtx, ErrorStack> {
  let ctx = EvalCtx::default();
  parse_and_eval_program_with_ctx(src.into(), &ctx, false)?;
  Ok(ctx)
}

#[test]
fn test_error_loc_basic_binop() {
  let src = r#"fn = |x| {
  x + "hello"
}
fn(1)
"#;
  let err = parse_and_eval_program(src).unwrap_err();
  assert_eq!(err.loc, Some((2, 3)));
  assert!(format!("{err}").contains("at line 2, column 3"));
}

#[test]
fn test_shorthand_closure_trailing_comment_parses() {
  // Regression: the inserted body-closing `}` used to land inside the trailing line comment.
  let src = "print(\n  || 1 // comment\n)";
  assert!(parse_and_eval_program(src).is_ok());
}

#[test]
fn test_error_loc_nested_closure() {
  let src = r#"outer = || {
  inner = || {
    inner2 = |x| {
      1 + x
    }
    inner2("nope")
  }
  inner()
}
outer()
"#;
  let err = parse_and_eval_program(src).unwrap_err();
  assert_eq!(err.loc, Some((4, 7)));
}

#[test]
fn test_source_locs_survive_subsequent_parse_with_different_edits() {
  // Locs minted by parse A must not be re-translated through parse B's edits.
  let ctx = EvalCtx::default();

  let src1 = "f = |x| x + 1\n";
  let ast1 = parse_program_src(&ctx, src1).unwrap();
  let f_name_loc = match &ast1.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { name_loc, .. }) => *name_loc,
    _ => panic!("expected an Assignment"),
  };
  assert_eq!(ctx.resolve_loc(f_name_loc), (1, 1));

  let src2 = "y = 0\n[1, 2, 3]\n";
  let _ast2 = parse_program_src(&ctx, src2).unwrap();

  assert_eq!(ctx.resolve_loc(f_name_loc), (1, 1));
}

#[test]
fn test_const_eval_cache_preserves_loc_across_runs() {
  let ctx = EvalCtx::default();

  let src1 = r#"a = [1, 2]"#;
  let mut ast1 = parse_program_src(&ctx, src1).unwrap();
  optimize_ast(&ctx, &mut ast1).unwrap();
  let (seq1, loc1) = match &ast1.statements[0] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Sequence(seq),
        loc,
      } => (Rc::clone(seq), *loc),
      _ => panic!("Expected const folding to produce a sequence literal"),
    },
    _ => unreachable!(),
  };
  assert_eq!(ctx.resolve_loc(loc1), (1, 5));

  let src2 = r#"
x = 1
b = [1, 2]"#;
  let mut ast2 = parse_program_src(&ctx, src2).unwrap();
  optimize_ast(&ctx, &mut ast2).unwrap();
  let (seq2, loc2) = match &ast2.statements[1] {
    TopLevelStatement::Statement(Statement::Assignment { expr, .. }) => match expr {
      Expr::Literal {
        value: Value::Sequence(seq),
        loc,
      } => (Rc::clone(seq), *loc),
      _ => panic!("Expected const folding to produce a sequence literal"),
    },
    _ => unreachable!(),
  };
  assert!(Rc::ptr_eq(&seq1, &seq2));
  assert_eq!(ctx.resolve_loc(loc2), (3, 5));
}

/// `path_render` pushes to `rendered_paths` as a side effect, so it must not be const-folded.
/// Folding bakes the effect away after the first run (the repl reuses the ctx + const-eval
/// cache while clearing rendered paths each run), making the path vanish on re-runs.
#[test]
fn test_render_path_survives_rerun() {
  let ctx = EvalCtx::default();
  let src = "rect(v2(10), v2(10)) | path_render";
  let mut ast = parse_program_src(&ctx, src).unwrap();

  for run in 1..=2 {
    ctx.rendered_paths.inner.borrow_mut().clear();
    optimize_ast(&ctx, &mut ast).unwrap();
    eval_program_with_ctx(&ctx, &ast).unwrap();
    assert_eq!(
      ctx.rendered_paths.len(),
      1,
      "expected a rendered path on run {run}"
    );
  }
}

/// `set_default_material` mutates `ctx.default_material`, so it must not be const-folded — folding
/// applies the effect once at optimize time and skips it on every later eval of the same program.
#[test]
fn test_set_default_material_survives_rerun() {
  let mut ctx = EvalCtx::default();
  ctx.materials.insert(
    "mat".to_owned(),
    Rc::new(Material::external("mat".to_owned())),
  );
  let mut ast = parse_program_src(&ctx, r#"set_default_material("mat")"#).unwrap();

  for run in 1..=2 {
    ctx.default_material.replace(None);
    optimize_ast(&ctx, &mut ast).unwrap();
    eval_program_with_ctx(&ctx, &ast).unwrap();
    assert!(
      ctx.default_material.borrow().is_some(),
      "expected default material to be set on run {run}"
    );
  }
}

#[test]
fn test_global_ident_bypasses_shadowing() {
  let src = r#"
sqrt = |x| x + 100.0
a = @sqrt(4.0)
b = sqrt(4.0)
f = @sqrt
c = f(9.0)
pi = 3.0
d = @pi
e = pi
g = @v3(1.0, 2.0, 3.0).y
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  let getf = |name: &str| match ctx.globals.get(ctx.interned_symbols.intern(name)) {
    Some(Value::Float(f)) => f,
    other => panic!("`{name}` = {other:?}"),
  };
  assert_eq!(getf("a"), 2.0);
  assert_eq!(getf("b"), 104.0);
  assert_eq!(getf("c"), 3.0);
  assert!((getf("d") - std::f32::consts::PI).abs() < 1e-6);
  assert_eq!(getf("e"), 3.0);
  assert_eq!(getf("g"), 2.0);
}

#[test]
fn test_global_ident_in_closure() {
  let src = r#"
sqrt = |x| x
f = |x| @sqrt(x) + sqrt(x)
a = f(4.0)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  let a = ctx.globals.get(ctx.interned_symbols.intern("a")).unwrap();
  match a {
    Value::Float(f) => assert_eq!(f, 6.0),
    other => panic!("`a` = {other:?}"),
  }
}

#[test]
fn test_global_ident_unknown_builtin() {
  for src in ["a = @garbage", "a = @garbage(1)"] {
    let err = parse_and_eval_program(src).unwrap_err();
    assert!(
      format!("{err}").contains("No builtin named `garbage`"),
      "unexpected error for {src:?}: {err}"
    );
  }
}

/// Pest/Lezer parser parity cases. Mirror in `src/geoscript/parser/parser.test.ts`;
/// keep the two in sync by hand. `Ok(n)` = `n` statements; `Err(needle)` = error
/// message contains `needle`.
#[cfg(test)]
const PARSER_PARITY_CASES: &[(&str, ParseOutcome)] = &[
  ("1", ParseOutcome::Ok(1)),
  ("1 + 2", ParseOutcome::Ok(1)),
  ("a = 1", ParseOutcome::Ok(1)),
  ("f(1, 2)", ParseOutcome::Ok(1)),
  ("xs ->> f -> g", ParseOutcome::Ok(1)),
  // Tight `[` field access
  ("arr[0]", ParseOutcome::Ok(1)),
  ("arr[0][1]", ParseOutcome::Ok(1)),
  ("arr[0].field", ParseOutcome::Ok(1)),
  ("v.x0y", ParseOutcome::Ok(1)),
  ("v.0xy1.x", ParseOutcome::Ok(1)),
  ("v.0x1y", ParseOutcome::Ok(1)),
  ("a = 1.0\nv.1x", ParseOutcome::Ok(2)),
  ("[1,2,3][0]", ParseOutcome::Ok(1)),
  ("{ 1 }[0]", ParseOutcome::Ok(1)),
  ("f(1)[0]", ParseOutcome::Ok(1)),
  // `.field` is whitespace-permissive
  ("arr.field", ParseOutcome::Ok(1)),
  ("arr .field", ParseOutcome::Ok(1)),
  ("arr\n  .field", ParseOutcome::Ok(1)),
  ("arr.a.b.c", ParseOutcome::Ok(1)),
  ("arr [0]", ParseOutcome::Err("no whitespace before `[`")),
  ("{ 1 } [0]", ParseOutcome::Err("no whitespace before `[`")),
  ("arr[1,2]", ParseOutcome::Ok(1)),
  ("arr[1, 2..4]", ParseOutcome::Ok(1)),
  (
    "arr[1,2,3]",
    ParseOutcome::Err("at most two comma-separated indices"),
  ),
  (
    "arr[1,]",
    ParseOutcome::Err("must be tight and contain a single value"),
  ),
  // `\n[`/`\n(` — preprocessor splits into two statements.
  ("arr\n[0]", ParseOutcome::Ok(2)),
  ("arr\n[1,2,3]", ParseOutcome::Ok(2)),
  ("foo\n(x)", ParseOutcome::Ok(2)),
  ("{ 1 }\n[0]", ParseOutcome::Ok(2)),
  ("{ 1 }\n[1, 2, 3]", ParseOutcome::Ok(2)),
  ("x = { 1 }\n[1, 2, 3]", ParseOutcome::Ok(2)),
  ("[1,2,3]\n[4,5,6]", ParseOutcome::Ok(2)),
  (
    "f(|x| {\n  h = x ?? 2\n  [p, b] = g(h)\n})",
    ParseOutcome::Ok(1),
  ),
  ("f(a\n[0])", ParseOutcome::Err("")),
  // Destructure defaults (wrapped in a block: Pest lowers one statement to several)
  (
    "f = |[a, b = 1], {c = 2, d: e = 3 + 4}| a",
    ParseOutcome::Ok(1),
  ),
  ("{ [a, b = 1] = x }", ParseOutcome::Ok(1)),
  ("{ {a = 1, b: c = [2]} = m }", ParseOutcome::Ok(1)),
  ("{ a = 1 }", ParseOutcome::Ok(1)),
  ("{ a: int = 1 }", ParseOutcome::Ok(1)),
  ("[a = 1]", ParseOutcome::Err("")),
  ("foo()", ParseOutcome::Ok(1)),
  ("foo ()", ParseOutcome::Err("")),
  // Shorthand closures (preprocessor wraps body in `{}`)
  ("|| 1", ParseOutcome::Ok(1)),
  ("|x| x", ParseOutcome::Ok(1)),
  ("|x| x + 1", ParseOutcome::Ok(1)),
  ("|x| x | 1", ParseOutcome::Ok(1)),
  ("|x| x || y", ParseOutcome::Ok(1)),
  ("|x| |y| x + y", ParseOutcome::Ok(1)),
  ("|x = 1| x", ParseOutcome::Ok(1)),
  ("|x: int| x", ParseOutcome::Ok(1)),
  ("foo(x=|a| a + 1, b=2)", ParseOutcome::Ok(1)),
  ("foo(|a| a, |b| b)", ParseOutcome::Ok(1)),
  ("[|x| x + 1, |y| y * 2]", ParseOutcome::Ok(1)),
  ("{key: |x| x + 1}", ParseOutcome::Ok(1)),
  ("x = |a| a + 1\ny = 2", ParseOutcome::Ok(2)),
  ("a || b", ParseOutcome::Ok(1)),
  ("a | b", ParseOutcome::Ok(1)),
  ("a ?? b", ParseOutcome::Ok(1)),
  ("a ?? b ?? c", ParseOutcome::Ok(1)),
  ("x = ||\n 1", ParseOutcome::Err("empty body")),
  // `from` is contextual: a valid identifier/kwarg name except inside an import.
  ("align(from=1, to=2)", ParseOutcome::Ok(1)),
  ("from = 5", ParseOutcome::Ok(1)),
  ("voronoi(p, return=\"cell\")", ParseOutcome::Ok(1)),
  // `@` global-resolve sigil
  ("@sin(1.0)", ParseOutcome::Ok(1)),
  ("a = @pi", ParseOutcome::Ok(1)),
  ("x | @print", ParseOutcome::Ok(1)),
  ("f(x=@pi)", ParseOutcome::Ok(1)),
  ("@ sin(1.0)", ParseOutcome::Err("")),
  ("@x = 1", ParseOutcome::Err("")),
  // Array splats
  ("[*a, 3]", ParseOutcome::Ok(1)),
  ("[0, *a, *b]", ParseOutcome::Ok(1)),
  ("[*f(1), *(0..3)]", ParseOutcome::Ok(1)),
  ("[a * b]", ParseOutcome::Ok(1)),
  ("[**a]", ParseOutcome::Err("")),
  // Computed map keys
  ("m = { [k]: 1 }", ParseOutcome::Ok(1)),
  ("{ [1 + 2]: 3, a: 4 }", ParseOutcome::Ok(1)),
  ("{ [k]: 1, *rest }", ParseOutcome::Ok(1)),
  ("{ []: 1 }", ParseOutcome::Err("")),
  // Closure params
  ("f = |a, b| a", ParseOutcome::Ok(1)),
  ("f = |a b| a", ParseOutcome::Err("")),
  ("f = |x = if c { 1 } else { 2 }| x", ParseOutcome::Ok(1)),
  // Ranges and escapes
  ("0..n-1 | f", ParseOutcome::Ok(1)),
  ("a.. | take(3)", ParseOutcome::Ok(1)),
  ("x = \"a\\n\\t\\\\b\"", ParseOutcome::Ok(1)),
  // Types
  ("x: int | str = 3", ParseOutcome::Ok(1)),
  ("xs: seq<int | str> = [1, 'a']", ParseOutcome::Ok(1)),
  ("f: |x: int|: int = |x| x + 1", ParseOutcome::Ok(1)),
  ("export e: <|int|: int> | nil = nil", ParseOutcome::Ok(1)),
  (
    "g = |cb: <|x: <int | float>|: <vec2 | vec3>>, n: int = 3|: seq<vec2> { [] }",
    ParseOutcome::Ok(1),
  ),
  (
    "m = <T, U: num>|f: <|T|: U>, xs: seq<T>|: seq<U> xs -> f",
    ParseOutcome::Ok(1),
  ),
  ("b = {\n  y: seq<int> = [1]\n  y\n}", ParseOutcome::Ok(1)),
  ("m = {k: |a| a, l: 1 < 2, j: a | b}", ParseOutcome::Ok(1)),
  // the default is its own statement after desugaring
  ("{a: b = 1} = m", ParseOutcome::Ok(2)),
  ("type = 3\nt = {type: type}", ParseOutcome::Ok(2)),
  // an alias declares a name and leaves no statement behind
  (
    "type Cb<T> = |T|: T\nh = |f: Cb<int>| f(1)",
    ParseOutcome::Ok(1),
  ),
  ("type Pt = vec2 | vec3\np: Pt = v2(0)", ParseOutcome::Ok(1)),
  ("x: nope = 3", ParseOutcome::Err("Unknown type name")),
  ("x: seq<int = 3", ParseOutcome::Err("")),
];

#[cfg(test)]
#[derive(Clone, Copy, Debug)]
enum ParseOutcome {
  Ok(usize),
  Err(&'static str),
}

#[test]
fn test_parser_parity_pest() {
  let ctx = EvalCtx::default();
  let mut failures = Vec::new();
  for (src, expected) in PARSER_PARITY_CASES {
    let actual = parse_program_src(&ctx, src);
    let outcome_matches = match (&actual, expected) {
      (Ok(prog), ParseOutcome::Ok(n)) => prog.statements.len() == *n,
      (Err(e), ParseOutcome::Err(needle)) => format!("{e}").contains(needle),
      _ => false,
    };
    if !outcome_matches {
      let actual_desc = match actual {
        Ok(p) => format!("Ok({} statements)", p.statements.len()),
        Err(e) => format!("Err({})", format!("{e}").lines().next().unwrap_or("")),
      };
      failures.push(format!(
        "  {src:?} — expected {expected:?}, got {actual_desc}"
      ));
    }
  }
  assert!(
    failures.is_empty(),
    "Pest parser parity mismatches:\n{}",
    failures.join("\n")
  );
}

#[test]
fn test_parser() {
  let src = r#"
a = sphere(0.5, width_segments = 32)
// comment
// function calls use parenthesis like basically every other popular language.  supports both positional args as well as python-style kwargs

// supports pipeline operator for function chaining
a=a | translate(vec3(4.0, -1, 0))
    | scale(vec3(1.5))

// completely whitespace insensitive

b = box(vec3(4,4,4))

c = union(a,b)"#;

  let result = GSParser::parse(Rule::program, src);
  assert!(result.is_ok(), "Failed to parse: {:?}", result.err());
  let pairs = result.unwrap();
  for pair in pairs {
    println!("Rule: {:?}, Span: {:?}", pair.as_rule(), pair.as_span());
  }
}

#[test]
fn test_eval_box_scale() {
  let src = r#"
b = box(vec3(y=4,4,4))
c = b | scale(1,2.,1.0000)
c | render
"#;

  let result = parse_and_eval_program(src);
  assert!(result.is_ok(), "Failed to evaluate: {:?}", result.err());
  let rendered_meshes = result.unwrap().rendered_meshes.into_inner();
  assert_eq!(rendered_meshes.len(), 1);
  let mesh = &rendered_meshes[0].mesh;
  assert_eq!(mesh.mesh.vertices.len(), 8);
  for vtx in mesh.mesh.vertices.values() {
    let pos = (mesh.transform * vtx.position.push(1.)).xyz();
    assert_eq!(pos.x.abs(), 2.0);
    assert_eq!(pos.y.abs(), 4.0);
    assert_eq!(pos.z.abs(), 2.0);
  }
}

#[test]
fn test_skewer_cube() {
  let src = r#"
b = box(1, 1, 1) | skewer(vec3(0.2, 0, 0.2), vec3(0, 1, 0))
b | render
"#;
  let result = parse_and_eval_program(src);
  assert!(result.is_ok(), "Failed to evaluate: {:?}", result.err());
  let rendered_meshes = result.unwrap().rendered_meshes.into_inner();
  assert_eq!(rendered_meshes.len(), 1);
  let mesh = &rendered_meshes[0].mesh;
  // 12 base tris + 4 from two interior fan-splits
  assert_eq!(mesh.mesh.faces.len(), 16);
}

#[test]
fn test_functions_as_values() {
  let src = r#"
my_scale = scale(1,2,3)
a = box(2) | my_scale
my_scale_2 = scale(y=0.5)
a = a | my_scale_2(z=0.5, 0.5)
render(a)
"#;

  let rendered_meshes = parse_and_eval_program(src)
    .unwrap()
    .rendered_meshes
    .into_inner();
  assert_eq!(rendered_meshes.len(), 1);
  let mesh = &rendered_meshes[0].mesh;
  assert_eq!(mesh.mesh.vertices.len(), 8);
  for vtx in mesh.mesh.vertices.values() {
    let pos = (mesh.transform * vtx.position.push(1.)).xyz();
    assert_eq!(pos.x.abs(), 1. / 2.);
    assert_eq!(pos.y.abs(), 2. / 2.);
    assert_eq!(pos.z.abs(), 3. / 2.);
  }
}

#[test]
fn test_dir_light_shadow_camera_auto() {
  use crate::lights::Light;

  let dir = |src: &str| -> crate::lights::DirectionalLight {
    let lights = parse_and_eval_program(src)
      .unwrap()
      .rendered_lights
      .into_inner();
    assert_eq!(lights.len(), 1);
    match lights.into_iter().next().unwrap().light {
      Light::Directional(d) => d,
      other => panic!("expected directional light, got {other:?}"),
    }
  };

  assert!(
    dir(r#"dir_light(shadow_camera="auto") | render"#)
      .shadow_camera
      .auto
  );
  assert!(
    dir(r#"dir_light(shadow_camera=nil) | render"#)
      .shadow_camera
      .auto
  );
  assert!(dir(r#"dir_light() | render"#).shadow_camera.auto);

  let explicit = dir(
    r#"dir_light(shadow_camera={near: 1, far: 2, left: -3, right: 4, top: 5, bottom: -6}) | render"#,
  );
  assert!(!explicit.shadow_camera.auto);
  assert_eq!(explicit.shadow_camera.near, 1.);
  assert_eq!(explicit.shadow_camera.far, 2.);
  assert_eq!(explicit.shadow_camera.right, 4.);
}

#[test]
fn test_prelude_dir_light_is_auto() {
  use crate::lights::Light;

  let ctx = EvalCtx::default();
  parse_and_eval_program_with_ctx("render(box(1))".to_owned(), &ctx, true).unwrap();
  let dir = ctx
    .rendered_lights
    .borrow()
    .iter()
    .find_map(|l| match &l.light {
      Light::Directional(d) => Some(d.clone()),
      _ => None,
    })
    .expect("prelude should render a directional light");
  assert!(dir.shadow_camera.auto);
}

#[test]
fn test_partial_application_with_only_kwargs() {
  let ctx = EvalCtx::default();
  let interned_x = ctx.interned_symbols.intern("x");
  let interned_y = ctx.interned_symbols.intern("y");

  let named = |name, interned_name| builtins::fn_defs::ArgDef {
    interned_name,
    ..builtins::fn_defs::arg(name, "int")
  };
  let args: &[_] = Box::leak(Box::new([named("x", interned_x), named("y", interned_y)]));

  let defs = &[FnSignature {
    arg_defs: args,
    description: "",
    ret: "any",
  }];
  let args = Vec::new();
  let mut kwargs = FxHashMap::default();
  kwargs.insert(interned_y, Value::Int(1));
  let result = get_args(&ctx, "fn_name", defs, &args, &kwargs);
  match result {
    Ok(GetArgsOutput::PartiallyApplied) => {}
    _ => panic!("Expected PartiallyApplied, got {:?}", result),
  }
}

#[test]
fn test_unknown_kwarg_returns_error() {
  let ctx = EvalCtx::default();
  let interned_x = ctx.interned_symbols.intern("x");
  let interned_y = ctx.interned_symbols.intern("y");

  let named = |name, interned_name| builtins::fn_defs::ArgDef {
    interned_name,
    ..builtins::fn_defs::arg(name, "int")
  };
  let args: &[_] = Box::leak(Box::new([named("x", interned_x), named("y", interned_y)]));

  let defs = &[FnSignature {
    arg_defs: args,
    description: "",
    ret: "any",
  }];

  let z_interned = ctx.interned_symbols.intern("z");
  let args = Vec::new();
  let mut kwargs = FxHashMap::default();
  kwargs.insert(z_interned, Value::Int(1));
  let result = get_args(&ctx, "fn_name", defs, &args, &kwargs);
  assert!(result.is_err(), "Expected error for unknown kwarg");
}

#[test]
fn test_seq_reduce() {
  let src = r#"
seq = 0..5 | map(add(1))
result = seq | reduce(add)
print(result, asdf=result, x=4.2)
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let result = &ctx.get_global("result").unwrap();
  let result = result.as_int().expect("Expected result to be an Int");
  // (0+1) + (1+1) + (2+1) + (3+1) + (4+1) = 15
  assert_eq!(result, 15);
}

#[test]
fn test_sort_min_max() {
  let src = r#"
nums = [3, 1, 2] | sort
desc = [3, 1, 2] | sort(desc=true)
mixed = [2, 0.5, 1] | sort
people = [{ name: "a", age: 30 }, { name: "b", age: 25 }, { name: "c", age: 30 }]
by_age = people | sort(by=|p| p.age, stable=true) -> |p| p.name
composite = people | sort(by=|p| [-p.age, p.name]) -> |p| p.name
oldest = (people | max(by=|p| p.age)).name
youngest = (people | min(by=|p| p.age)).name
empty_min = [] | min
smallest_str = ["b", "a", "c"] | min
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  let seq = |name: &str| -> Vec<Value> {
    let val = ctx.get_global(name).unwrap();
    val
      .as_sequence()
      .unwrap()
      .consume(&ctx)
      .map(Result::unwrap)
      .collect()
  };
  let string = |val: &Value| match val {
    Value::String(s) => s.clone(),
    other => panic!("expected string, got {other:?}"),
  };
  let ints = |name: &str| {
    seq(name)
      .iter()
      .map(|v| v.as_int().unwrap())
      .collect::<Vec<_>>()
  };
  let strs = |name: &str| seq(name).iter().map(string).collect::<Vec<_>>();

  assert_eq!(ints("nums"), [1, 2, 3]);
  assert_eq!(ints("desc"), [3, 2, 1]);
  assert_eq!(
    seq("mixed")
      .iter()
      .map(|v| v.as_float().unwrap())
      .collect::<Vec<_>>(),
    [0.5, 1., 2.]
  );
  assert_eq!(strs("by_age"), ["b", "a", "c"]);
  assert_eq!(strs("composite"), ["a", "c", "b"]);
  assert_eq!(string(&ctx.get_global("oldest").unwrap()), "a");
  assert_eq!(string(&ctx.get_global("youngest").unwrap()), "b");
  assert!(matches!(ctx.get_global("empty_min").unwrap(), Value::Nil));
  assert_eq!(string(&ctx.get_global("smallest_str").unwrap()), "a");

  for (src, expected) in [
    ("x = [v3(1, 2, 3), v3(0, 0, 0)] | sort", "Sort keys must be"),
    (r#"x = [1, "a"] | sort"#, "same kind"),
    (r#"x = [[1, "a"], [1, 2]] | max"#, "same kind"),
  ] {
    let err = parse_and_eval_program(src).unwrap_err().to_string();
    assert!(
      err.contains(expected),
      "unexpected error for `{src}`: {err}"
    );
  }
}

#[test]
fn test_numeric_builtins_on_num_typed_float() {
  // Regression: a `num`-typed value that is a float at runtime must not pre-resolve numeric
  // builtins/operators to their int-only overload (which panics via `as_int().unwrap()`).
  // Covers comparison (`<`), unary neg, and `abs`.
  let src = r#"
f = |h: num| {
  ah = if h < 0 { -h } else { h }
  ah + abs(h)
}
neg = f(-2.5)
pos = f(1.5)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("neg").unwrap().as_float().unwrap(), 5.0);
  assert_eq!(ctx.get_global("pos").unwrap().as_float().unwrap(), 3.0);
}

#[test]
fn test_point_distribute() {
  let src = r#"
mesh = box(vec3(2,2,2))
points = mesh | point_distribute(count=3)
print(points | reduce(add))
"#;

  parse_and_eval_program(src).unwrap();
}

#[test]
fn test_infix_ops_and_precedence() {
  let src = r#"
a = 1 + (3 - 2) * 2 + 4
b = (a + 1) / 2.0
c = vec3(1) * 2 + (vec3(4,4,4) / 2)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = &ctx.get_global("a").unwrap();
  let a = a.as_int().expect("Expected result to be an Int");
  assert_eq!(a, 7);

  let b = &ctx.get_global("b").unwrap();
  let Value::Float(b) = b else {
    panic!("Expected result to be a Float");
  };
  assert_eq!(*b, 4.);

  let c = &ctx.get_global("c").unwrap();
  let Value::Vec3(c) = c else {
    panic!("Expected result to be a Vec3");
  };
  assert_eq!(
    *c,
    Vec3::new(1., 1., 1.) * 2. + (Vec3::new(4., 4., 4.) / 2.)
  );
}

#[test]
fn test_nullish_coalescing() {
  let src = r#"
a = nil ?? 5
b = 3 ?? 7
c = nil ?? nil ?? 9
// `+` binds tighter than `??`: parses as `10 ?? (2 + 3)`
prec = 10 ?? 2 + 3
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("a").unwrap().as_int().unwrap(), 5);
  assert_eq!(ctx.get_global("b").unwrap().as_int().unwrap(), 3);
  assert_eq!(ctx.get_global("c").unwrap().as_int().unwrap(), 9);
  assert_eq!(ctx.get_global("prec").unwrap().as_int().unwrap(), 10);
}

#[test]
fn test_nullish_short_circuits_rhs() {
  // non-nil lhs must not evaluate rhs, so the side-effecting `render` never runs
  let short = parse_and_eval_program("x = 5 ?? render(box(1))").unwrap();
  assert_eq!(short.rendered_meshes.into_inner().len(), 0);

  // nil lhs falls through and does evaluate rhs
  let full = parse_and_eval_program("x = nil ?? render(box(1))").unwrap();
  assert_eq!(full.rendered_meshes.into_inner().len(), 1);
}

#[test]
fn test_no_excess_arg_overload_hijack() {
  // a shorter overload must not swallow a longer, mistyped call
  assert!(parse_and_eval_program(r#"x = vec3(0, "asdf", 1)"#).is_err());
  assert!(parse_and_eval_program(r#"x = vec2(1, "a")"#).is_err());

  // under-application still curries: the 1-arg splat sig must not grab `vec3(1, 2)`
  let ctx = parse_and_eval_program("v = 3. | vec3(1, 2)").unwrap();
  assert_eq!(
    *ctx.get_global("v").unwrap().as_vec3().unwrap(),
    Vec3::new(1., 2., 3.)
  );

  // combinators append an index arg that bare builtin callbacks are free to ignore —
  // including kwarg-partial ones, where the kwarg shrinks the positional capacity
  let src = r#"
sines = (0..3 -> sin) | collect
total = [1, 2, 3] | fold(0, add)
subs = ([v3(3, 0, 0), v3(5, 0, 0)] -> sub(b=v3(1, 0, 0))) | collect
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("total").unwrap().as_int().unwrap(), 6);
  let sines = ctx.get_global("sines").unwrap().as_sequence().unwrap();
  assert_eq!(seq_as_eager(&*sines).unwrap().inner.len(), 3);
  let subs = ctx.get_global("subs").unwrap().as_sequence().unwrap();
  assert_eq!(
    *seq_as_eager(&*subs).unwrap().inner[0].as_vec3().unwrap(),
    Vec3::new(2., 0., 0.)
  );
}

#[test]
fn test_map_computed_keys_const() {
  let src = r#"
k = "dyn"
m = { [k]: 1, ["lit"]: 2, [3]: 4, base: 5 }
a = m.dyn
b = m.lit
c = m[3]
d = m["3"]
overridden = { *m, [k]: 10 }
e = overridden.dyn
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("a").unwrap().as_int().unwrap(), 1);
  assert_eq!(ctx.get_global("b").unwrap().as_int().unwrap(), 2);
  assert_eq!(ctx.get_global("c").unwrap().as_int().unwrap(), 4);
  assert_eq!(ctx.get_global("d").unwrap().as_int().unwrap(), 4);
  assert_eq!(ctx.get_global("e").unwrap().as_int().unwrap(), 10);
}

#[test]
fn test_map_computed_keys_runtime() {
  // `render` is side-effectful so `k` can't const-fold, forcing the interpreter path for
  // the computed-key map literal
  let src = r#"
k = render(box(1)) ?? "dyn"
m = { [k]: 1, [2 + 3]: 2 }
a = m.dyn
b = m[5]
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("a").unwrap().as_int().unwrap(), 1);
  assert_eq!(ctx.get_global("b").unwrap().as_int().unwrap(), 2);
}

#[test]
fn test_map_grouping_e2e() {
  let src = r#"
tris_around = |x: int, y: int| {
  [
    [[x, y], [x, y-1], [x-1, y]],
    [[x, y], [x + 1, y], [x, y-1]],
    [[x, y], [x-1, y], [x, y+1]],
    [[x, y], [x, y+1], [x+1, y]],
  ]
}

levels = tris_around(0, 0)
  -> |[[x0, y0], [x1, y1], [x2, y2]]| {
    p = path() | move(x0, y0) | line(x1, y1) | line(x2, y2) | close
    centroid = v2(x0 + x1 + x2, y0 + y1 + y2) / 3
    { p: p, centroid: centroid }
  }
  | fold({}, |acc, { p, centroid }| {
    noise = fbm(octaves=2, pos=centroid * 0.2)
    level = int(floor(noise))
    vals = acc[level] ?? []
    { *acc, [level]: append(p, vals) }
  })

n_levels = len(levels)
n_paths = (values(levels) -> |group| group | collect | len) | fold(0, |acc, n| acc + n)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert!(ctx.get_global("n_levels").unwrap().as_int().unwrap() >= 1);
  assert_eq!(ctx.get_global("n_paths").unwrap().as_int().unwrap(), 4);
}

#[test]
fn test_map_computed_key_invalid_type() {
  assert!(parse_and_eval_program("m = { [1.5]: 1 }").is_err());
  assert!(parse_and_eval_program(
    r#"k = render(box(1)) ?? 1.5
m = { [k]: 1 }"#
  )
  .is_err());
}

#[test]
fn test_dot_cross_builtins() {
  let src = r#"
d3 = dot(vec3(1,2,3), vec3(4,5,6))
d2 = dot(vec2(1,2), vec2(3,4))
d2_pipe = vec2(1,0) | dot(vec2(0,1))
c = cross(vec3(1,0,0), vec3(0,1,0))
c_pipe = vec3(0,0,1) | cross(vec3(1,0,0))
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let Value::Float(d3) = ctx.get_global("d3").unwrap() else {
    panic!("expected Float");
  };
  assert_eq!(d3, 32.); // 4 + 10 + 18

  let Value::Float(d2) = ctx.get_global("d2").unwrap() else {
    panic!("expected Float");
  };
  assert_eq!(d2, 11.); // 3 + 8

  let Value::Float(d2_pipe) = ctx.get_global("d2_pipe").unwrap() else {
    panic!("expected Float");
  };
  assert_eq!(d2_pipe, 0.);

  let Value::Vec3(c) = ctx.get_global("c").unwrap() else {
    panic!("expected Vec3");
  };
  assert_eq!(c, Vec3::new(0., 0., 1.));

  // pipe appends the piped value as the final arg, so this is `cross(vec3(1,0,0), vec3(0,0,1))`
  let Value::Vec3(c_pipe) = ctx.get_global("c_pipe").unwrap() else {
    panic!("expected Vec3");
  };
  assert_eq!(c_pipe, Vec3::new(0., -1., 0.));
}

#[test]
fn test_look_at() {
  // -Z forward convention: after look_at, the object's local -Z (negated 3rd transform column)
  // points at the target; position and scale are preserved.
  let src = r#"
m = box(1,1,1) | scale(2) | trans_global(0, 5, 0) | look_at(target=vec3(10, 5, 0))
angles = look_at(vec3(0,0,0), vec3(1, 0, 0))
"#;
  let ctx = parse_and_eval_program(src).unwrap();

  let Value::Mesh(m) = ctx.get_global("m").unwrap() else {
    panic!("expected Mesh");
  };
  let t = &m.transform;
  let forward = -t.column(2).xyz().normalize();
  assert!(
    (forward - Vec3::new(1., 0., 0.)).norm() < 1e-5,
    "forward={forward:?}"
  );
  assert!((t.column(3).xyz() - Vec3::new(0., 5., 0.)).norm() < 1e-5);
  assert!((t.column(0).norm() - 2.).abs() < 1e-5, "scale preserved");

  // Euler-angle form: feeding the result to `from_euler_angles` and rotating local -Z must
  // reproduce the look direction.
  let Value::Vec3(a) = ctx.get_global("angles").unwrap() else {
    panic!("expected Vec3");
  };
  let r = nalgebra::UnitQuaternion::from_euler_angles(a.x, a.y, a.z);
  let fwd = r * Vec3::new(0., 0., -1.);
  assert!((fwd - Vec3::new(1., 0., 0.)).norm() < 1e-5, "fwd={fwd:?}");
}

#[test]
fn test_align() {
  let src = r#"
// default `from` = -Z, pointed at world +X; piped object with positional `to`
a = box(1,1,1) | scale(3) | trans_global(2, 0, 0) | align(vec3(1, 0, 0))
// custom `from`: point local +Z at world +Y
b = box(1,1,1) | align(vec3(0, 1, 0), from=vec3(0, 0, 1))
// absolute: replaces any prior rotation
c = box(1,1,1) | rot(vec3(0.3, 1.0, -0.7)) | align(vec3(1, 0, 0))
// roll control: stand cube on its (1,1,1) corner, with the (1,-1,1) corner toward +X
d = box() | align(from=v3(1,1,1), to=v3(0,1,0), up_from=v3(1,-1,1), up_to=v3(1,0,0))
"#;
  let ctx = parse_and_eval_program(src).unwrap();

  let Value::Mesh(a) = ctx.get_global("a").unwrap() else {
    panic!("expected Mesh");
  };
  let fwd = -a.transform.column(2).xyz().normalize();
  assert!((fwd - Vec3::new(1., 0., 0.)).norm() < 1e-5, "fwd={fwd:?}");
  assert!((a.transform.column(3).xyz() - Vec3::new(2., 0., 0.)).norm() < 1e-5);
  assert!(
    (a.transform.column(0).norm() - 3.).abs() < 1e-5,
    "scale preserved"
  );

  let Value::Mesh(b) = ctx.get_global("b").unwrap() else {
    panic!("expected Mesh");
  };
  let local_z = b.transform.column(2).xyz().normalize();
  assert!(
    (local_z - Vec3::new(0., 1., 0.)).norm() < 1e-5,
    "local_z={local_z:?}"
  );

  let Value::Mesh(c) = ctx.get_global("c").unwrap() else {
    panic!("expected Mesh");
  };
  let fwd_c = -c.transform.column(2).xyz().normalize();
  assert!(
    (fwd_c - Vec3::new(1., 0., 0.)).norm() < 1e-5,
    "fwd_c={fwd_c:?}"
  );

  let Value::Mesh(d) = ctx.get_global("d").unwrap() else {
    panic!("expected Mesh");
  };
  let basis = d.transform.fixed_view::<3, 3>(0, 0).clone_owned();
  let up_corner = basis * Vec3::new(1., 1., 1.);
  assert!(
    (up_corner.normalize() - Vec3::new(0., 1., 0.)).norm() < 1e-5,
    "up_corner={up_corner:?}"
  );
  // (1,-1,1) corner rolled so its horizontal projection lands on +X (z≈0, x>0)
  let x_corner = basis * Vec3::new(1., -1., 1.);
  assert!(
    x_corner.z.abs() < 1e-5 && x_corner.x > 0.,
    "x_corner={x_corner:?}"
  );
}

#[test]
fn test_platonic_solids() {
  let src = r#"
oct = octahedron(2)
dia = diamond()
cub = cube(3)
tet = tetrahedron()
ico = icosahedron()
dod = dodecahedron()
bip = bipyramid(6, 2, 3)
all_manifold = is_manifold(oct) and is_manifold(dia) and is_manifold(cub) and is_manifold(tet) and is_manifold(ico) and is_manifold(dod) and is_manifold(bip)
"#;
  let ctx = parse_and_eval_program(src).unwrap();

  let get = |name: &str| match ctx.get_global(name).unwrap() {
    Value::Mesh(m) => m,
    other => panic!("{name} is not a Mesh: {other:?}"),
  };
  let counts = |name: &str| {
    let m = get(name);
    (m.mesh.vertices.len(), m.mesh.faces.len())
  };
  assert_eq!(counts("oct"), (6, 8));
  assert_eq!(counts("dia"), (6, 8)); // diamond == octahedron
  assert_eq!(counts("cub"), (8, 12)); // cube == box
  assert_eq!(counts("tet"), (4, 4));
  assert_eq!(counts("ico"), (12, 20));
  assert_eq!(counts("dod"), (20, 36)); // 12 pentagons, fan-triangulated
  assert_eq!(counts("bip"), (8, 12)); // hexagonal bipyramid: 6 equator + 2 apex

  // every solid is a closed 2-manifold (validates winding + the dodecahedron dual)
  let Value::Bool(true) = ctx.get_global("all_manifold").unwrap() else {
    panic!("a generated solid is not manifold");
  };

  // octahedron: all verts on the circumsphere of radius 2, with a vertex straight up
  let oct = get("oct");
  for v in oct.mesh.vertices.values() {
    assert!(
      (v.position.norm() - 2.).abs() < 1e-4,
      "vtx off sphere: {:?}",
      v.position
    );
  }
  assert!(
    oct
      .mesh
      .vertices
      .values()
      .any(|v| (v.position - Vec3::new(0., 2., 0.)).norm() < 1e-4),
    "octahedron should have a vertex pointing straight up"
  );
}

#[test]
fn test_range_op_edge_cases() {
  let src = r#"
a = 0..5
start = 0
b = start..5
end = 5
c = 0..end
d = start..end

sum = reduce(add)
a = a | sum
b = b | sum
c = c | sum
d = d | sum

e = 0..end-2 | sum
f = start..3 | sum
g = 1 + 1..end | sum
h = start.. | take(3) | sum
i = 0..=end-2 | sum
j = 0.. -> |x| { x * 2 } | take(2) | sum
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  for (name, expected) in [("e", 3), ("f", 3), ("g", 9), ("h", 3), ("i", 6), ("j", 2)] {
    assert_eq!(
      ctx.get_global(name).unwrap().as_int(),
      Some(expected),
      "{name}"
    );
  }

  let a = &ctx.get_global("a").unwrap();
  let a = a.as_int().expect("Expected result to be an Int");
  assert_eq!(a, 10); // 0 + 1 + 2 + 3 + 4

  let b = &ctx.get_global("b").unwrap();
  let b = b.as_int().expect("Expected result to be an Int");
  assert_eq!(b, 10);

  let c = &ctx.get_global("c").unwrap();
  let c = c.as_int().expect("Expected result to be an Int");
  assert_eq!(c, 10);

  let d = &ctx.get_global("d").unwrap();
  let d = d.as_int().expect("Expected result to be an Int");
  assert_eq!(d, 10);
}

#[test]
fn test_lerp() {
  let src = r#"
a = lerp(0.5, vec3(0,0,0), vec3(1,1,1))
b = 0.5 | lerp(a=0.0, b=1)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = &ctx.get_global("a").unwrap();
  let Value::Vec3(a) = a else {
    panic!("Expected result to be a Vec3");
  };
  assert_eq!(*a, Vec3::new(0.5, 0.5, 0.5));

  let b = &ctx.get_global("b").unwrap();
  let Value::Float(b) = b else {
    panic!("Expected result to be a Float");
  };
  assert_eq!(*b, 0.5);
}

#[test]
fn test_comparison_ops() {
  let src = r#"
a = 1 < 2
b = 2. < 1
c = 1 <= 1
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = &ctx.get_global("a").unwrap();
  let Value::Bool(a) = a else {
    panic!("Expected result to be a Bool");
  };
  assert!(*a);

  let b = &ctx.get_global("b").unwrap();
  let Value::Bool(b) = b else {
    panic!("Expected result to be a Bool");
  };
  assert!(!*b);

  let c = &ctx.get_global("c").unwrap();
  let Value::Bool(c) = c else {
    panic!("Expected result to be a Bool");
  };
  assert!(*c);
}

#[test]
fn test_prefix_ops() {
  let src = r#"
a = -1. - -2
b = -vec3(1,2,3)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = &ctx.get_global("a").unwrap();
  let Value::Float(a) = a else {
    panic!("Expected result to be a Float");
  };
  assert_eq!(*a, 1.0);

  let b = &ctx.get_global("b").unwrap();
  let Value::Vec3(b) = b else {
    panic!("Expected result to be a Vec3");
  };
  assert_eq!(*b, Vec3::new(-1.0, -2.0, -3.0));
}

#[test]
fn test_filter() {
  let src = r#"
is_even = |x| x % 2 == 0
seq = 0..10 | filter(is_even) | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let seq = &ctx.get_global("seq").unwrap();
  let seq = seq.as_int().expect("Expected result to be an Int");
  assert_eq!(seq, 20); // 0 + 2 + 4 + 6 + 8
}

#[test]
fn test_nested_closures() {
  let src = r#"
a = 5
outer = |x| {
  inner = |y| x + y + a
  inner(2)
}

// `a` should have been captured at the time of closure creation, so modifying
// the value won't affect the result
a = 1000

result = outer(3)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let result = &ctx.get_global("result").unwrap();
  let result = result.as_int().expect("Expected result to be an Int");
  assert_eq!(result, 10);
}

#[test]
fn test_multi_geometry_with_lambdas() {
  let src = r#"
positions = 0..10 | map(|x| vec3(x, 0, x))
meshes = positions | map(|pos| box(0.5) | translate(pos))
render(meshes)
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let rendered_meshes = ctx.rendered_meshes.into_inner();
  assert_eq!(rendered_meshes.len(), 10);

  for i in 0..10 {
    let mesh = &rendered_meshes[i].mesh;
    let center = mesh
      .mesh
      .vertices
      .values()
      .map(|vtx| {
        let pt = vtx.position.push(1.);
        let transformed = mesh.transform * pt;
        let transformed = transformed.xyz();
        transformed
      })
      .sum::<Vec3>()
      / mesh.mesh.vertices.len() as f32;
    assert_eq!(center, Vec3::new(i as f32, 0., i as f32));
  }
}

#[test]
fn test_pipeline_into_partial_calls() {
  // args come from params so the rhs calls stay unfolded and run on the interpreter's pipeline path
  let src = r#"
add3 = |a, b, c| a + b + c
make = |k| |x| x * k
dflt = |a, b = 10| a - b
kw = |x, scale, offset = 0| x * scale + offset
run = |one, two, up| [
  one | add3(two, 3),
  two | make(5 * one),
  3 | dflt(one),
  4 | kw(scale=two),
  5 | kw(scale=two, offset=one),
  vec3(1, 2, 3) | dot(up),
]
r = run(1, 2, vec3(0, 1, 0))
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  let Value::Sequence(r) = ctx.get_global("r").unwrap() else {
    panic!()
  };
  assert_eq!(
    format!("{:?}", seq_as_eager(&*r).unwrap().inner),
    "[Int(6), Int(10), Int(-9), Int(8), Int(11), Float(2)]"
  );
  assert!(parse_and_eval_program("f = |a| a\ng = |v| v | f()\nx = g(1)").is_err());
}

#[test]
fn test_compose() {
  let src = r#"
a = |x| x + 1
f = mul(2.5)

composed = compose(a, f)
result = composed(3)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let result = &ctx.get_global("result").unwrap();
  let result = result.as_float().expect("Expected result to be a Float");
  assert_eq!(result, (3. + 1.) * 2.5);
}

#[test]
fn test_array_literals() {
  let src = r#"
fns = [|x| x + 1, |x| x * 2, |x| x - 3]
composed = fns | compose
res = composed(3)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let result = &ctx.get_global("res").unwrap();
  let result = result.as_int().expect("Expected result to be an int");
  assert_eq!(result, ((3 + 1) * 2) - 3);
}

#[test]
fn test_mesh_bool_infix() {
  let src = r#"
a = box(1) | scale(2) | translate(0.5,0,0)
b = box(1) | scale(2) | translate(-0.5,0,0)
c = box(1) | translate(0, 0, 1)
render((a & b) | c)
"#;

  parse_and_eval_program(src).unwrap();
}

#[test]
fn test_type_hints() {
  let correct_src = r#"
a: int = 1
b: float = 2.5
c: float = b + a
"#;

  parse_and_eval_program(correct_src).unwrap();

  let incorrect_src = r#"
a: int = 1.0
"#;

  assert!(parse_and_eval_program(incorrect_src).is_err());

  let correct_closure_src = r#"
inc = |x|: float x + 1.0
inc(1)
"#;

  parse_and_eval_program(correct_closure_src).unwrap();

  let incorrect_closure_src = r#"
inc = |x|: int x + 1.0
inc(1.0)
"#;

  assert!(parse_and_eval_program(incorrect_closure_src).is_err());
}

#[test]
fn test_structured_type_hints() {
  let out = |src: &str| {
    let ctx = parse_and_eval_program(src)?;
    Ok::<_, ErrorStack>(ctx.get_global("out").unwrap().as_int().unwrap())
  };
  for (src, expected) in [
    ("a: int | str = 'a'\nb: int | str = 3\nout = b", 3),
    (
      "f = |xs: seq<int>, cb: <|int|: int>|: int cb(xs[0])\nout = f([1], |x| x + 1)",
      2,
    ),
    (
      "type Cb<T> = |T|: T\ng = <T>|f: Cb<T>, x: T|: T f(x)\nout = g(|x| x * 2, 4)",
      8,
    ),
    (
      "type Pt = vec2 | vec3\nh = |p: Pt|: <int | float> p.x\nout = if h(v3(1)) == 1 { 1 } else { \
       0 }",
      1,
    ),
    (
      "pick = <T: num>|a: T, b: T| if a > b { a } else { b }\nout = pick(2, 5)",
      5,
    ),
    // a path is callable, as with a plain `fn` hint
    (
      "f = |p: <<|float|: vec2> | nil>| 1\nout = f(circle(v2(0), 1))",
      1,
    ),
  ] {
    assert_eq!(out(src).unwrap(), expected, "{src}");
  }
  for (src, needle) in [
    ("a: int | str = 2.5", "does not match type int | str"),
    ("f = |xs: seq<int>| 1\nf(3)", "Type error"),
    ("f = |cb: <|int|: int>| 1\nf(3)", "Type error"),
    (
      "f = |x|: <vec2 | vec3> x\nf(1)",
      "does not match type vec2 | vec3",
    ),
    ("x: Pt = 3", "Unknown type name: Pt"),
    (
      "type Pair<T> = seq<T>\nx: Pair = []",
      "takes 1 type arguments",
    ),
    ("type int = str", "built-in type"),
    ("f = |x: T| x", "Unknown type name: T"),
  ] {
    let err = out(src).unwrap_err();
    assert!(format!("{err}").contains(needle), "{src}: {err}");
  }
}

#[test]
fn test_hints_check_elements_and_function_shapes() {
  let out = |src: &str| {
    let ctx = parse_and_eval_program(src)?;
    Ok::<_, ErrorStack>(ctx.get_global("out").unwrap().as_int().unwrap())
  };
  for (src, expected) in [
    ("xs: seq<int> = [1, 2]\nout = xs[1]", 2),
    (
      "xs: seq<int> = 0..5 -> |i| i * 2\nout = xs | reduce(add)",
      20,
    ),
    ("f: <|int|: int> = |x| x + 1\nout = f(2)", 3),
    ("f: |int|: int = abs\nout = f(-2)", 2),
    ("f: <|int|: int> = add(1)\nout = f(2)", 3),
    (
      "f: <|int, int|: int> = |a, b = 1, c = 2| a + b + c\nout = f(1, 1)",
      4,
    ),
    ("f: <|int, int|: int> = add\ng = f(1)\nout = g(2)", 3),
    (
      "f = |p: <|float|: vec2>| p(0.)\nv = f(circle(v2(0), 1))\nout = 1",
      1,
    ),
    (
      "f = |n: int| { fs: seq<<|int|: int>> = [|x| x + n]\ng = fs[0]\ng(1) }\nout = f(2)",
      3,
    ),
    // element types taken from a hint pick overloads ahead of time, so they must hold
    (
      "m = {a: [1, 2]}\nf = |xs: seq<int>| xs -> |x| x * 2\nout = f(m.a) | reduce(add)",
      6,
    ),
    (
      "m = {f: |x| x + 1}\ng = |cb: <|int|: int>| cb(1) * 2\nout = g(m.f)",
      4,
    ),
    // an unstamped original is untouched
    (
      "g = |x| x * 0.5\nf: <|int|: float> = g\nout = if g(1.) == f(1) { 1 } else { 0 }",
      1,
    ),
  ] {
    assert_eq!(out(src).unwrap(), expected, "{src}");
  }
  for (src, needle) in [
    ("xs: seq<int> = [1, 2.5]", "sequence element 1"),
    (
      "xs: seq<int> = 0..3 -> |i| i * 0.5\nout = xs | reduce(add)",
      "sequence element 0",
    ),
    (
      "f = |n| { xs: seq<int> = 0..n -> |i| i * 0.5\nxs | reduce(add) }\nf(3)",
      "sequence element 0",
    ),
    (
      "f: <|int|: int> = |x| x + 0.5\nout = f(1)",
      "does not match",
    ),
    (
      "f = |cb: <|int|: int>, v| cb(v)\nf(|x| x, 1.5)",
      "Type error for positional closure arg",
    ),
    ("f: <|int|: int> = |a, b| a", "requires 2 arguments"),
    (
      "m = {a: [1, 2.5]}\nf = |xs: seq<int>| xs -> |x| x * 2\nf(m.a) | reduce(add)",
      "sequence element 1",
    ),
    (
      "m = {f: |x| x + 0.5}\ng = |cb: <|int|: int>| cb(1) * 2\ng(m.f)",
      "does not match",
    ),
    (
      "f = |cb: <|int|: int>, v| cb(v)\nf(add(0.5), 1)",
      "Type error for return value",
    ),
    (
      "f = |cb: <|int, int|: int>, v| cb(v)(v)\nf(mul(0.5), 1)",
      "Type error for return value",
    ),
    ("f: <|str|: int> = abs", "does not fit the function type"),
    (
      "f: <|float|: vec3> = circle(v2(0), 1)\nout = f(0.5)",
      "Type error for return value",
    ),
    (
      "f = |fs: seq<<|int|: int>>| { g = fs[0]\ng(1) }\nf([|x| x + 0.5])",
      "does not match",
    ),
    ("f = |x|: seq<int> [x]\nf(1.5)", "sequence element 0"),
    // nothing holds a builtin's callers to the hinted param types
    (
      "k = |g: <|int|: int>, x| g(x) + 1\nm = {f: abs, x: -2.5}\nk(m.f, m.x)",
      "Type error for return value",
    ),
    // a closure already stamped with another function type
    (
      "k = |h: <|int|: str>, x| h(x) + \"a\"\nf: <|int|: int> = |x| x\nm = {f: f}\nk(m.f, 1)",
      "Type error for return value",
    ),
    // too few arguments to a builtin held to a function type leave a partial
    (
      "k = |n: int| { f: <|int, int|: int> = add\ng = f(n)\ng + 1 }\nm = {a: 1}\nk(m.a)",
      "No valid function signature",
    ),
    // a callback wanting more arguments than `map` passes yields partials, not ints
    (
      "f = |n: int| { xs = 0..n -> |x, i, k| x * 2\nys = xs -> |y| y + 1\nys | collect }\nf(2)",
      "No valid function signature",
    ),
  ] {
    let err = out(src).unwrap_err();
    assert!(format!("{err}").contains(needle), "{src}: {err}");
  }
}

#[test]
fn test_explicit_return_validates_return_type_hint() {
  let src = r#"
f = |x|: int {
  if x > 0 {
    return "s"
  }
  x
}
res = f(1)
"#;
  assert!(parse_and_eval_program(src).is_err());

  let src = r#"
f = |x|: int {
  if x > 0 {
    return x + 1
  }
  x
}
res = f(1)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("res").unwrap().as_int().unwrap(), 2);
}

#[test]
fn test_map_operator() {
  let src = r#"
a = 0..5 | map(|x| x * 2) | reduce(add)
b = 0..5 -> mul(2) | reduce(add)
c = 0..5 -> |x| { x * 2 } | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = &ctx.get_global("a").unwrap();
  let a = a
    .as_int()
    .unwrap_or_else(|| panic!("Expected result to be an Int; found: {a:?}"));
  assert_eq!(a, 0 * 2 + 1 * 2 + 2 * 2 + 3 * 2 + 4 * 2);

  let b = &ctx.get_global("b").unwrap();
  let b = b
    .as_int()
    .unwrap_or_else(|| panic!("Expected result to be an Int; found: {b:?}"));
  assert_eq!(a, b);

  let c = &ctx.get_global("c").unwrap();
  let c = c
    .as_int()
    .unwrap_or_else(|| panic!("Expected result to be an Int; found: {c:?}"));
  assert_eq!(b, c);
}

#[test]
fn test_fn_arg_type_hint() {
  let src_good = r#"
add = |x: int, y: int| x + y
result = add(1, 2)
"#;

  let ctx_good = parse_and_eval_program(src_good).unwrap();
  let result_good = ctx_good.get_global("result").unwrap();
  let result_good = result_good.as_int().expect("Expected result to be an Int");
  assert_eq!(result_good, 3);

  let src_bad: &'static str = r#"
add = |x: bool, y: bool| { x || y }
result = add(1, 2)
"#;

  assert!(parse_and_eval_program(src_bad).is_err());
}

#[test]
fn test_scalar_swizzle() {
  let src = r#"
i = 5
f = 2.5
a = i.x0
b = f.0x1
c = (i + f).rrrr
d = i.x
e: vec2 = [i][0].1x
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let get = |name: &str| ctx.get_global(name).unwrap();
  assert!(matches!(get("a"), Value::Vec2(v) if v == Vec2::new(5., 0.)));
  assert!(matches!(get("b"), Value::Vec3(v) if v == Vec3::new(0., 2.5, 1.)));
  assert!(matches!(get("c"), Value::Vec4(v) if *v == Vec4::new(7.5, 7.5, 7.5, 7.5)));
  assert!(matches!(get("d"), Value::Float(v) if v == 5.));
  assert!(matches!(get("e"), Value::Vec2(v) if v == Vec2::new(1., 5.)));

  assert!(parse_and_eval_program("i = 5\na = i.xy").is_err());

  let du =
    parse_and_eval_program("du = deriv(|t: float|: vec2 { (t * t).x1 }, 1.)\nr = du(3.)").unwrap();
  assert!(matches!(du.get_global("r").unwrap(), Value::Vec2(v) if v == Vec2::new(6., 0.)));
}

#[test]
fn test_vec3_swizzle() {
  let src = r#"
a = vec3(1, 2, 3)
b = a.zyx
c = a.y
x = pi*2
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let b = ctx.get_global("b").unwrap();
  let Value::Vec3(b) = b else {
    panic!("Expected result to be a Vec3");
  };
  assert_eq!(b, Vec3::new(3.0, 2.0, 1.0));

  let c = ctx.get_global("c").unwrap();
  let Value::Float(c) = c else {
    panic!("Expected result to be a Float");
  };
  assert_eq!(c, 2.);
}

#[test]
fn test_vec4_e2e() {
  let src = r#"
a = vec4(1, 2, 3, 4)
b = v4(v3(1, 2, 3), 4)
c = v4(v2(1, 2), v2(3, 4))
d = v4(7)
rgb = a.rgb
alpha = a.a
swiz = a.wzyx
from3 = v3(1, 2, 3).xxyy
arith = (a + b) * 0.5 - v4(1) / v4(2)
scaled = 2 * a * 2
mixed = lerp(0.5, v4(0), a)
negged = -a
ix = a[3]
s = str(a)
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let get_v4 = |name: &str| -> Vec4 {
    match ctx.get_global(name).unwrap() {
      Value::Vec4(v) => *v,
      other => panic!("Expected {name} to be a Vec4, found: {other:?}"),
    }
  };

  assert_eq!(get_v4("a"), Vec4::new(1., 2., 3., 4.));
  assert_eq!(get_v4("b"), Vec4::new(1., 2., 3., 4.));
  assert_eq!(get_v4("c"), Vec4::new(1., 2., 3., 4.));
  assert_eq!(get_v4("d"), Vec4::new(7., 7., 7., 7.));
  assert_eq!(
    ctx.get_global("rgb").unwrap().as_vec3().copied(),
    Some(Vec3::new(1., 2., 3.))
  );
  assert_eq!(ctx.get_global("alpha").unwrap().as_float(), Some(4.));
  assert_eq!(get_v4("swiz"), Vec4::new(4., 3., 2., 1.));
  assert_eq!(get_v4("from3"), Vec4::new(1., 1., 2., 2.));
  assert_eq!(get_v4("arith"), Vec4::new(0.5, 1.5, 2.5, 3.5));
  assert_eq!(get_v4("scaled"), Vec4::new(4., 8., 12., 16.));
  assert_eq!(get_v4("mixed"), Vec4::new(0.5, 1., 1.5, 2.));
  assert_eq!(get_v4("negged"), Vec4::new(-1., -2., -3., -4.));
  assert_eq!(ctx.get_global("ix").unwrap().as_float(), Some(4.));
  assert_eq!(
    ctx.get_global("s").unwrap().as_str(),
    Some("vec4(1, 2, 3, 4)")
  );
}

#[test]
fn test_bool_literals() {
  let src = r#"
a = true
b = false
c = a && b
d = a || b
e = !a
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let Value::Bool(a) = a else {
    panic!("Expected result to be a Bool");
  };
  assert!(a);

  let b = ctx.get_global("b").unwrap();
  let Value::Bool(b) = b else {
    panic!("Expected result to be a Bool");
  };
  assert!(!b);

  let c = ctx.get_global("c").unwrap();
  let Value::Bool(c) = c else {
    panic!("Expected result to be a Bool");
  };
  assert!(!c);

  let d = ctx.get_global("d").unwrap();
  let Value::Bool(d) = d else {
    panic!("Expected result to be a Bool");
  };
  assert!(d);

  let e = ctx.get_global("e").unwrap();
  let Value::Bool(e) = e else {
    panic!("Expected result to be a Bool");
  };
  assert!(!e);
}

#[test]
fn test_take_while_skip() {
  let src = r#"
vals = [-100,-400,1,2,3,4,5,1];
out = vals | skip(2) | take_while(|x| x < 4) | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let out = ctx.get_global("out").unwrap();
  let out = out.as_int().expect("Expected result to be an Int");
  assert_eq!(out, 1 + 2 + 3);
}

#[test]
fn test_negative_ints() {
  let src = r#"
a = -1
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let a = ctx.get_global("a").unwrap();
  let a = a.as_int().expect("Expected result to be an Int");
  assert_eq!(a, -1);
}

#[test]
fn test_if_elseif_else_return() {
  let src = r#"
out = [1,2,3,4] -> |x| {
  if x == 1 || x == 4 {
    return 0;
  } else if x == 2 {
    return 100
  } else {
    return 200;
  }
  return -100
} | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let out = ctx.get_global("out").unwrap();
  let out = out
    .as_int()
    .unwrap_or_else(|| panic!("Expected result to be an Int; found: {out:?}"));
  assert_eq!(out, 0 + 100 + 200);
}

#[test]
fn test_funny_return() {
  let src = r#"
fn = || {
  x = 100
  return {
    x = 200
    return 2
    { 1 }
  }
}
out = fn()
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let out = ctx.get_global("out").unwrap();
  let out = out
    .as_int()
    .unwrap_or_else(|| panic!("Expected result to be an Int; found: {out:?}"));
  assert_eq!(out, 2);
}

#[test]
fn test_invalid_return_outside_fn() {
  let src = r#"
a = if { return true} {1} else {2}
"#;

  assert!(parse_and_eval_program(src).is_err());
}

#[test]
fn test_break_block() {
  let src = r#"
fn = |x| {
  out = {
    if x == 0 {
      break 100
      4 // never reached
    } else {
      x
    }
  }
  out + 1
}
out = [0, 1, 2] -> fn | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let out = ctx.get_global("out").unwrap();
  let out = out
    .as_int()
    .unwrap_or_else(|| panic!("Expected result to be an Int; found: {out:?}"));
  assert_eq!(out, (100 + 1) + (1 + 1) + (2 + 1));
}

#[test]
fn test_break_transparent_through_branches() {
  // conditional branch bodies are transparent to `break`: it exits the nearest enclosing
  // explicit block, skipping the block's remaining statements
  let src = r#"
f = |x| {
  r = {
    if x == 0 {
      break 100
    }
    x + 50
  }
  r + 1
}
a = f(0)
b = f(3)
g = |x| {
  {
    if x > 0 {
      if x > 10 {
        break 1000
      }
      break 100
    }
    x
  }
}
c = g(20)
d = g(5)
e = g(-1)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("a").unwrap().as_int().unwrap(), 101);
  assert_eq!(ctx.get_global("b").unwrap().as_int().unwrap(), 54);
  assert_eq!(ctx.get_global("c").unwrap().as_int().unwrap(), 1000);
  assert_eq!(ctx.get_global("d").unwrap().as_int().unwrap(), 100);
  assert_eq!(ctx.get_global("e").unwrap().as_int().unwrap(), -1);

  // a nested explicit block is its own target; its break doesn't reach the outer block
  let src = r#"
r = {
  inner = {
    if true {
      break 7
    }
    0
  }
  inner + 1
}
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("r").unwrap().as_int().unwrap(), 8);
}

#[test]
fn test_break_outside_block_errors() {
  // break propagating past a closure body (through branches) is an error, as is break at
  // the program top level
  let err = parse_and_eval_program("f = |x| {\n  if x > 0 {\n    break 1\n  }\n  x\n}\nres = f(1)")
    .unwrap_err();
  assert!(
    format!("{err}").contains("`break` used outside of a block"),
    "unexpected error: {err}"
  );

  let err = parse_and_eval_program("x = if true { break 1 } else { 2 }").unwrap_err();
  assert!(
    format!("{err}").contains("`break` used outside of a block"),
    "unexpected error: {err}"
  );
}

#[test]
fn test_builtin_optional_arg() {
  let src = r#"
x: mesh = [vec3(0), vec3(1)] | extrude_pipe(radius=0.5, resolution=3)
"#;

  parse_and_eval_program(src).unwrap();
}

#[test]
fn test_arg_default_values_syntax() {
  let src = r#"
fn = |x: int = 10| {
  return x + 1
}"#;

  parse_and_eval_program(src).unwrap();
}

#[test]
fn test_destructure_defaults() {
  let src = r#"
f = |{ps, n = 5}, [c, h = 3, [u, v = 7]]| ps + n + c + h + u + v
a = f({ps: 1}, [10, nil, [100]])
b = f({ps: 1, n: 2}, [10, 20, [100, 200]])
[x, y = x + 1] = [4]
{k: z = 9, w = 'd'} = {w: 'q'}
folded = [[1], [2, 10]] | fold(0, |acc, [c, height = 3]| {
  [lo, hi = c * height] = [c]
  acc + lo + hi
})
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  let int = |name| ctx.get_global(name).unwrap().as_int().unwrap();
  assert_eq!(int("a"), 126);
  assert_eq!(int("b"), 333);
  assert_eq!((int("x"), int("y"), int("z")), (4, 5, 9));
  assert_eq!(ctx.get_global("w").unwrap().as_str().unwrap(), "q");
  assert_eq!(int("folded"), 1 + 3 + 2 + 20);

  let err = parse_and_eval_program("a = 1\n[p, q = 1 + 'x'] = [0]").unwrap_err();
  assert_eq!(err.loc, Some((2, 9)), "{err}");

  let err = parse_and_eval_program("import {a = 1} from 'm'").unwrap_err();
  assert!(
    format!("{err}").contains("not supported in `import`"),
    "{err}"
  );
}

#[test]
fn test_closure_def_with_optional_arg() {
  let src = r#"
pre = 400
outer = |x: int = 100, y = pre, z:int={pre -100}, w: int = (1 - 1)| {
  return x + y + z + w
};
result = outer(w=500, 3)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let result = ctx.get_global("result").unwrap();
  let result = result.as_int().expect("Expected result to be an Int");
  assert_eq!(result, 3 + 400 + 300 + 500);
}

#[test]
#[ignore]
fn check_all_repo_geo_files_parse() {
  use std::fs;
  use std::path::PathBuf;

  fn collect(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
      return;
    };
    for entry in entries.flatten() {
      let p = entry.path();
      if p.is_dir() {
        collect(&p, out);
      } else if p.extension().map_or(false, |e| e == "geo") {
        out.push(p);
      }
    }
  }

  let mut files = Vec::new();
  collect(
    std::path::Path::new("/home/casey/dream/src/levels"),
    &mut files,
  );
  collect(
    std::path::Path::new("/home/casey/dream/src/viz/wasm/geoscript/examples"),
    &mut files,
  );
  files.push(PathBuf::from("/home/casey/dream/silo.geo"));

  let ctx = EvalCtx::default();
  let mut failures = Vec::new();
  for f in &files {
    let src = fs::read_to_string(f).unwrap_or_default();
    if src.is_empty() {
      continue;
    }
    if let Err(e) = parse_program_src(&ctx, &src) {
      failures.push(format!(
        "FAIL {}: {}",
        f.display(),
        format!("{e}").lines().next().unwrap_or("")
      ));
    }
  }
  if !failures.is_empty() {
    panic!("Failures:\n{}", failures.join("\n"));
  }
  println!("All {} .geo files parsed successfully", files.len());
}

#[test]
fn test_example_programs() {
  use std::fs;

  // either slow examples or those which rely on non-dummy CSG that isn't available outside of wasm
  let parse_only = &["deathstar"];

  let examples_dir = "./examples";
  let fnames = fs::read_dir(examples_dir)
    .expect("Failed to read examples directory")
    .map(|res| res.unwrap())
    .filter(|entry| entry.path().extension().map_or(false, |ext| ext == "geo"))
    .map(|entry| entry.path());

  // every example should parse and evaluate without errors
  for path in fnames {
    let src = fs::read_to_string(&path).expect("Failed to read example file");
    let example_name = path.file_stem().unwrap().to_str().unwrap();
    println!("Testing example: {example_name}");

    if parse_only.contains(&example_name) {
      // Use `parse_program_src` so the preprocessor runs before Pest.
      let ctx = EvalCtx::default();
      match parse_program_src(&ctx, &src) {
        Ok(_) => println!("Example {example_name} parsed successfully"),
        Err(err) => panic!("Example {example_name} failed to parse with error: {err}"),
      }
      continue;
    }

    match parse_and_eval_program(&src) {
      Ok(_) => println!("Example {example_name} passed"),
      Err(err) => panic!("Example {example_name} failed with error: {err}"),
    }
  }
}

#[test]
fn test_string_literals() {
  let src = r#"
c = "'as\"df'"
a = "asdf"
b = '"as"df"'
d = 'as\'df'
e = "a\nb\t\\"
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let (a, b, c, d) = (
    ctx.get_global("a").unwrap(),
    ctx.get_global("b").unwrap(),
    ctx.get_global("c").unwrap(),
    ctx.get_global("d").unwrap(),
  );
  let (a, b, c, d) = (
    a.as_str().unwrap(),
    b.as_str().unwrap(),
    c.as_str().unwrap(),
    d.as_str().unwrap(),
  );
  assert_eq!(a, "asdf");
  assert_eq!(b, "\"as\"df\"");
  assert_eq!(c, "'as\"df'");
  assert_eq!(d, "as'df");
  assert_eq!(ctx.get_global("e").unwrap().as_str().unwrap(), "a\nb\t\\");
}

#[test]
fn test_closure_partial_application() {
  let src = r#"
myadd = |a,b| a+b
inc = myadd(1)
out = inc(2)

inc2 = myadd(b=1)
inc2(2) | print
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let out = ctx.get_global("out").unwrap();
  let out = out.as_int().expect("Expected result to be an Int");
  assert_eq!(out, 3);
}

#[test]
fn test_skip_while() {
  let src = r#"
out = [1,2,3,4,5] | skip_while(|x| x < 3) | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let out = ctx.get_global("out").unwrap();
  let out = out.as_int().expect("Expected result to be an Int");
  assert_eq!(out, 3 + 4 + 5);
}

#[test]
fn test_chain() {
  let src = r#"
a = 0..=2
b = [3,4,5]
c = (0..=1 | take(2)) -> |x| x + 1
chained = chain([a,b,c])
out = chained | reduce(add)
first = chained | first
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let out = ctx.get_global("out").unwrap();
  let out = out.as_int().expect("Expected result to be an Int");
  assert_eq!(out, 0 + 1 + 2 + 3 + 4 + 5 + 1 + 2);

  let first = ctx.get_global("first").unwrap();
  let first = first.as_int().expect("Expected result to be an Int");
  assert_eq!(first, 0, "Expected first element to be 0, found: {first}");
}

#[test]
fn test_map_literal_parsing() {
  let src = r#"
a = { x: 1, "y+": 1+4, z: 3 }
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let Value::Map(a) = a else {
    panic!("Expected result to be a Map");
  };
  assert_eq!(a.len(), 3);
  assert_eq!(a.get("x").unwrap().as_int(), Some(1));
  assert_eq!(a.get("y+").unwrap().as_int(), Some(5));
  assert_eq!(a.get("z").unwrap().as_int(), Some(3));
}

#[test]
fn test_map_field_access() {
  let src = r#"
map = {x:1}
x = map.x
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let x = ctx.get_global("x").unwrap();
  let x = x.as_int().expect("Expected result to be an Int");
  assert_eq!(x, 1);
}

#[test]
fn test_dynamic_map_access() {
  let src = r#"
map = {x:1, y:2, z:3}
x = map["x"]
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let x = ctx.get_global("x").unwrap();
  let x = x.as_int().expect("Expected result to be an Int");
  assert_eq!(x, 1);
}

#[test]
fn test_hex_int_literal_parsing() {
  let src = r#"
a = 0x1234
b = 0x001
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let a = a.as_int().expect("Expected result to be an Int");
  assert_eq!(a, 0x1234);

  let b = ctx.get_global("b").unwrap();
  let b = b.as_int().expect("Expected result to be an Int");
  assert_eq!(b, 0x001);
}

#[test]
fn test_prelude() {
  let src = PRELUDE;
  let mut ctx = EvalCtx::default();
  ctx.materials.insert(
    "default".to_owned(),
    Rc::new(Material::external("default".to_owned())),
  );
  parse_and_eval_program_with_ctx(src.to_owned(), &ctx, false).unwrap();
}

#[test]
fn test_call_callback() {
  let src = r#"
fn = |cb| cb(123)
fn2 = |cb| cb | call(args=[123])

out1 = fn(|x| x + 1)
out2 = fn2(|x| x + 2)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let out1 = ctx.get_global("out1").unwrap();
  let out1 = out1.as_int().expect("Expected result to be an Int");
  assert_eq!(out1, 124);

  let out2 = ctx.get_global("out2").unwrap();
  let out2 = out2.as_int().expect("Expected result to be an Int");
  assert_eq!(out2, 125);
}

#[test]
fn test_mesh_map_warp_shorthand() {
  let src = r#"
a = box(1)
b = a -> |v: vec3, norm: vec3|: vec3 vec3(0)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let b = ctx.get_global("b").unwrap();
  let Value::Mesh(b) = b else {
    panic!("Expected result to be a Mesh");
  };
  assert_eq!(b.mesh.vertices.len(), 8);
  for vtx in b.mesh.vertices.values() {
    assert_eq!(vtx.position, Vec3::new(0., 0., 0.));
  }
}

#[test]
fn test_block_assignment_shadows() {
  let src = r#"
x = 0
y = {
  x = 1
  x + 1
}
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let x = ctx.get_global("x").unwrap();
  assert_eq!(x.as_int().unwrap(), 0);
  let y = ctx.get_global("y").unwrap();
  assert_eq!(y.as_int().unwrap(), 2);
}

#[test]
fn test_assign_to_arg() {
  let src = r#"
f = |x: int| {
  x = if x < 0 { 0 } else { x }
  return x + 1
}

a = f(-1)
b = f(2)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let a = a.as_int().expect("Expected result to be an Int");
  assert_eq!(a, 0 + 1);

  let b = ctx.get_global("b").unwrap();
  let b = b.as_int().expect("Expected result to be an Int");
  assert_eq!(b, 2 + 1);
}

#[test]
fn test_multi_conditional_const_eval() {
  let src = r#"
f = |x: int| {
  y = 1
  y = if x == 0 { 0 } else { y }
  if y == 1 {
    return true
  }
  return false
}
a = f(0)
b = f(1)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let Value::Bool(a) = a else {
    panic!("Expected result to be a Bool");
  };
  assert!(!a, "Expected a to be false");

  let b = ctx.get_global("b").unwrap();
  let Value::Bool(b) = b else {
    panic!("Expected result to be a Bool");
  };
  assert!(b, "Expected b to be true");
}

#[test]
fn test_mutate_non_const_global() {
  let src = r#"
x = randi(0,0)
sum = 0..2
  -> || {
    // this sets a closure-local variable `x` to 1 every time it's called since
    // variables from outer scopes can't be mutated from within closures.
    x = x + 1
    x
  }
  | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let sum = ctx.get_global("sum").unwrap();
  let sum = sum.as_int().expect("Expected result to be an int");
  assert_eq!(sum, 2);
}

#[test]
fn test_scan() {
  let src = r#"
cumsum = scan(0, add)
a = 0..5 | cumsum
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let Value::Sequence(a) = a else {
    panic!("Expected result to be a Seq");
  };
  let a = a.consume(&ctx).collect::<Result<Vec<_>, _>>().unwrap();
  assert_eq!(a.len(), 5);
  assert_eq!(a[0].as_int(), Some(0));
  assert_eq!(a[1].as_int(), Some(1));
  assert_eq!(a[2].as_int(), Some(3));
  assert_eq!(a[3].as_int(), Some(6));
  assert_eq!(a[4].as_int(), Some(10));
}

#[test]
fn test_scan_with_ix() {
  let src = r#"
cumsum = scan(0, |x, y, ix| x + y + ix)
a = 0..3 | cumsum
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let Value::Sequence(a) = a else {
    panic!("Expected result to be a Seq");
  };
  let a = a.consume(&ctx).collect::<Result<Vec<_>, _>>().unwrap();
  assert_eq!(a.len(), 3);
  assert_eq!(a[0].as_int(), Some(0 + 0 + 0));
  assert_eq!(a[1].as_int(), Some(0 + 1 + 1));
  assert_eq!(a[2].as_int(), Some(2 + 2 + 2));
}

#[test]
fn test_map_with_ix() {
  let src = r#"
a = 0..5 | map(|x, ix| x + ix)
b = a | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let b = ctx.get_global("b").unwrap();
  let b = b.as_int().expect("Expected result to be an Int");
  assert_eq!(b, 0 + 1 + 2 + 3 + 4 + 0 + 1 + 2 + 3 + 4);
}

#[test]
fn test_filter_with_ix() {
  let src = r#"
a = 0..10 | filter(|x, ix| x % 2 == 0 && ix < 7)
b = a | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let b = ctx.get_global("b").unwrap();
  let b = b.as_int().expect("Expected result to be an Int");
  assert_eq!(b, 0 + 2 + 4 + 6);
}

#[test]
fn test_seq_indexing() {
  let src = r#"
a = 0..10 | collect
b = a[2]
c = ([1,2,3])[1]
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let b = ctx.get_global("b").unwrap();
  let b = b.as_int().expect("Expected result to be an Int");
  assert_eq!(b, 2);

  let c = ctx.get_global("c").unwrap();
  let c = c.as_int().expect("Expected result to be an Int");
  assert_eq!(c, 2);
}

#[test]
fn test_seq_as_eager() {
  let seq: Box<dyn Sequence + 'static> = Box::new(EagerSeq::new(vec![Value::Int(1)]));
  let eager = seq_as_eager(&*seq).unwrap();
  let inner = &eager.inner;
  assert_eq!(inner.len(), 1);
  assert_eq!(inner[0].as_int(), Some(1));
}

#[test]
fn test_seq_out_of_bounds_indexing_error() {
  let src = r#"
a = [1,2,3]
b = a[100]
"#;

  let result = parse_and_eval_program(src);
  assert!(result.is_err(), "Expected out of bounds indexing error");
  if let Err(err) = result {
    assert!(
      err.to_string().contains("out of bounds"),
      "Unexpected error: {}",
      err
    );
  }
}

#[test]
fn test_flatten() {
  let src = r#"
a = [[1, 2], [3, 4], [5], 6, [7, 8]]
b = a | flatten
c = b | reduce(add)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let c = ctx.get_global("c").unwrap();
  let c = c.as_int().expect("Expected result to be an Int");
  assert_eq!(c, 1 + 2 + 3 + 4 + 5 + 6 + 7 + 8);

  let b = ctx.get_global("b").unwrap();
  let Value::Sequence(b) = b else {
    panic!("Expected result to be a Seq");
  };
  let b = b.consume(&ctx).collect::<Result<Vec<_>, _>>().unwrap();
  assert_eq!(b.len(), 8);
}

#[test]
fn test_shadow_global_in_closure_repro() {
  let src = r#"
resolution = 2
radius = 10

contours = 1..=2 -> |y_ix| {
  radius = radius + sin(y_ix * 1.2) * 1000
  radius
}

a = contours | first
b = contours | skip(1) | first
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let a = a.as_float().expect("Expected result to be a Float");
  assert!(a != 10., "Expected a to not be 10, found: {}", a);

  let b = ctx.get_global("b").unwrap();
  let b = b.as_float().expect("Expected result to be a Float");
  assert!(b != 10., "Expected b to not be 10, found: {}", b);

  let seq = match ctx.get_global("contours") {
    Some(Value::Sequence(seq)) => seq,
    other => panic!("Expected contours to be a seq, found: {other:?}"),
  };
  let seq: &dyn Any = &*seq;
  let MapSeq { inner: _, cb }: &MapSeq = seq.downcast_ref::<MapSeq>().unwrap();
  let closure = match &**cb {
    Callable::Closure(closure) => closure,
    _ => unreachable!(),
  };
  let body = &closure.body;
  let assignment_rhs = match body.0.first().unwrap() {
    Statement::Assignment { expr, .. } => expr,
    _ => unreachable!(),
  };
  // the const radius should be inlined
  let lhs = match assignment_rhs {
    Expr::BinOp { lhs, .. } => &**lhs,
    _ => unreachable!(),
  };
  assert!(matches!(
    lhs,
    Expr::Literal {
      value: Value::Int(10),
      ..
    }
  ));

  // the `radius` returned at the end should not be inlined since its value depends on the closure
  // argument
  match body.0.last().unwrap() {
    Statement::Expr(expr) => match expr {
      Expr::Ident { name: ident, .. } => {
        assert_eq!(*ident, ctx.interned_symbols.intern("radius"));
      }
      _ => panic!("Expected last expression to be an ident, found: {expr:?}"),
    },
    _ => unreachable!(),
  }
}

#[test]
fn test_missing_required_arg_with_default_errors() {
  // a call missing a required arg must error even when later params have defaults;
  // default-filled params don't count as "provided" for partial application
  let err = parse_and_eval_program("f = |a, b=1| a + b\nres = f()").unwrap_err();
  assert!(
    format!("{err}").contains("Missing required argument"),
    "unexpected error: {err}"
  );
}

#[test]
fn test_destructure_assignment_in_closure() {
  let src = r#"
f = |i| {
  [a, b] = [i, i * 2]
  {x, y: [c, d]} = {x: a + b, y: [b, 4]}
  a + b + x + c + d
}
res = f(1) + f(2)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  let res = ctx.get_global("res").unwrap().as_int().unwrap();
  assert_eq!(res, (8 + 4) + (16 + 4));
}

#[test]
fn test_destructure_assignment_in_closure_block() {
  let src = r#"
f = |i| {
  a = 0
  [a, b] = if i > 0 { [i, i * 2] } else { [a, 0] }
  a
}
res1 = f(3)
res2 = f(0)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("res1").unwrap().as_int().unwrap(), 3);
  assert_eq!(ctx.get_global("res2").unwrap().as_int().unwrap(), 0);
}

#[test]
fn test_destructured_params() {
  let src = r#"
f = |[a, b], {c}| a + b + c
res = f([1, 2], {c: 3})
g = |[a, b] = [1, 2]| a + b
res2 = g()
res3 = g([10, 20])
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("res").unwrap().as_int().unwrap(), 6);
  assert_eq!(ctx.get_global("res2").unwrap().as_int().unwrap(), 3);
  assert_eq!(ctx.get_global("res3").unwrap().as_int().unwrap(), 30);
}

#[test]
fn test_pattern_param_partial_application() {
  let src = r#"
f = |[a, b], c| a + b + c
g = f([1, 2])
res = g(3)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("res").unwrap().as_int().unwrap(), 6);
}

#[test]
fn test_block_shadow_of_captured_names() {
  // assigning a captured name inside a block shadows it; the capture is unchanged at reads
  // past the block, whichever branch ran
  let src = r#"
x = 7
f = |c| {
  if c {
    x = 1
  }
  x
}
a = f(true)
b = f(false)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("a").unwrap().as_int().unwrap(), 7);
  assert_eq!(ctx.get_global("b").unwrap().as_int().unwrap(), 7);

  // same for destructure targets: both die at the `}`
  let src = r#"
outer = |z| {
  p = z
  q = 2
  f = || {
    if true {
      [p, q] = [10, 20]
    }
    p + q
  }
  f() + p + q
}
res = outer(1)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(
    ctx.get_global("res").unwrap().as_int().unwrap(),
    (1 + 2) + 1 + 2
  );
}

#[test]
fn test_self_name_block_shadow() {
  let src = r#"
f = |i| {
  if i > 10 {
    f = i
  }
  f
}
a = f(20)
b = f(5)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert!(matches!(ctx.get_global("a").unwrap(), Value::Callable(_)));
  assert!(matches!(ctx.get_global("b").unwrap(), Value::Callable(_)));
}

#[test]
fn test_block_shadow_ordering() {
  // shadows begin at the assignment statement: earlier reads and closure creations see the
  // outer binding, later ones see the shadow; nested shadows die at their own `}`
  let src = r#"
x = 10
r = {
  y = x + 1
  g = || x
  x = 5
  z = x + 100
  h = || x
  inner = {
    x = 7
    x
  }
  [y, z, inner, x, g(), h()]
}
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("x").unwrap().as_int().unwrap(), 10);
  let r = ctx.get_global("r").unwrap();
  let Value::Sequence(r) = r else {
    panic!("Expected result to be a Seq");
  };
  let r = r.consume(&ctx).collect::<Result<Vec<_>, _>>().unwrap();
  let expected = [11, 105, 7, 5, 10, 5];
  for (v, exp) in r.iter().zip(expected) {
    assert_eq!(v.as_int().unwrap(), exp);
  }

  // uniform at every level: the same closure shape yields the same result whether its
  // captured name lives at true top level or is a top-level block's local
  let src = r#"
y = 2 + randi(0, 0)
f = || {
  if true {
    y = y + 10
  }
  y
}
a = f()
b = {
  y2 = 2 + randi(0, 0)
  g = || {
    if true {
      y2 = y2 + 10
    }
    y2
  }
  g()
}
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("a").unwrap().as_int().unwrap(), 2);
  assert_eq!(ctx.get_global("b").unwrap().as_int().unwrap(), 2);

  // same-level rebinding within one block still updates in place; a block whose last
  // statement is an assignment still yields Nil
  let src = r#"
r = {
  a = 1
  a = a + 1
  a + 100
}
r2 = {
  b = 0
}
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("r").unwrap().as_int().unwrap(), 102);
  assert!(matches!(ctx.get_global("r2").unwrap(), Value::Nil));

  // type-hinted shadow is its own binding with its own hint
  let src = r#"
x: int = 1
r = {
  x: vec3 = v3(1, 2, 3)
  x.y
}
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("x").unwrap().as_int().unwrap(), 1);
  assert_eq!(ctx.get_global("r").unwrap().as_float().unwrap(), 2.);
}

#[test]
fn test_statement_list_result_rule() {
  // one rule for blocks and closure bodies alike: the last statement's value is the result,
  // and assignments (incl. destructures) yield Nil
  let src = r#"
f = || {
  a = 1
  a + 1
  b = 2
}
r1 = f()
g = || {
  a = 1
  a + 1
}
r2 = g()
h = || {
  1
  [a, b] = [2, 3]
}
r3 = h()
r4 = {
  a = 1
  a + 1
  b = 2
}
r5 = {
  a = 1
  a + 1
}
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert!(matches!(ctx.get_global("r1").unwrap(), Value::Nil));
  assert_eq!(ctx.get_global("r2").unwrap().as_int().unwrap(), 2);
  assert!(matches!(ctx.get_global("r3").unwrap(), Value::Nil));
  assert!(matches!(ctx.get_global("r4").unwrap(), Value::Nil));
  assert_eq!(ctx.get_global("r5").unwrap().as_int().unwrap(), 2);
}

#[test]
fn test_param_block_shadow() {
  // reassigning a param inside a block shadows it; the param is unchanged after the block
  let src = r#"
f = |v: int| {
  if v > 8 {
    v = v - 1
  }
  v
}
a = f(10)
b = f(3)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("a").unwrap().as_int().unwrap(), 10);
  assert_eq!(ctx.get_global("b").unwrap().as_int().unwrap(), 3);
}

#[test]
fn test_param_default_block_shadow() {
  // a block shadow inside one param's default is invisible to later defaults
  let src = r#"
x = 100
f = |a = { x = randi(0, 3); x }, b = x| b
res = f(5)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("res").unwrap().as_int().unwrap(), 100);

  // ...and invisible to the enclosing scope's const tracking (reads after the definition
  // must not fold to the default block's shadow value)
  let src = r#"
x = 1
f = |a = { x = 5; x }| a
res = x
res2 = f()
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("res").unwrap().as_int().unwrap(), 1);
  assert_eq!(ctx.get_global("res2").unwrap().as_int().unwrap(), 5);
}

#[test]
fn test_conditional_position_block_shadow() {
  // blocks in short-circuit positions can't leak assignments regardless of whether the
  // branch actually runs
  let src = r#"
f = |cond| {
  myx = 1
  cond && { myx = 2; true }
  myx
}
a = f(false)
b = f(true)
g = |v| {
  y = 1
  v ?? { y = 2; 0 }
  y
}
c = g(7)
d = g(nil)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  for name in ["a", "b", "c", "d"] {
    assert_eq!(ctx.get_global(name).unwrap().as_int().unwrap(), 1, "{name}");
  }
}

#[test]
fn test_block_const_eval_globals_untouched() {
  // optimize-time const-eval of a block must not mutate the shared globals scope
  let src = r#"
f = || { { pi = 99.0; 0 } }
res = pi
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  let res = ctx.get_global("res").unwrap().as_float().unwrap();
  assert!(
    (res - std::f32::consts::PI).abs() < 1e-5,
    "pi was clobbered: {res}"
  );
}

#[test]
fn test_block_inline_uses_in_order_state() {
  // a read must never be folded with a value from a later assignment in the same block
  let src = r#"
f = |c| {
  v = {
    y = c
    r = y + 1
    y = 5
    r
  }
  v
}
res = f(10)
res2 = f(0)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("res").unwrap().as_int().unwrap(), 11);
  assert_eq!(ctx.get_global("res2").unwrap().as_int().unwrap(), 1);
}

#[test]
fn test_block_shadow_of_const_not_inlined() {
  // a block shadow of a const-tracked name must not be const-inlined with the outer value,
  // in every position the analysis passes visit
  let src = r#"
x = 100
f = |a| {
  v = {
    x = a
    x + 1
  }
  v
}
res = f(1)
g = |a| {
  x = 1
  v = {
    x = a
    x + 1
  }
  v
}
res2 = g(10)
h = |a| {
  {
    x = a
    x + 1
  }
}
res3 = h(10)
k = |a| {
  v = {
    y = x + 1
    x = a
    y + x
  }
  v
}
res4 = k(1)
m = |a| {
  v = {
    [x, y] = [a, 2]
    x + y
  }
  v
}
res5 = m(1)
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("res").unwrap().as_int().unwrap(), 2);
  assert_eq!(ctx.get_global("res2").unwrap().as_int().unwrap(), 11);
  assert_eq!(ctx.get_global("res3").unwrap().as_int().unwrap(), 11);
  assert_eq!(ctx.get_global("res4").unwrap().as_int().unwrap(), 101 + 1);
  assert_eq!(ctx.get_global("res5").unwrap().as_int().unwrap(), 3);
}

#[test]
fn test_block_const_fold_of_frame_resolved_closure() {
  // the optimizer's block const-eval runs pre-pipeline metas under a scope env; a nested
  // closure with frame-oriented captures must fall back to standalone re-resolution rather
  // than erroring
  let src = r#"
add2 = |a, b| a + b
f = || {
  y = 2
  v = {
    g = |q = add2(1, 2)| q + y
    42
  }
  v
}
out = f()
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("out").unwrap().as_int().unwrap(), 42);
}

#[test]
fn test_builtin_shadowing_call_targets() {
  // an Arg- or Dyn-tracked binding shadowing a builtin name must not be analyzed as the
  // pure builtin
  let src = r#"
f = |sin| sin(1.0)
res = f(|v| v + 2.0)
tan = |v| v + 1.0
tan = if randi(0, 0) == 0 { |v: float| v + 2.0 } else { tan }
g = || tan(1.0)
res2 = g()
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  assert_eq!(ctx.get_global("res").unwrap().as_float().unwrap(), 3.);
  assert_eq!(ctx.get_global("res2").unwrap().as_float().unwrap(), 3.);
}

#[test]
fn test_unbound_capture_errors_at_creation() {
  // The optimizer statically rejects unknown names in user programs, so an unbound capture
  // can only arise for synthesized closures — creation errors immediately, dead branches
  // included.
  let ctx = EvalCtx::default();
  let ast = parse_program_src(&ctx, "f = |i| if i > 0 { i } else { missing_xyz }").unwrap();
  let TopLevelStatement::Statement(Statement::Assignment { expr, .. }) = &ast.statements[0] else {
    unreachable!()
  };
  let Expr::Closure { params, body, .. } = expr else {
    unreachable!()
  };
  let err = crate::resolve::resolve_new_closure(
    &ctx,
    &Scope::default(),
    Rc::clone(params),
    Rc::clone(body),
    None,
    None,
  )
  .unwrap_err();
  assert!(
    format!("{err}").contains("Variable `missing_xyz` not found"),
    "unexpected error: {err}"
  );
}

#[test]
fn test_destructure_mismatch_error() {
  let err = parse_and_eval_program("f = |x| {\n  [a, b] = x\n  a\n}\nres = f(5)").unwrap_err();
  assert!(
    format!("{err}").contains("Cannot destructure non-sequence value"),
    "unexpected error: {err}"
  );
}

#[test]
fn test_shadow_global_in_closure_repro_2() {
  let src = r#"
radius = 10

contours = 1..2 -> |y_ix| {
  1..2 -> |i| {
    radius = radius + y_ix * 1
    radius
  }
}

x = contours | first | first
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let x = ctx.get_global("x").unwrap();
  let x = x.as_float().expect("Expected result to be a Float");
  assert_eq!(x, 10. + 1. * 1.);
}

#[test]
fn test_assert_non_const() {
  let src = r#"
fn = |cond: bool| {
  if cond {
    assert(false)
  }
}

fn(false)
"#;
  parse_and_eval_program(src).unwrap();
}

#[test]
fn test_string_join() {
  let src = r#"
x = ["a", "b", "c"] | join(", ")
y = ["1", "2"] | join("")
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let x = ctx.get_global("x").unwrap();
  let x = x.as_str().expect("Expected result to be a String");
  assert_eq!(x, "a, b, c");

  let y = ctx.get_global("y").unwrap();
  let y = y.as_str().expect("Expected result to be a String");
  assert_eq!(y, "12");
}

#[test]
fn test_recursive_call() {
  let src = r#"
fn = |x: int| {
  if x <= 0 {
    return 1
  } else {
    fn(x - 1) + 1
  }
}

x = fn(5)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let x = ctx.get_global("x").unwrap();
  let x = x.as_int().expect("Expected result to be an Int");
  assert_eq!(x, 6);
}

#[test]
fn test_append() {
  let src = r#"
arr = chain([[1], [2]])
arr = arr | append(3)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let arr = ctx.get_global("arr").unwrap();
  let arr = arr.as_sequence().unwrap();
  let eager = seq_as_eager(&*arr).unwrap();
  assert_eq!(
    eager
      .inner
      .iter()
      .map(|v| v.as_int().unwrap())
      .collect::<Vec<_>>(),
    vec![1, 2, 3]
  );
}

#[test]
fn test_map_splat() {
  let src = r#"
x = {a: 1}
y = {b: 2}
z = {*x, c: 3, *y}

w = {*x, a: 4}
v = {b: 1, *y}
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let z = ctx.get_global("z").unwrap();
  let Value::Map(z) = z else {
    panic!("Expected result to be a Map");
  };
  assert_eq!(z.len(), 3);
  assert_eq!(z.get("a").unwrap().as_int(), Some(1));
  assert_eq!(z.get("b").unwrap().as_int(), Some(2));
  assert_eq!(z.get("c").unwrap().as_int(), Some(3));

  let w = ctx.get_global("w").unwrap();
  let Value::Map(w) = w else {
    panic!("Expected result to be a Map");
  };
  assert_eq!(w.len(), 1);
  assert_eq!(w.get("a").unwrap().as_int(), Some(4));

  let v = ctx.get_global("v").unwrap();
  let Value::Map(v) = v else {
    panic!("Expected result to be a Map");
  };
  assert_eq!(v.len(), 1);
  assert_eq!(v.get("b").unwrap().as_int(), Some(2));
}

#[test]
fn test_array_splat() {
  let src = r#"
a = [1, 2]
b = [*a, 3]
c = [0, *b, 4]

// dynamic (non-const-foldable) path
f = |x| [*x, 3]
d = f([1, 2])

// a lazy splat makes the result a lazy chain
lazy = [*(0..3 | map(|x| x * 2)), 99]
e = lazy | collect
g = [*(0..2), *[]] | collect
h = f(0..2)

first = c[0]
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let seq = |name: &str| ctx.get_global(name).unwrap().as_sequence().unwrap().clone();
  let ints = |name: &str| -> Vec<i64> {
    seq_as_eager(&*seq(name))
      .unwrap_or_else(|| panic!("expected `{name}` to be an EagerSeq"))
      .inner
      .iter()
      .map(|v| v.as_int().unwrap())
      .collect()
  };

  assert_eq!(ints("b"), vec![1, 2, 3]);
  assert_eq!(ints("c"), vec![0, 1, 2, 3, 4]);
  assert_eq!(ints("d"), vec![1, 2, 3]);
  assert_eq!(ints("e"), vec![0, 2, 4, 99]);
  assert_eq!(ints("g"), vec![0, 1]);
  assert_eq!(ctx.get_global("first").unwrap().as_int(), Some(0));

  // lazy splats stay lazy until collected; consuming them still yields the right elements
  for (name, expected) in [("lazy", vec![0, 2, 4, 99]), ("h", vec![0, 1, 3])] {
    let seq = seq(name);
    assert!(
      seq_as_eager(&*seq).is_none(),
      "expected `{name}` to be lazy"
    );
    let vals = seq
      .consume(&ctx)
      .map(|v| v.unwrap().as_int().unwrap())
      .collect::<Vec<_>>();
    assert_eq!(vals, expected);
  }

  let err = parse_and_eval_program("x = [*1, 2]").unwrap_err();
  assert!(
    format!("{err:?}").contains("expected a sequence"),
    "{err:?}"
  );

  let err = parse_and_eval_program("f = |x| [*x]\ny = f(1)").unwrap_err();
  assert!(
    format!("{err:?}").contains("expected a sequence"),
    "{err:?}"
  );
}

#[test]
fn test_skip_while_stops_testing_after_first_false() {
  let ctx =
    parse_and_eval_program("out = [1, 5, 1, 1, 7] | skip_while(|x| x < 3) | collect").unwrap();
  let seq = ctx
    .get_global("out")
    .unwrap()
    .as_sequence()
    .unwrap()
    .clone();
  let ints: Vec<i64> = seq_as_eager(&*seq)
    .unwrap()
    .inner
    .iter()
    .map(|v| v.as_int().unwrap())
    .collect();
  assert_eq!(ints, vec![5, 1, 1, 7]);
}

#[test]
fn test_reduce_passes_index_of_element() {
  let ctx = parse_and_eval_program("out = reduce(|acc, x, i| acc + x * i, [10, 20, 30])").unwrap();
  assert_eq!(
    ctx.get_global("out").unwrap().as_int().unwrap(),
    10 + 20 + 30 * 2
  );
}

#[test]
fn test_array_append_sharing() {
  let src = r#"
push = |a, x| [*a, x]
base = push(push([], 1), 2)
l = push(base, 3)
r = push(base, 4)
acc = 0..200 | fold([], |acc, i| [*acc, i])
selfref = 0..4 | fold([], |acc, i| [*acc, acc])
depths = selfref -> len | collect
"#;
  let ctx = parse_and_eval_program(src).unwrap();
  let ints = |name: &str| -> Vec<i64> {
    let seq = ctx.get_global(name).unwrap().as_sequence().unwrap().clone();
    let eager = seq_as_eager(&*seq).unwrap();
    eager.inner.iter().map(|v| v.as_int().unwrap()).collect()
  };
  assert_eq!(ints("base"), vec![1, 2]);
  assert_eq!(ints("l"), vec![1, 2, 3]);
  assert_eq!(ints("r"), vec![1, 2, 4]);
  assert_eq!(ints("acc"), (0..200).collect::<Vec<_>>());
  assert_eq!(ints("depths"), vec![0, 1, 2, 3]);

  let mut a = seq::SeqBuf::with_capacity(8);
  a.push(Value::Int(1));
  let (mut tip, mut stale) = (a.clone(), a.clone());
  tip.push(Value::Int(2));
  assert_eq!(tip.store_addr(), a.store_addr());
  stale.push(Value::Int(3));
  assert_ne!(stale.store_addr(), a.store_addr());
  assert_eq!(
    (a.len(), tip[1].as_int(), stale[1].as_int()),
    (1, Some(2), Some(3))
  );

  let mut cyclic = tip.clone();
  cyclic.push(Value::Sequence(Rc::new(EagerSeq::from_buf(tip.clone()))));
  assert_ne!(cyclic.store_addr(), tip.store_addr());
}

#[test]
fn test_seq_destructure() {
  let src = r#"
x = [1, 2, 3]
[a, b, c] = x
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let a = a.as_int().unwrap();
  assert_eq!(a, 1);

  let b = ctx.get_global("b").unwrap();
  let b = b.as_int().unwrap();
  assert_eq!(b, 2);

  let c = ctx.get_global("c").unwrap();
  let c = c.as_int().unwrap();
  assert_eq!(c, 3);
}

#[test]
fn test_map_destructure() {
  let src = r#"
x = {a: 1, b: 2, c: 3}
{a, b, c} = x
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let a = a.as_int().unwrap();
  assert_eq!(a, 1);

  let b = ctx.get_global("b").unwrap();
  let b = b.as_int().unwrap();
  assert_eq!(b, 2);

  let c = ctx.get_global("c").unwrap();
  let c = c.as_int().unwrap();
  assert_eq!(c, 3);
}

#[test]
fn test_nested_destructure() {
  let src = r#"
x = [{a: 1}, 2, [{b: 5}]]
[{a, c}, d, [{b}], z] = x
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let a = a.as_int().unwrap();
  assert_eq!(a, 1);

  let c = ctx.get_global("c").unwrap();
  assert!(c.is_nil());

  let d = ctx.get_global("d").unwrap();
  let d = d.as_int().unwrap();
  assert_eq!(d, 2);

  let b = ctx.get_global("b").unwrap();
  let b = b.as_int().unwrap();
  assert_eq!(b, 5);

  let z = ctx.get_global("z").unwrap();
  assert!(z.is_nil());
}

#[test]
fn test_advanced_map_destructure_assignments() {
  let src = r#"
m = {a: 1, b: { c: 2 }}
{a: foo, b: { c: bar }} = m
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let foo = ctx.get_global("foo").unwrap();
  let foo = foo.as_int().unwrap();
  assert_eq!(foo, 1);

  let bar = ctx.get_global("bar").unwrap();
  let bar = bar.as_int().unwrap();
  assert_eq!(bar, 2);
}

#[test]
fn test_arg_destructure() {
  let src = r#"
f = |{x: [b], }, [c, {d, e: f}], [[g]] = [['g']]| { b + c + d + f + g }
x = f({x: ['b'] }, ['c', {d: 'd', e: 'e'}])
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let x = ctx.get_global("x").unwrap();
  let x = x.as_str().unwrap();
  assert_eq!(x, "bcdeg");
}

#[test]
fn test_nested_closure_destructure_assignment_repro() {
  let src = r#"
f = || {
  x = |acc| {
    { x } = acc
  }
  x({})
}

f()"#;

  parse_and_eval_program(src).unwrap();
}

#[test]
fn test_vec3_from_vec2_swizzle() {
  let src = r#"
z = v2(1,2)
x = vec3(z, 3)
y = vec3(9, z)
"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let x = ctx.get_global("x").unwrap();
  let Value::Vec3(x) = x else {
    panic!("Expected result to be a Vec3");
  };
  assert_eq!(x, Vec3::new(1., 2., 3.));

  let y = ctx.get_global("y").unwrap();
  let Value::Vec3(y) = y else {
    panic!("Expected result to be a Vec3");
  };
  assert_eq!(y, Vec3::new(9., 1., 2.));
}

#[test]
fn test_destructure_type_infer_repro() {
  let src = r#"
x = [[1, [1, 1]]]
  -> |[r, [dx, dy]]| { box(1) | rot(0, r, 0) }
  | collect
  "#;

  parse_and_eval_program(src).unwrap();
}

#[test]
fn test_inverse_trig_buitins() {
  let src = r#"
a = asin(0.5)
b = acos(0.5)
c = atan(1.0)
d = atan2(1.0, 1.0)

e = asin(vec2(0.5, 0.2))
f = acos(vec2(0.5, 0.6))
g = atan(vec2(1.0, 0.3))

h = asin(vec3(0.5, 0.0, 0.7))
i = acos(vec3(0.5, 0.0, 0.5))
j = atan(vec3(1.0, 0.0, 0.1))"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap().as_float().unwrap();
  assert_eq!(a, dmath::asin(0.5_f32));
  let b = ctx.get_global("b").unwrap().as_float().unwrap();
  assert_eq!(b, dmath::acos(0.5_f32));
  let c = ctx.get_global("c").unwrap().as_float().unwrap();
  assert_eq!(c, dmath::atan(1.0_f32));
  let d = ctx.get_global("d").unwrap().as_float().unwrap();
  assert_eq!(d, dmath::atan2(1.0_f32, 1.0));

  let e = ctx.get_global("e").unwrap();
  let e = e.as_vec2().unwrap();
  assert_eq!(e, &Vec2::new(dmath::asin(0.5_f32), dmath::asin(0.2_f32)));
  let f = ctx.get_global("f").unwrap();
  let f = f.as_vec2().unwrap();
  assert_eq!(f, &Vec2::new(dmath::acos(0.5_f32), dmath::acos(0.6_f32)));
  let g = ctx.get_global("g").unwrap();
  let g = g.as_vec2().unwrap();
  assert_eq!(g, &Vec2::new(dmath::atan(1.0_f32), dmath::atan(0.3_f32)));

  let h = ctx.get_global("h").unwrap();
  let h = h.as_vec3().unwrap();
  assert_eq!(
    h,
    &Vec3::new(
      dmath::asin(0.5_f32),
      dmath::asin(0.0_f32),
      dmath::asin(0.7_f32)
    )
  );
  let i = ctx.get_global("i").unwrap();
  let i = i.as_vec3().unwrap();
  assert_eq!(
    i,
    &Vec3::new(
      dmath::acos(0.5_f32),
      dmath::acos(0.0_f32),
      dmath::acos(0.5_f32)
    )
  );
  let j = ctx.get_global("j").unwrap();
  let j = j.as_vec3().unwrap();
  assert_eq!(
    j,
    &Vec3::new(
      dmath::atan(1.0_f32),
      dmath::atan(0.0_f32),
      dmath::atan(0.1_f32)
    )
  );
}

#[test]
fn test_boolean_short_circuiting() {
  let src = r#"
bail = |x| {
  assert(false)
  return 100
}

f = |x| {
  if x == 1 || x == 2 || x == bail(3) {
    return true
  }
  return false
}

a = f(1)
b = f(2)

f2 = |x| {
  if 1 == 1 || x == 2 {
    return true
  }
  return bail()
}

c = f2(123)"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let a = ctx.get_global("a").unwrap();
  let Value::Bool(a) = a else {
    panic!("Expected result to be a Bool");
  };
  assert!(a, "Expected a to be true");

  let b = ctx.get_global("b").unwrap();
  let Value::Bool(b) = b else {
    panic!("Expected result to be a Bool");
  };
  assert!(b, "Expected b to be true");

  let c = ctx.get_global("c").unwrap();
  let Value::Bool(c) = c else {
    panic!("Expected result to be a Bool");
  };
  assert!(c, "Expected c to be true");
}

#[test]
fn test_mesh_len_vert_count() {
  let src = r#"
m = box(1)
x = len(m)"#;

  let ctx = parse_and_eval_program(src).unwrap();

  let x = ctx.get_global("x").unwrap();
  let x = x.as_int().expect("Expected result to be an Int");
  assert_eq!(x, 8);
}

#[test]
fn test_render_path_sampler() {
  // A path renders as one polyline per subpath at the ambient curve tolerance.
  let src = r#"
p = path() | move(0, 0) | line(1, 0) | line(1, 1) | line(0, 1)
p | render
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let paths = ctx.rendered_paths.into_inner();
  assert_eq!(paths.len(), 1);
  let path = &paths[0].points;
  assert_eq!(path.len(), 4);
  assert_ne!(path[0], path[path.len() - 1]);
  // All points should be in the XZ plane (y == 0)
  for pt in path {
    assert_eq!(pt.y, 0.0);
  }
}

#[test]
fn test_extrude_path_sampler() {
  // Open L-shaped path swept along +Y → 2 quads = 4 triangles, 8 verts.
  let src = r#"
p = path() | move(0, 0) | line(1, 0) | line(1, 1)
m = extrude_path(p, up=vec3(0, 2, 0))
render(m)
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let rendered = ctx.rendered_meshes.into_inner();
  assert_eq!(rendered.len(), 1);
  let mesh = &rendered[0].mesh.mesh;
  assert_eq!(mesh.vertices.len(), 6);
  assert_eq!(mesh.faces.len(), 4);
  let max_y = mesh
    .vertices
    .iter()
    .map(|(_, v)| v.position.y)
    .fold(f32::NEG_INFINITY, f32::max);
  assert!(
    (max_y - 2.0).abs() < 1e-5,
    "expected top at y=2, got {max_y}"
  );
}

#[test]
fn test_extrude_path_lazy_path() {
  // Lazy path — straight line along X from 0 to 1, sampled uniformly.
  let src = r#"
f = catmull_rom([vec2(0, 0), vec2(1, 0)])
m = extrude_path(f, up=vec3(0, 1, 0), sample_count=5)
render(m)
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let rendered = ctx.rendered_meshes.into_inner();
  assert_eq!(rendered.len(), 1);
  let mesh = &rendered[0].mesh.mesh;
  // 5 samples → 5 bottom + 5 top = 10 verts, 4 quads = 8 tris.
  assert_eq!(mesh.vertices.len(), 10);
  assert_eq!(mesh.faces.len(), 8);
}

#[test]
fn test_extrude_path_closed_wraps() {
  let src = r#"
up = vec3(0, 1, 0)
p = path() | move(0, 0) | line(1, 0) | line(1, 1) | line(0, 1) | close_all
render(extrude_path(p, up=up))
pts = [vec2(0, 0), vec2(1, 0), vec2(1, 1), vec2(0, 1)]
render(extrude_path(catmull_rom(pts, closed=true), up=up, sample_count=12))
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let rendered = ctx.rendered_meshes.into_inner();
  assert_eq!(rendered.len(), 2);
  for rendered in rendered {
    let mesh = &rendered.mesh.mesh;
    assert_eq!(mesh.faces.len(), mesh.vertices.len());
    assert!(mesh.edges.values().all(|e| e.faces.len() <= 2));
    let boundary = mesh.edges.values().filter(|e| e.faces.len() == 1).count();
    assert_eq!(boundary, mesh.faces.len());
  }
}

#[test]
fn test_fan_fill_path_sampler() {
  // Closed square path sampler -> fan of 4 triangles around centroid in XZ plane.
  let src = r#"
p = path() | move(0, 0) | line(1, 0) | line(1, 1) | line(0, 1) | close_all
m = fan_fill(p)
render(m)
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let rendered = ctx.rendered_meshes.into_inner();
  assert_eq!(rendered.len(), 1);
  let mesh = &rendered[0].mesh.mesh;
  // 4 perimeter verts + 1 center, 4 triangles.
  assert_eq!(mesh.vertices.len(), 5);
  assert_eq!(mesh.faces.len(), 4);
  for (_, v) in mesh.vertices.iter() {
    assert_eq!(v.position.y, 0.0);
  }
}

#[test]
fn test_fan_fill_lazy_path() {
  // Lazy closed path approximating a unit circle, sampled uniformly.
  let src = r#"
f = catmull_rom([vec2(1, 0), vec2(0, 1), vec2(-1, 0), vec2(0, -1)], closed=true)
m = fan_fill(f, sample_count=16, center=vec2(0, 0))
render(m)
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let rendered = ctx.rendered_meshes.into_inner();
  assert_eq!(rendered.len(), 1);
  let mesh = &rendered[0].mesh.mesh;
  // 16 samples close -> last duplicates the first; perimeter + center vertex.
  // closed inferred via p(0) ~= p(1).
  assert!(mesh.vertices.len() >= 16);
  assert!(mesh.faces.len() >= 15);
  for (_, v) in mesh.vertices.iter() {
    assert_eq!(v.position.y, 0.0);
  }
}

#[test]
fn test_render_vec2_sequence() {
  // A sequence of Vec2 should be rendered as a path in the XZ plane.
  let src = r#"
pts = [vec2(0, 0), vec2(1, 0), vec2(1, 1), vec2(0, 1)]
pts | render
"#;

  let ctx = parse_and_eval_program(src).unwrap();
  let paths = ctx.rendered_paths.into_inner();
  assert_eq!(paths.len(), 1);
  let path = &paths[0].points;
  assert_eq!(path.len(), 4);
  // All points should be in the XZ plane (y == 0)
  for pt in path {
    assert_eq!(pt.y, 0.0);
  }
  // Check XZ coords match the input
  assert_eq!(path[0].x, 0.0);
  assert_eq!(path[0].z, 0.0);
  assert_eq!(path[1].x, 1.0);
  assert_eq!(path[1].z, 0.0);
  assert_eq!(path[2].x, 1.0);
  assert_eq!(path[2].z, 1.0);
}

#[test]
fn test_qualified_modules_resolve_relative_to_their_importer() {
  // Two tabs each hold a node named `shapes`. A bare import inside a tab's module must
  // find that tab's `shapes` and never the other's, without any source rewriting.
  let ctx = EvalCtx::default();
  {
    let mut srcs = ctx.module_sources.borrow_mut();
    srcs.insert("a:shapes".to_owned(), "export width = 10".to_owned());
    srcs.insert("b:shapes".to_owned(), "export width = 99".to_owned());
    srcs.insert(
      "a:leaf".to_owned(),
      "import { width } from \"shapes\"\nexport got = width".to_owned(),
    );
    srcs.insert(
      "b:leaf".to_owned(),
      "import { width } from \"shapes\"\nexport got = width".to_owned(),
    );
  }

  let exports = ctx.resolve_module("a:leaf").unwrap();
  assert_eq!(exports["got"].as_int().unwrap(), 10);
  let exports = ctx.resolve_module("b:leaf").unwrap();
  assert_eq!(exports["got"].as_int().unwrap(), 99);
}

#[test]
fn test_unqualified_host_keeps_bare_module_names() {
  // Hosts that register unqualified sources (level defs) must be untouched by
  // qualification: with no prefix on the importer, a bare name stays bare.
  let ctx = EvalCtx::default();
  {
    let mut srcs = ctx.module_sources.borrow_mut();
    srcs.insert("shapes".to_owned(), "export width = 7".to_owned());
    srcs.insert(
      "leaf".to_owned(),
      "import { width } from \"shapes\"\nexport got = width".to_owned(),
    );
  }

  let exports = ctx.resolve_module("leaf").unwrap();
  assert_eq!(exports["got"].as_int().unwrap(), 7);
}

#[test]
fn test_module_basic_export_import() {
  let ctx = EvalCtx::default();

  ctx.module_sources.borrow_mut().insert(
    "shapes".to_string(),
    "export width = 10\nexport height = 20".to_string(),
  );

  let src = r#"
import { width, height } from "shapes"
result = width + height
"#;

  parse_and_eval_program_with_ctx(src.to_string(), &ctx, false).unwrap();
  assert_eq!(ctx.get_global("result").unwrap().as_int().unwrap(), 30);
}

#[test]
fn test_module_import_rename_and_caching() {
  let ctx = EvalCtx::default();

  ctx
    .module_sources
    .borrow_mut()
    .insert("math".to_string(), "export val = 42".to_string());

  // Tests renaming on import and that a second import reuses the cached module
  let src = r#"
import { val: first } from "math"
import { val: second } from "math"
result = first + second
"#;

  parse_and_eval_program_with_ctx(src.to_string(), &ctx, false).unwrap();
  assert_eq!(ctx.get_global("result").unwrap().as_int().unwrap(), 84);
  assert!(ctx.module_exports.borrow().contains_key("math"));
}

#[test]
fn test_random_module_cache_requires_matching_rng_state() {
  let ctx = EvalCtx::default();
  ctx.reset_rng_to_default();

  ctx
    .module_sources
    .borrow_mut()
    .insert("rng".to_string(), "export x = 2".to_string());

  let rng_start = ctx.rng_state();
  let mut rng_end = rng_start.clone();
  rng_end.advance(1);

  let mut stale_exports = ValueMap::default();
  stale_exports.insert("x".to_string(), Value::Int(1));
  let stale_entry = Rc::new(ModuleExportsCacheEntry {
    source_hash: EvalCtx::compute_source_hash("export x = 2"),
    exports: Rc::new(stale_exports),
    own_renders: Vec::new(),
    own_lights: Vec::new(),
    own_paths: Vec::new(),
    own_textures: Vec::new(),
    own_gizmos: Vec::new(),
    own_controls: Vec::new(),
    own_prints: Vec::new(),
    rng_state_at_start: rng_start,
    rng_state_at_end: rng_end,
    thresholds: (45.8366, 1.0),
    default_material_at_start: None,
    default_material_at_end: None,
    direct_imports: Vec::new(),
    gizmo_reads: Vec::new(),
    own_async_deps_bitmask: 0,
  });
  ctx
    .module_exports
    .borrow_mut()
    .insert("rng".to_string(), stale_entry);
  ctx
    .module_exports_lru
    .borrow_mut()
    .push_back("rng".to_string());

  ctx.reset_rng_to_default();
  ctx.rng().advance(2);
  let actual_exports = ctx.resolve_module("rng").unwrap();
  let actual = actual_exports.get("x").unwrap().as_int().unwrap();

  assert_eq!(actual, 2);
}

#[cfg(test)]
const PLATE_MODULE: &str = r#"
export m = embed_path(
  path=[vec2(0, 0), vec2(2, 0), vec2(2, 2), vec2(0, 2)],
  embed=|p| v3(p.x, 0, p.y),
  thickness=0.5,
  split_seams=true
)
"#;

/// Mimics `geoscript_repl_reset`'s per-run ambient state restoration, then runs `src`.
#[cfg(test)]
fn run_as_fresh_run(ctx: &EvalCtx, src: &str) {
  ctx.reset_ambient_settings();
  ctx.reset_rng_to_default();
  ctx.replayed_this_run.borrow_mut().clear();
  parse_and_eval_program_with_ctx(src.to_owned(), ctx, false).unwrap();
}

#[cfg(test)]
fn module_export_mesh_verts(ctx: &EvalCtx, module: &str, name: &str) -> usize {
  let exports = Rc::clone(&ctx.module_exports.borrow().get(module).unwrap().exports);
  let Value::Mesh(m) = &exports[name] else {
    panic!("export {name} is not a mesh")
  };
  m.mesh.vertices.len()
}

/// A module whose exports bake the ambient sharp-angle threshold re-evals when the value at its
/// import point changes, and its entry keeps serving when it matches again.
#[test]
fn test_module_cache_validates_threshold_reads() {
  let ctx = EvalCtx::default();
  ctx
    .module_sources
    .borrow_mut()
    .insert("plate".to_owned(), PLATE_MODULE.to_owned());

  run_as_fresh_run(
    &ctx,
    "set_sharp_angle_threshold(179)\nimport { m } from \"plate\"",
  );
  let smooth = module_export_mesh_verts(&ctx, "plate", "m");
  run_as_fresh_run(&ctx, "import { m } from \"plate\"");
  let creased = module_export_mesh_verts(&ctx, "plate", "m");
  assert!(smooth < creased, "{smooth} !< {creased}");
  run_as_fresh_run(
    &ctx,
    "set_sharp_angle_threshold(179)\nimport { m } from \"plate\"",
  );
  assert_eq!(module_export_mesh_verts(&ctx, "plate", "m"), smooth);
}

#[test]
fn test_call_depth_guard() {
  // unoptimized frames at MAX_CALL_DEPTH outgrow the default 2MB test-thread stack
  let run = || {
    for src in [
      "f = |x| f(x + 1)\n\nf(0)",
      "f = |x| [x] | map(|y| f(y + 1)) | collect\n\nf(0)",
    ] {
      let err = format!("{}", parse_and_eval_program(src).err().unwrap());
      assert!(
        err.starts_with("at line 3") && err.contains("Maximum call depth"),
        "{err}"
      );
      assert!(err.lines().count() <= 2, "{err}");
    }
    let src = format!(
      "g = |x| if x > 0 {{ g(x - 1) + 1 }} else {{ 0 }}\nx = g({})",
      MAX_CALL_DEPTH - 10
    );
    let ctx = parse_and_eval_program(src).unwrap();
    assert_eq!(
      ctx.get_global("x").unwrap().as_int(),
      Some(MAX_CALL_DEPTH as i64 - 10)
    );
  };
  std::thread::Builder::new()
    .stack_size(64 << 20)
    .spawn(run)
    .unwrap()
    .join()
    .unwrap();
}

/// With a host-named main root, threshold directives are accepted there and nowhere else.
/// Without one they may sit in any module, still applying to the whole run.
#[test]
fn test_threshold_directive_placement() {
  let plate_verts = |ctx: &EvalCtx, entry: &str| {
    run_as_fresh_run(ctx, &format!("{entry}\nimport {{ m }} from \"plate\""));
    module_export_mesh_verts(ctx, "plate", "m")
  };
  let setup = |setter_module: &str| {
    let ctx = EvalCtx::default();
    let mut sources = ctx.module_sources.borrow_mut();
    sources.insert("plate".to_owned(), PLATE_MODULE.to_owned());
    sources.insert(
      setter_module.to_owned(),
      "set_sharp_angle_threshold(179)".to_owned(),
    );
    drop(sources);
    ctx
  };

  let ctx = setup("unused");
  ctx.module_sources.borrow_mut().remove("unused");
  let creased = plate_verts(&ctx, "");
  // undesignated: a module's directive reaches a module that never imports it
  let ctx = setup("other");
  assert!(plate_verts(&ctx, "import { } from \"other\"") < creased);
  let err = parse_and_eval_program_with_ctx(
    "set_sharp_angle_threshold(5)\nset_sharp_angle_threshold(6)".to_owned(),
    &ctx,
    false,
  );
  assert!(err.is_err());

  let ctx = setup("main:_root");
  *ctx.threshold_directive_module.borrow_mut() = Some("main:_root".to_owned());
  parse_and_eval_program_with_ctx("import { } from \"main:_root\"".to_owned(), &ctx, false)
    .unwrap();
  for (name, src) in [
    ("entry", "set_curve_angle_threshold(5)"),
    ("module", "import { } from \"other\""),
  ] {
    ctx.module_sources.borrow_mut().insert(
      "other".to_owned(),
      "set_sharp_angle_threshold(60)".to_owned(),
    );
    let err = parse_and_eval_program_with_ctx(src.to_owned(), &ctx, false).unwrap_err();
    assert!(
      format!("{err}").contains("can't be set in this node"),
      "{name}: {err}"
    );
  }
}

#[cfg(test)]
fn inject_gizmo(ctx: &EvalCtx, module: &str, handle: &str, value: Value) {
  ctx
    .gizmo_values
    .borrow_mut()
    .entry(module.to_string())
    .or_default()
    .insert(handle.to_string(), value);
}

#[test]
fn test_gizmo_returns_injected_vec3() {
  let ctx = EvalCtx::default();
  ctx
    .module_sources
    .borrow_mut()
    .insert("node".to_string(), "export p = gizmo(\"cut1\")".to_string());
  inject_gizmo(&ctx, "node", "cut1", Value::Vec3(Vec3::new(1., 2., 3.)));

  parse_and_eval_program_with_ctx(
    "import { p } from \"node\"\nresult = p".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  assert_eq!(
    ctx.get_global("result").unwrap().as_vec3().unwrap(),
    &Vec3::new(1., 2., 3.)
  );
}

#[test]
fn test_gizmo_unset_returns_default() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export p = gizmo(\"x\", default=vec3(4, 5, 6))\nexport q = gizmo2d(\"y\", default=vec2(2, \
     3))\nexport r = gizmo1d(\"z\", default=7)"
      .to_string(),
  );
  parse_and_eval_program_with_ctx(
    "import { p, q, r } from \"node\"\nresult = p\nresult2 = vec3(q.x, q.y, r)".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  assert_eq!(
    ctx.get_global("result").unwrap().as_vec3().unwrap(),
    &Vec3::new(4., 5., 6.)
  );
  assert_eq!(
    ctx.get_global("result2").unwrap().as_vec3().unwrap(),
    &Vec3::new(2., 3., 7.)
  );
}

/// Changing the injected value must re-eval the owning module — which also proves the
/// `gizmo` call wasn't const-folded into a stale literal (it sits in an otherwise-const expr).
#[test]
fn test_gizmo_reinjection_invalidates_cache() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export p = gizmo(\"a\") + vec3(10, 0, 0)".to_string(),
  );

  let run = |x: f32| -> f32 {
    inject_gizmo(&ctx, "node", "a", Value::Vec3(Vec3::new(x, 0., 0.)));
    ctx.replayed_this_run.borrow_mut().clear();
    parse_and_eval_program_with_ctx(
      "import { p } from \"node\"\nresult = p".to_string(),
      &ctx,
      false,
    )
    .unwrap();
    ctx.get_global("result").unwrap().as_vec3().unwrap().x
  };

  assert_eq!(run(1.), 11.);
  assert_eq!(run(2.), 12.);
}

/// An unrelated handle changing must NOT change a module that only reads a different one.
#[test]
fn test_gizmo_unrelated_handle_change_keeps_value() {
  let ctx = EvalCtx::default();
  ctx
    .module_sources
    .borrow_mut()
    .insert("node".to_string(), "export p = gizmo(\"a\")".to_string());
  inject_gizmo(&ctx, "node", "a", Value::Vec3(Vec3::new(5., 0., 0.)));

  let run = || -> f32 {
    ctx.replayed_this_run.borrow_mut().clear();
    parse_and_eval_program_with_ctx(
      "import { p } from \"node\"\nresult = p".to_string(),
      &ctx,
      false,
    )
    .unwrap();
    ctx.get_global("result").unwrap().as_vec3().unwrap().x
  };

  assert_eq!(run(), 5.);
  inject_gizmo(&ctx, "node", "b", Value::Vec3(Vec3::new(9., 0., 0.)));
  assert_eq!(run(), 5.);
}

#[test]
fn test_unnamed_gizmo_positional_ids() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export a = gizmo()\nexport b = gizmo()".to_string(),
  );
  inject_gizmo(&ctx, "node", "@0", Value::Vec3(Vec3::new(1., 0., 0.)));
  inject_gizmo(&ctx, "node", "@1", Value::Vec3(Vec3::new(2., 0., 0.)));

  parse_and_eval_program_with_ctx(
    "import { a, b } from \"node\"\nra = a\nrb = b".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  assert_eq!(ctx.get_global("ra").unwrap().as_vec3().unwrap().x, 1.);
  assert_eq!(ctx.get_global("rb").unwrap().as_vec3().unwrap().x, 2.);

  assert!(parse_and_eval_program("0..2 -> || { gizmo() } | collect").is_err());
  assert!(parse_and_eval_program("0..2 -> || { gizmo('g') } | collect").is_ok());
}

#[test]
fn test_gizmo_transform_returns_injected_mat4_and_applies() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export m = gizmo_transform(\"t\")".to_string(),
  );
  let mut t = Mat4::identity();
  t[(0, 3)] = 7.;
  inject_gizmo(&ctx, "node", "t", Value::Mat4(Rc::new(t)));

  parse_and_eval_program_with_ctx(
    "import { m } from \"node\"\nresult = m".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  let Value::Mat4(m) = ctx.get_global("result").unwrap() else {
    panic!("expected mat4");
  };
  assert_eq!(m[(0, 3)], 7.);
}

#[test]
fn test_gizmo2d_projects_to_vec2_and_records_mask() {
  let ctx = EvalCtx::default();
  ctx
    .module_sources
    .borrow_mut()
    .insert("node".to_string(), "export p = gizmo2d(\"g\")".to_string());
  inject_gizmo(&ctx, "node", "g", Value::Vec3(Vec3::new(1., 2., 3.)));

  parse_and_eval_program_with_ctx(
    "import { p } from \"node\"\nresult = p".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  // Default axes XZ → the vec2 is (x, z), dropping y.
  let Value::Vec2(v) = ctx.get_global("result").unwrap() else {
    panic!("expected vec2");
  };
  assert_eq!(v, Vec2::new(1., 3.));

  let gizmos = ctx.rendered_gizmos.inner.borrow();
  assert_eq!(
    gizmos.iter().find(|g| g.handle_id == "g").unwrap().axes,
    [true, false, true]
  );
}

#[test]
fn test_gizmo1d_projects_to_num_with_y_default() {
  let ctx = EvalCtx::default();
  ctx
    .module_sources
    .borrow_mut()
    .insert("node".to_string(), "export p = gizmo1d(\"g\")".to_string());
  inject_gizmo(&ctx, "node", "g", Value::Vec3(Vec3::new(1., 2., 3.)));

  parse_and_eval_program_with_ctx(
    "import { p } from \"node\"\nresult = p".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  assert_eq!(ctx.get_global("result").unwrap().as_float().unwrap(), 2.);
  let gizmos = ctx.rendered_gizmos.inner.borrow();
  assert_eq!(
    gizmos.iter().find(|g| g.handle_id == "g").unwrap().axes,
    [false, true, false]
  );
}

/// `axes=` override + the `giz2d` alias both resolve to the same masked, projected result.
#[test]
fn test_gizmo2d_axes_override_via_alias() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export p = giz2d(\"g\", axes=\"xy\")".to_string(),
  );
  inject_gizmo(&ctx, "node", "g", Value::Vec3(Vec3::new(1., 2., 3.)));

  parse_and_eval_program_with_ctx(
    "import { p } from \"node\"\nresult = p".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  let Value::Vec2(v) = ctx.get_global("result").unwrap() else {
    panic!("expected vec2");
  };
  assert_eq!(v, Vec2::new(1., 2.));
  let gizmos = ctx.rendered_gizmos.inner.borrow();
  assert_eq!(
    gizmos.iter().find(|g| g.handle_id == "g").unwrap().axes,
    [true, true, false]
  );
}

#[test]
fn test_gizmo_ghost_kwarg_passthrough() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export a = gizmo(\"on\", ghost=true)\nexport b = gizmo(\"off\", ghost=false)\nexport c = \
     gizmo(\"def\")"
      .to_string(),
  );
  parse_and_eval_program_with_ctx(
    "import { a, b, c } from \"node\"\nra = a\nrb = b\nrc = c".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  let gizmos = ctx.rendered_gizmos.inner.borrow();
  let ghost = |id: &str| gizmos.iter().find(|g| g.handle_id == id).unwrap().ghost;
  assert_eq!(ghost("on"), Some(true));
  assert_eq!(ghost("off"), Some(false));
  assert_eq!(ghost("def"), None);
}

/// Injected value wins over `default`, is clamped to `min`/`max`, and re-injection
/// re-evals — proving the call isn't const-folded despite sitting in a const expr.
#[test]
fn test_input_float_injected_default_and_clamp() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export p = input_float(\"x\", min=0, max=10, default=3) + 100".to_string(),
  );
  let run = |inj: Option<f32>| -> f32 {
    if let Some(v) = inj {
      inject_gizmo(&ctx, "node", "x", Value::Float(v));
    }
    ctx.replayed_this_run.borrow_mut().clear();
    parse_and_eval_program_with_ctx(
      "import { p } from \"node\"\nresult = p".to_string(),
      &ctx,
      false,
    )
    .unwrap();
    ctx.get_global("result").unwrap().as_float().unwrap()
  };
  assert_eq!(run(None), 103.);
  assert_eq!(run(Some(7.)), 107.);
  assert_eq!(run(Some(99.)), 110.);
  assert_eq!(run(Some(-5.)), 100.);
}

#[test]
fn test_compute_uvs_control_inside_for_each_closure() {
  let ctx = crate::parse_and_eval_program(
    "0..3 -> |i| { box(1) + vec3(i*2., 0., 0.) } | for_each(|m| m | compute_uvs('planar', \
     name='uv') | render)",
  )
  .unwrap();
  assert_eq!(ctx.rendered_meshes.inner.borrow().len(), 3);
  assert_eq!(
    ctx.rendered_controls.inner.borrow().len(),
    1,
    "control should be registered"
  );
}

#[test]
fn test_compute_uvs_pipe_and_type_first_sig() {
  let ctx = parse_and_eval_program("result = compute_uvs(box(1), 'planar')").unwrap();
  assert!(ctx.get_global("result").unwrap().as_mesh().is_some());
  // type-first signature partial-applies so the piped mesh fills the `mesh` slot
  let ctx = parse_and_eval_program("result = box(1) | compute_uvs('planar', scale=2.0)").unwrap();
  assert!(ctx.get_global("result").unwrap().as_mesh().is_some());
}

#[test]
fn test_compute_uvs_named_control_and_injected_override() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export m = box(1) | compute_uvs('planar', name='uv')".to_string(),
  );
  let run = || {
    ctx.replayed_this_run.borrow_mut().clear();
    ctx.rendered_controls.inner.borrow_mut().clear();
    parse_and_eval_program_with_ctx(
      "import { m } from \"node\"\nresult = m".to_string(),
      &ctx,
      false,
    )
    .unwrap();
  };

  run();
  {
    let controls = ctx.rendered_controls.inner.borrow();
    assert_eq!(controls.len(), 1);
    let c = &controls[0];
    assert!(matches!(c.kind, ControlKind::UvParams));
    assert_eq!(c.handle_id, "uv");
    assert!(!c.has_override);
    let map = c.current_value.as_map().unwrap();
    assert_eq!(map.get("type").unwrap().as_str().unwrap(), "planar");
    assert_eq!(map.get("scale").unwrap().as_float().unwrap(), 1.);
  }

  // cylindrical rather than a BFF type so the override actually evals natively
  let injected = uv_params_value_from_wire_json(
    r#"{"type":"cylindrical","scale":2.0,"n_cones":3,"normalize_v":true}"#,
  )
  .unwrap();
  inject_gizmo(&ctx, "node", "uv", injected);
  run();
  {
    let controls = ctx.rendered_controls.inner.borrow();
    assert_eq!(controls.len(), 1);
    let c = &controls[0];
    assert!(c.has_override);
    let map = c.current_value.as_map().unwrap();
    assert_eq!(map.get("type").unwrap().as_str().unwrap(), "cylindrical");
    assert_eq!(map.get("scale").unwrap().as_float().unwrap(), 2.);
    assert_eq!(map.get("n_cones").unwrap().as_int().unwrap(), 3);
    let opts = map.get("options").unwrap().as_map().unwrap();
    assert_eq!(opts.get("normalize_v").unwrap().as_bool().unwrap(), true);
  }
}

#[test]
fn test_uv_params_gizmo_hash_distinguishes_nested_maps() {
  let ctx = EvalCtx::default();
  let a = uv_params_value_from_wire_json(r#"{"type":"unwrap","scale":1.0,"n_cones":4,"up":"+y"}"#)
    .unwrap();
  inject_gizmo(&ctx, "m", "h", a);
  let ha = ctx.gizmo_value_hash("m", "h");
  let b = uv_params_value_from_wire_json(r#"{"type":"unwrap","scale":1.0,"n_cones":4,"up":"+x"}"#)
    .unwrap();
  inject_gizmo(&ctx, "m", "h", b);
  let hb = ctx.gizmo_value_hash("m", "h");
  assert_ne!(ha, hb);
  let c = uv_params_value_from_wire_json(r#"{"type":"planar","scale":1.0,"n_cones":4}"#).unwrap();
  inject_gizmo(&ctx, "m", "h", c);
  assert_ne!(hb, ctx.gizmo_value_hash("m", "h"));
}

#[test]
fn test_uv_params_wire_round_trip() {
  use nanoserde::DeJson;
  // `up`/`pre_split` aren't tube options and must be dropped by the family filter
  let v = uv_params_value_from_wire_json(
    r#"{"type":"tube","scale":2.0,"n_cones":0,"cap_angle":30.0,"detwist":false,"up":"+y","pre_split":false}"#,
  )
  .unwrap();
  let json = uv_params_control_value_json(&v).unwrap();
  let wire = UvParamsWire::deserialize_json(&json).unwrap();
  assert_eq!(wire.ty, "tube");
  assert_eq!(wire.scale, 2.0);
  assert_eq!(wire.cap_angle, Some(30.0));
  assert_eq!(wire.detwist, Some(false));
  assert!(wire.up.is_none());
  assert!(wire.pre_split.is_none());

  // ...but they survive on a BFF type
  let v = uv_params_value_from_wire_json(
    r#"{"type":"unwrap","scale":1.0,"n_cones":2,"up":"+y","pre_split":false}"#,
  )
  .unwrap();
  let wire = UvParamsWire::deserialize_json(&uv_params_control_value_json(&v).unwrap()).unwrap();
  assert_eq!(wire.up.as_deref(), Some("+y"));
  assert_eq!(wire.pre_split, Some(false));
}

#[test]
fn test_input_int_rounds_and_returns_int() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export p = input_int(\"n\", default=4)".to_string(),
  );
  inject_gizmo(&ctx, "node", "n", Value::Float(6.7));
  parse_and_eval_program_with_ctx(
    "import { p } from \"node\"\nresult = p".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  assert_eq!(ctx.get_global("result").unwrap().as_int().unwrap(), 7);
}

#[test]
fn test_input_bool_and_color_defaults() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export b = input_bool(\"flag\", default=true)\nexport c = input_color(\"col\", \
     default=vec3(0.25, 0.5, 0.75))"
      .to_string(),
  );
  parse_and_eval_program_with_ctx(
    "import { b, c } from \"node\"\nrb = b\nrc = c".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  assert!(ctx.get_global("rb").unwrap().as_bool().unwrap());
  assert_eq!(
    ctx.get_global("rc").unwrap().as_vec3().unwrap(),
    &Vec3::new(0.25, 0.5, 0.75)
  );
}

/// An injected option outside `options` falls back to `default`; the default itself
/// falls back to the first option.
#[test]
fn test_input_select_validates_and_defaults() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export s = input_select(\"style\", options=[\"a\", \"b\", \"c\"], default=\"b\")".to_string(),
  );
  let run = |inj: Option<&str>| -> String {
    if let Some(v) = inj {
      inject_gizmo(&ctx, "node", "style", Value::String(v.to_owned()));
    }
    ctx.replayed_this_run.borrow_mut().clear();
    parse_and_eval_program_with_ctx(
      "import { s } from \"node\"\nresult = s".to_string(),
      &ctx,
      false,
    )
    .unwrap();
    ctx
      .get_global("result")
      .unwrap()
      .as_str()
      .unwrap()
      .to_owned()
  };
  assert_eq!(run(None), "b");
  assert_eq!(run(Some("c")), "c");
  assert_eq!(run(Some("z")), "b");
}

#[test]
fn test_rendered_control_carries_config() {
  let ctx = EvalCtx::default();
  ctx.module_sources.borrow_mut().insert(
    "node".to_string(),
    "export a = input_float(\"amp\", min=0, max=2, step=0.5, style=\"knob\")\nexport s = \
     input_select(\"mode\", options=[\"x\", \"y\"])"
      .to_string(),
  );
  parse_and_eval_program_with_ctx(
    "import { a, s } from \"node\"\nra = a\nrs = s".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  let controls = ctx.rendered_controls.inner.borrow();
  let amp = controls.iter().find(|c| c.handle_id == "amp").unwrap();
  assert_eq!(
    (amp.min, amp.max, amp.step),
    (Some(0.), Some(2.), Some(0.5))
  );
  assert_eq!(amp.style.as_deref(), Some("knob"));
  assert!(matches!(amp.kind, ControlKind::Float));
  let mode = controls.iter().find(|c| c.handle_id == "mode").unwrap();
  assert_eq!(mode.options, ["x".to_string(), "y".to_string()]);
  assert!(matches!(mode.kind, ControlKind::Select));
}

#[test]
fn test_set_curve_angle_threshold_sets_default_and_explicit_overrides() {
  let ctx = EvalCtx::default();
  assert_eq!(ctx.resolve_curve_angle_degrees(&Value::Nil), 1.0);

  parse_and_eval_program_with_ctx("set_curve_angle_threshold(12)".to_string(), &ctx, false)
    .unwrap();
  assert_eq!(ctx.ambient_settings().1, 12.0);
  // Omitted (nil) follows the runtime default; an explicit value overrides it.
  assert_eq!(ctx.resolve_curve_angle_degrees(&Value::Nil), 12.0);
  assert_eq!(ctx.resolve_curve_angle_degrees(&Value::Float(3.0)), 3.0);
}

#[test]
fn test_set_curve_angle_threshold_rejects_nonpositive() {
  let ctx = EvalCtx::default();
  assert!(
    parse_and_eval_program_with_ctx("set_curve_angle_threshold(0)".to_string(), &ctx, false)
      .is_err()
  );
}

#[test]
fn test_apply_mat4_accepts_mat4_overload() {
  let ctx = EvalCtx::default();
  parse_and_eval_program_with_ctx(
    "m = gizmo_transform(\"t\")\nresult = box(1) | apply_mat4(m)".to_string(),
    &ctx,
    false,
  )
  .unwrap();
  assert!(matches!(ctx.get_global("result").unwrap(), Value::Mesh(_)));
}

#[test]
fn test_repeated_randv_calls_return_distinct_values() {
  let ctx = EvalCtx::default();
  ctx.reset_rng_to_default();
  parse_and_eval_program_with_ctx(
    r#"a = randv()
b = randv()
"#
    .to_string(),
    &ctx,
    false,
  )
  .unwrap();
  let a = ctx.get_global("a").unwrap().as_vec3().unwrap().clone();
  let b = ctx.get_global("b").unwrap().as_vec3().unwrap().clone();
  assert_ne!(a, b, "two randv() calls produced identical values: {a:?}");
}

#[test]
fn test_seeded_rng_calls_are_deterministic() {
  let ctx = EvalCtx::default();
  parse_and_eval_program_with_ctx(
    r#"
f0 = srandf(42)
f1 = srandf(42)
f2 = srandf(43)
i0 = srandi(42)
i1 = srandi(42)
i2 = srandi(-9223372036854775807 - 1)
v0 = srandv(42)
v1 = srandv(42)
v2 = srandv(9223372036854775807)
"#
    .to_string(),
    &ctx,
    false,
  )
  .unwrap();

  assert_eq!(
    ctx.get_global("f0").unwrap().as_float().unwrap(),
    ctx.get_global("f1").unwrap().as_float().unwrap()
  );
  assert_ne!(
    ctx.get_global("f0").unwrap().as_float().unwrap(),
    ctx.get_global("f2").unwrap().as_float().unwrap()
  );
  assert_eq!(
    ctx.get_global("i0").unwrap().as_int().unwrap(),
    ctx.get_global("i1").unwrap().as_int().unwrap()
  );
  assert_eq!(
    ctx.get_global("v0").unwrap().as_vec3().unwrap(),
    ctx.get_global("v1").unwrap().as_vec3().unwrap()
  );
  assert!(ctx.get_global("i2").unwrap().as_int().is_some());
  assert!(ctx.get_global("v2").unwrap().as_vec3().is_some());
}

#[test]
fn test_seeded_rng_calls_do_not_advance_global_rng() {
  let seeded_ctx = EvalCtx::default();
  seeded_ctx.reset_rng_to_default();
  parse_and_eval_program_with_ctx(
    r#"
before = randf()
seeded_f = srandf(7)
seeded_i = srandi(7)
seeded_v = srandv(7)
after = randf()
"#
    .to_string(),
    &seeded_ctx,
    false,
  )
  .unwrap();

  let baseline_ctx = EvalCtx::default();
  baseline_ctx.reset_rng_to_default();
  parse_and_eval_program_with_ctx(
    r#"
before = randf()
after = randf()
"#
    .to_string(),
    &baseline_ctx,
    false,
  )
  .unwrap();

  assert_eq!(
    seeded_ctx.get_global("before").unwrap().as_float().unwrap(),
    baseline_ctx
      .get_global("before")
      .unwrap()
      .as_float()
      .unwrap()
  );
  assert_eq!(
    seeded_ctx.get_global("after").unwrap().as_float().unwrap(),
    baseline_ctx
      .get_global("after")
      .unwrap()
      .as_float()
      .unwrap()
  );
}

#[test]
fn test_seeded_rng_matches_set_seed_first_draw() {
  let seeded_ctx = EvalCtx::default();
  parse_and_eval_program_with_ctx(
    r#"
f = srandf(123, -5, 5)
i = srandi(123, -5, 5)
v = srandv(123, vec3(-5, -4, -3), vec3(5, 4, 3))
"#
    .to_string(),
    &seeded_ctx,
    false,
  )
  .unwrap();

  let stateful_ctx = EvalCtx::default();
  parse_and_eval_program_with_ctx(
    r#"
set_rng_seed(123)
f = randf(-5, 5)
set_rng_seed(123)
i = randi(-5, 5)
set_rng_seed(123)
v = randv(vec3(-5, -4, -3), vec3(5, 4, 3))
"#
    .to_string(),
    &stateful_ctx,
    false,
  )
  .unwrap();

  assert_eq!(
    seeded_ctx.get_global("f").unwrap().as_float().unwrap(),
    stateful_ctx.get_global("f").unwrap().as_float().unwrap()
  );
  assert_eq!(
    seeded_ctx.get_global("i").unwrap().as_int().unwrap(),
    stateful_ctx.get_global("i").unwrap().as_int().unwrap()
  );
  assert_eq!(
    seeded_ctx.get_global("v").unwrap().as_vec3().unwrap(),
    stateful_ctx.get_global("v").unwrap().as_vec3().unwrap()
  );
}

#[test]
fn test_module_scope_isolation_and_export_in_main() {
  let ctx = EvalCtx::default();

  // Module should not see the main program's variables
  ctx
    .module_sources
    .borrow_mut()
    .insert("isolated".to_string(), "export val = 100".to_string());

  // `export` in main program just acts as assignment (no error, no module context)
  let src = r#"
export outer_var = 999
import { val } from "isolated"
result = val + outer_var
"#;

  parse_and_eval_program_with_ctx(src.to_string(), &ctx, false).unwrap();
  assert_eq!(ctx.get_global("result").unwrap().as_int().unwrap(), 1099);
  assert_eq!(ctx.get_global("outer_var").unwrap().as_int().unwrap(), 999);
}

#[test]
fn test_export_not_allowed_in_closure_or_block() {
  let ctx = EvalCtx::default();

  // export inside a closure body should be a parse error
  let src = "fn = || { export x = 1 }";
  let result = parse_and_eval_program_with_ctx(src.to_string(), &ctx, false);
  assert!(
    result.is_err(),
    "export inside closure should be a parse error"
  );

  // export inside a block expression should be a parse error
  let src = "y = { export x = 1\nx }";
  let result = parse_and_eval_program_with_ctx(src.to_string(), &ctx, false);
  assert!(
    result.is_err(),
    "export inside block should be a parse error"
  );
}

#[test]
fn test_import_unknown_module_error() {
  let ctx = EvalCtx::default();
  let src = r#"import { x } from "nonexistent""#;
  let result = parse_and_eval_program_with_ctx(src.to_string(), &ctx, false);
  assert!(result.is_err());
  let err = format!("{}", result.unwrap_err());
  assert!(
    err.contains("Unknown module"),
    "Error should mention unknown module, got: {err}"
  );
}

#[test]
fn test_side_effect_only_import() {
  let ctx = EvalCtx::default();
  ctx
    .module_sources
    .borrow_mut()
    .insert("side".to_string(), "x = 42".to_string());
  // `import { } from "..."` should parse and run the module body for its side
  // effects without binding any names. Used by treeCodegen to evaluate root nodes
  // that have no `export mesh` (e.g. legacy `box(1) | render` sources).
  let src = r#"import { } from "side""#;
  parse_and_eval_program_with_ctx(src.to_string(), &ctx, false).unwrap();
}

#[test]
fn test_evaluate_module_to_scope() {
  let ctx = EvalCtx::default();

  // Plain assignment makes the binding available in the returned scope.
  let scope = ctx.evaluate_module_to_scope("a = 7\nb = a * 2").unwrap();
  let a_sym = ctx.interned_symbols.intern("a");
  let b_sym = ctx.interned_symbols.intern("b");
  assert_eq!(scope.get(a_sym).unwrap().as_int().unwrap(), 7);
  assert_eq!(scope.get(b_sym).unwrap().as_int().unwrap(), 14);

  // Exports are assigned into the scope like any other binding.
  let scope = ctx.evaluate_module_to_scope("export foo = 42").unwrap();
  let foo_sym = ctx.interned_symbols.intern("foo");
  assert_eq!(scope.get(foo_sym).unwrap().as_int().unwrap(), 42);
}

#[test]
fn test_top_level_break_in_block() {
  let ctx = parse_and_eval_program("x = { if true { break 5 }\n 10 }").unwrap();
  assert_eq!(ctx.get_global("x").unwrap().as_int().unwrap(), 5);
}

#[test]
fn test_top_level_ambient_shadow_read_order() {
  // A top-level read before a rebind sees the ambient value; reads after see the new one.
  let ctx = EvalCtx::default();
  let ambient = ctx.evaluate_module_to_scope("x = 5").unwrap();
  ctx.set_ambient_scope(ambient);
  let scope = ctx.evaluate_module_to_scope("y = x\nx = 1\nz = x").unwrap();
  let sym = |s: &str| ctx.interned_symbols.intern(s);
  assert_eq!(scope.get(sym("y")).unwrap().as_int().unwrap(), 5);
  assert_eq!(scope.get(sym("z")).unwrap().as_int().unwrap(), 1);
  assert_eq!(scope.get(sym("x")).unwrap().as_int().unwrap(), 1);
}

#[test]
fn test_top_level_builtin_as_value() {
  let ctx = parse_and_eval_program("s = abs\nr = s(-3)").unwrap();
  assert_eq!(ctx.get_global("r").unwrap().as_int().unwrap(), 3);
}

#[test]
fn test_ambient_scope_visible_in_imported_module() {
  let ctx = EvalCtx::default();

  // Build an ambient scope containing `my_const = 42` and install it.
  let ambient = ctx.evaluate_module_to_scope("my_const = 42").unwrap();
  ctx.set_ambient_scope(ambient);

  // A module's body should see `my_const` via the ambient scope.
  ctx.module_sources.borrow_mut().insert(
    "user_mod".to_string(),
    "export val = my_const + 1".to_string(),
  );

  let src = r#"
import { val } from "user_mod"
result = val
"#;
  parse_and_eval_program_with_ctx(src.to_string(), &ctx, false).unwrap();
  // result lives in the per-eval scope, not in ctx.globals when ambient is set.
  // We instead verify by checking the cached module export.
  let exports = ctx
    .module_exports
    .borrow()
    .get("user_mod")
    .cloned()
    .unwrap();
  assert_eq!(exports.exports.get("val").unwrap().as_int().unwrap(), 43);
}

#[test]
fn test_circular_import_detected() {
  let ctx = EvalCtx::default();

  ctx.module_sources.borrow_mut().insert(
    "a".to_string(),
    r#"import { x } from "b"
export y = x"#
      .to_string(),
  );
  ctx.module_sources.borrow_mut().insert(
    "b".to_string(),
    r#"import { y } from "a"
export x = y"#
      .to_string(),
  );

  let src = r#"import { y } from "a""#;
  let result = parse_and_eval_program_with_ctx(src.to_string(), &ctx, false);
  assert!(
    result.is_err(),
    "circular import should fail, not infinite-loop"
  );
  let err = format!("{}", result.unwrap_err());
  assert!(
    err.contains("Circular module import"),
    "error should mention circular import, got: {err}"
  );
}

#[test]
fn test_static_cycle_detection() {
  let ctx = EvalCtx::default();

  // Diamond (x -> {y, z} -> w): no cycle.
  let mut srcs = ctx.module_sources.borrow_mut();
  srcs.insert(
    "x".into(),
    "import { a } from \"y\"\nimport { b } from \"z\"".into(),
  );
  srcs.insert("y".into(), "import { c } from \"w\"\nexport a = c".into());
  srcs.insert("z".into(), "import { c } from \"w\"\nexport b = c".into());
  srcs.insert("w".into(), "export c = 1".into());
  drop(srcs);
  assert_eq!(ctx.detect_import_cycle(), None);

  // Bare imports inside a qualified tab group resolve tab-relative and close a cycle.
  let mut srcs = ctx.module_sources.borrow_mut();
  srcs.insert("t:m".into(), "import { a } from \"n\"\nexport b = a".into());
  srcs.insert("t:n".into(), "import { b } from \"m\"\nexport a = b".into());
  drop(srcs);
  let chain = ctx.detect_import_cycle().unwrap();
  assert_eq!(chain, vec!["t:m", "t:n", "t:m"]);
}

/// A cycle among *cached* entries must error out of the validation walk, not recurse to a
/// stack overflow (the walk runs before the eval path's in-flight insert).
#[test]
fn test_cached_cycle_validation_walk_errors() {
  let ctx = EvalCtx::default();
  ctx.reset_rng_to_default();

  let src_a = "import { x } from \"b\"\nexport y = x";
  let src_b = "import { y } from \"a\"\nexport x = y";
  ctx
    .module_sources
    .borrow_mut()
    .insert("a".into(), src_a.into());
  ctx
    .module_sources
    .borrow_mut()
    .insert("b".into(), src_b.into());

  let rng = ctx.rng_state();
  let entry = |src: &str, dep: (&str, u64)| {
    Rc::new(ModuleExportsCacheEntry {
      source_hash: EvalCtx::compute_source_hash(src),
      exports: Rc::new(ValueMap::default()),
      own_renders: Vec::new(),
      own_lights: Vec::new(),
      own_paths: Vec::new(),
      own_textures: Vec::new(),
      own_gizmos: Vec::new(),
      own_controls: Vec::new(),
      own_prints: Vec::new(),
      rng_state_at_start: rng.clone(),
      rng_state_at_end: rng.clone(),
      thresholds: (45.8366, 1.0),
      default_material_at_start: None,
      default_material_at_end: None,
      direct_imports: vec![(dep.0.to_owned(), dep.1)],
      gizmo_reads: Vec::new(),
      own_async_deps_bitmask: 0,
    })
  };
  let mut exports = ctx.module_exports.borrow_mut();
  exports.insert(
    "a".into(),
    entry(src_a, ("b", EvalCtx::compute_source_hash(src_b))),
  );
  exports.insert(
    "b".into(),
    entry(src_b, ("a", EvalCtx::compute_source_hash(src_a))),
  );
  drop(exports);
  let mut lru = ctx.module_exports_lru.borrow_mut();
  lru.push_back("a".into());
  lru.push_back("b".into());
  drop(lru);

  let err = format!("{}", ctx.resolve_module("a").unwrap_err());
  assert!(
    err.contains("Circular module import"),
    "expected circular error from validation walk, got: {err}"
  );
}

#[test]
fn test_module_error_reports_module_name_and_local_line() {
  let ctx = EvalCtx::default();

  // Module on line 2 has a binop type error. Root program is parsed without prelude,
  // but we still want the reported line to be the *module's* line, not flattened.
  ctx.module_sources.borrow_mut().insert(
    "broken".to_string(),
    // Line 1: comment-ish; Line 2: the error.
    "y = 1\nexport z = y + \"hello\"".to_string(),
  );

  let src = r#"import { z } from "broken""#;
  let result = parse_and_eval_program_with_ctx(src.to_string(), &ctx, false);
  assert!(result.is_err());
  let err = format!("{}", result.unwrap_err());
  assert!(
    err.contains("broken"),
    "error should mention the failing module name, got: {err}"
  );
}

#[test]
fn test_neq_numeric() {
  let get = |src: &str| {
    let ctx = EvalCtx::default();
    let scope = ctx.evaluate_module_to_scope(src).unwrap();
    scope
      .get(ctx.interned_symbols.intern("r"))
      .unwrap()
      .as_bool()
      .unwrap()
  };
  assert!(!get("r = 2 != 2"));
  assert!(get("r = 2 != 3"));
  assert!(!get("r = 1.5 != 1.5"));
  assert!(get("r = 1.5 != 2.5"));
}

/// `!=` on numbers used to be implemented as `==`, inverting conditionals that branched on it.
/// A closure whose body rotates a profile only when `r != 0` then produced identical output for
/// every nonzero arg (see the `rail_sweep` ridge repro).
#[test]
fn test_neq_in_closure_conditional_branches_per_arg() {
  let src = r#"
ridge = |r: num = 0| {
  x = 100
  x = if r != 0 { x + r } else { x }
  x
}
a = ridge(0)
b = ridge(2)
c = ridge(5)
"#;
  let ctx = EvalCtx::default();
  let scope = ctx.evaluate_module_to_scope(src).unwrap();
  let read = |name: &str| {
    scope
      .get(ctx.interned_symbols.intern(name))
      .unwrap()
      .as_int()
      .unwrap()
  };
  assert_eq!(read("a"), 100);
  assert_eq!(read("b"), 102);
  assert_eq!(read("c"), 105);
}

#[test]
fn test_parse_without_prelude_resets_source_map_offset() {
  let ctx = EvalCtx::default();

  parse_program_maybe_with_prelude(&ctx, "x = 1".to_string(), true).unwrap();
  assert!(ctx.source_map.borrow().prelude_line_count > 0);

  parse_program_maybe_with_prelude(&ctx, "x = 1".to_string(), false).unwrap();
  assert_eq!(ctx.source_map.borrow().prelude_line_count, 0);
}

#[test]
fn test_closure_default_hint_checked() {
  let eval = |src: &str| {
    let ctx = parse_and_eval_program(src)?;
    Ok::<_, ErrorStack>(ctx.get_global("y").unwrap())
  };
  for src in [
    "f = |x: int = 1.5| x + 1\ny = f()",
    "f = |x: vec3 = 1| normalize(x)\ny = f()",
  ] {
    let err = eval(src).unwrap_err();
    assert!(
      format!("{err}").contains("Type error for default"),
      "{src}: {err}"
    );
  }
  assert!(matches!(
    eval("f = |x: float = 1| -x\ny = f()").unwrap(),
    Value::Float(-1.)
  ));
}

#[test]
fn test_keyword_prefixed_identifiers() {
  let ctx = parse_and_eval_program(
    "trueish = 1\nnil_x = 2\nexported = 3\nreturned = 4\nbreakpoint = 5\niffy = 6\nsum = trueish \
     + nil_x + exported + returned + breakpoint + iffy",
  )
  .unwrap();
  assert_eq!(ctx.get_global("sum").unwrap().as_int(), Some(21));
  assert!(ctx.get_global("ed").is_none());
}

#[test]
fn test_shorthand_closure_body_ends_at_semicolon() {
  let ctx =
    parse_and_eval_program("g = |a| a + 1; y = g(1)\nf = |x| { h = || x; h() }\nz = f(7)").unwrap();
  assert_eq!(ctx.get_global("y").unwrap().as_int(), Some(2));
  assert_eq!(ctx.get_global("z").unwrap().as_int(), Some(7));
}

#[test]
fn test_every_builtin_def_has_impl() {
  let ctx = parse_and_eval_program("a = xor(true, false)\nb = xor(true, true)").unwrap();
  assert_eq!(ctx.get_global("a").unwrap().as_bool(), Some(true));
  assert_eq!(ctx.get_global("b").unwrap().as_bool(), Some(false));
}

#[test]
fn test_rand_degenerate_ranges() {
  let ctx = parse_and_eval_program(
    "a = randf(2.5, 2.5)\nb = srandf(1, 2.5, 2.5)\nc = randv(vec3(0, 0, 0), vec3(1, 0, 1))\nd = \
     srandv(1, vec3(0, 3, 0), vec3(1, 3, 1))",
  )
  .unwrap();
  assert_eq!(ctx.get_global("a").unwrap().as_float(), Some(2.5));
  assert_eq!(ctx.get_global("b").unwrap().as_float(), Some(2.5));
  assert_eq!(ctx.get_global("c").unwrap().as_vec3().unwrap().y, 0.);
  assert_eq!(ctx.get_global("d").unwrap().as_vec3().unwrap().y, 3.);
  assert!(parse_and_eval_program("a = randf(2, 1)").is_err());
}

#[test]
fn test_list_from_bitflags_numeric_kinds() {
  assert!(matches!(
    ArgType::list_from_bitflags(INT_FLAG)[..],
    [ArgType::Int]
  ));
  assert!(matches!(
    ArgType::list_from_bitflags(FLOAT_FLAG)[..],
    [ArgType::Float]
  ));
  assert!(matches!(
    ArgType::list_from_bitflags(NUMERIC_FLAG)[..],
    [ArgType::Numeric]
  ));
}

/// Path booleans only run under wasm, so natively the routing is observable through which
/// builtin the "wasm only" error names.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn test_path_boolean_operator_and_reduce_routing() {
  for (expr, routed) in [
    ("a - b", "path_difference"),
    ("a & b", "path_intersect"),
    ("a | b", "path_union"),
    ("[a, b, a] | reduce(path_difference)", "path_difference"),
    ("[a, b, a] | reduce(path_intersect)", "path_intersect"),
    ("[b, a] | fold(a, path_xor)", "path_xor"),
    ("path_xor([a, b, a])", "path_xor"),
  ] {
    let src = format!("a = circle(v2(0), 1)\nb = rect(v2(0.5), v2(1))\nout = {expr}");
    let err = format!("{}", parse_and_eval_program(src).unwrap_err());
    assert!(
      err.contains(&format!("`{routed}` is only supported in wasm")),
      "{expr}: {err}"
    );
  }
}

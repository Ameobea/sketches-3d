//! Abstract callable application. Result types describe successful evaluation; only
//! `matched_signature` proves which builtin overload and binding the runtime will select.

use std::{
  cell::{Cell, RefCell},
  rc::Rc,
};

use crate::{
  ast::{ClosureArg, ClosureBody, DestructurePattern, SourceLoc},
  builtins::{
    fn_defs::{fn_sigs, get_builtin_fn_sig_entry_ix, ArgDef},
    sig_types::{sig_types, SigTypes},
    FUNCTION_ALIASES,
  },
  call_binding::{bind_signature, max_positional_capacity, ArgumentBinder, ArgumentSource},
  ty::{
    merge_types, AbstractType, CallableParam, CallableType, ClosureScheme, PartialApplication,
    TypeHint, LOOSE,
  },
  ArgType, Callable, EvalCtx, Sym, Value,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgKey {
  Positional(usize),
  Keyword(Sym),
}

#[derive(Debug)]
pub struct CallResolution {
  pub return_ty: AbstractType,
  pub matched_signature: Option<usize>,
  pub error: Option<String>,
  /// For each callable argument of a builtin call, the parameter types it will be called with.
  pub callbacks: Vec<(ArgKey, Vec<AbstractType>)>,
  /// The builtin and argument definition behind each entry of `callbacks`.
  pub callback_defs: Vec<(ArgKey, &'static str, &'static ArgDef)>,
}

impl CallResolution {
  pub fn inferred(return_ty: AbstractType) -> Self {
    Self {
      return_ty,
      matched_signature: None,
      error: None,
      callbacks: Vec::new(),
      callback_defs: Vec::new(),
    }
  }
  fn invalid(message: String) -> Self {
    Self {
      error: Some(message),
      ..Self::inferred(AbstractType::Unknown)
    }
  }
  pub fn into_abstract_type(self) -> AbstractType {
    self.return_ty
  }
}

pub fn builtin_type(ctx: &EvalCtx, name: Sym) -> Option<AbstractType> {
  let name = ctx
    .interned_symbols
    .with_resolved(name, |s| s.strip_prefix('@').unwrap_or(s).to_owned())?;
  let name = FUNCTION_ALIASES
    .get(name.as_str())
    .copied()
    .unwrap_or(&name);
  let ix = get_builtin_fn_sig_entry_ix(name)?;
  Some(AbstractType::Builtin(fn_sigs().entries[ix].0.to_owned()))
}

pub fn callable_param(ctx: &EvalCtx, param: &ClosureArg) -> CallableParam {
  let symbol = match param.ident {
    DestructurePattern::Ident(name, _) => Some(name),
    _ => None,
  };
  CallableParam {
    name: symbol.and_then(|name| ctx.interned_symbols.with_resolved(name, str::to_owned)),
    symbol,
    has_default: param.default_val.is_some(),
    ty: param
      .type_hint
      .as_ref()
      .map(TypeHint::trusted)
      .unwrap_or(AbstractType::Unknown),
  }
}

/// Retain callable identity when optimization turns a reference or closure into a value.
/// Opaque runtime closures expose annotations and parameter shape, without reanalyzing captures.
pub fn value_type(ctx: &EvalCtx, value: &Value) -> AbstractType {
  match value {
    Value::Callable(callable) => literal_callable_type(ctx, callable),
    _ => AbstractType::of(value.get_type()),
  }
}

pub fn literal_callable_type(ctx: &EvalCtx, callable: &Callable) -> AbstractType {
  match callable {
    Callable::Builtin { fn_entry_ix, .. } => {
      AbstractType::Builtin(fn_sigs().entries[*fn_entry_ix].0.to_owned())
    }
    Callable::Closure(closure) if is_deferred(&closure.params) => {
      let captured = closure
        .resolved
        .captures
        .iter()
        .zip(closure.captures.iter())
        .map(|((name, _), value)| (*name, value_type(ctx, value)))
        .collect();
      closure_scheme(
        ctx,
        &closure.params,
        &closure.body,
        closure.return_type_hint.clone(),
        captured,
        Vec::new(),
        SourceLoc::default(),
      )
    }
    Callable::Closure(closure) => AbstractType::Callable(CallableType {
      params: closure
        .params
        .iter()
        .map(|param| callable_param(ctx, param))
        .collect(),
      return_type: Box::new(
        closure
          .return_type_hint
          .as_ref()
          .map(TypeHint::trusted)
          .unwrap_or(AbstractType::Unknown),
      ),
    }),
    Callable::PartiallyAppliedFn(paf) => AbstractType::PartiallyApplied(PartialApplication {
      target: Box::new(literal_callable_type(ctx, &paf.inner)),
      bound_args: paf
        .args
        .iter()
        .map(|value| value_type(ctx, value))
        .collect(),
      bound_kwargs: paf
        .kwargs
        .iter()
        .map(|(name, value)| (*name, value_type(ctx, value)))
        .collect(),
    }),
    Callable::Dynamic { .. } => AbstractType::OpaqueCallable(Box::new(
      callable
        .get_return_type_hint()
        .map(AbstractType::of)
        .unwrap_or(AbstractType::Unknown),
    )),
    _ => AbstractType::of(ArgType::Callable),
  }
}

pub fn resolve_literal_call(
  ctx: &EvalCtx,
  callable: &Callable,
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
) -> CallResolution {
  resolve_call(ctx, &literal_callable_type(ctx, callable), args, kwargs)
}

fn partial(
  target: &AbstractType,
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
) -> AbstractType {
  AbstractType::PartiallyApplied(PartialApplication {
    target: Box::new(target.clone()),
    bound_args: args.to_vec(),
    bound_kwargs: kwargs.to_vec(),
  })
}

pub fn resolve_paf_call(
  ctx: &EvalCtx,
  paf: &PartialApplication,
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
) -> CallResolution {
  let mut combined_args = paf.bound_args.clone();
  combined_args.extend_from_slice(args);
  let mut combined_kwargs = paf.bound_kwargs.clone();
  for (name, ty) in kwargs {
    if let Some((_, old)) = combined_kwargs.iter_mut().find(|(key, _)| key == name) {
      *old = ty.clone();
    } else {
      combined_kwargs.push((*name, ty.clone()));
    }
  }
  resolve_call(ctx, &paf.target, &combined_args, &combined_kwargs)
}

/// The unbound closure parameters for editor presentation. Captured keywords remain overridable
/// at application time; this view describes the arguments still needed for an ordinary call.
pub fn remaining_closure(paf: &PartialApplication) -> Option<CallableType> {
  let callable = match &*paf.target {
    AbstractType::Callable(callable) => callable,
    AbstractType::Closure(scheme) => &scheme.shape,
    _ => return None,
  };
  let mut binder = ArgumentBinder::new(paf.bound_args.len(), |name| {
    paf.bound_kwargs.iter().find(|(key, _)| *key == name)
  });
  let params = callable
    .params
    .iter()
    .filter(|param| {
      matches!(
        binder.next(param.symbol, param.has_default),
        ArgumentSource::Default | ArgumentSource::Missing
      )
    })
    .cloned()
    .collect();
  Some(CallableType {
    params,
    return_type: callable.return_type.clone(),
  })
}

pub fn resolve_builtin_call(
  ctx: &EvalCtx,
  name: Sym,
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
) -> CallResolution {
  match builtin_type(ctx, name) {
    Some(target) => resolve_call(ctx, &target, args, kwargs),
    None => CallResolution::inferred(AbstractType::Unknown),
  }
}

/// A closure is typed per call when a parameter's hint, if any, leaves its type open.
pub fn is_deferred(params: &[ClosureArg]) -> bool {
  params.iter().any(|param| match &param.type_hint {
    Some(hint) => matches!(hint.ty, AbstractType::Unknown) || hint.ty.has_vars(),
    None => true,
  })
}

pub fn closure_scheme(
  ctx: &EvalCtx,
  params: &Rc<Vec<ClosureArg>>,
  body: &Rc<ClosureBody>,
  return_type_hint: Option<TypeHint>,
  captured: Vec<(Sym, AbstractType)>,
  type_vars: Vec<Option<AbstractType>>,
  loc: SourceLoc,
) -> AbstractType {
  AbstractType::Closure(Rc::new(ClosureScheme {
    loc,
    params: Rc::clone(params),
    body: Rc::clone(body),
    captured,
    type_vars,
    shape: CallableType {
      params: params
        .iter()
        .map(|param| callable_param(ctx, param))
        .collect(),
      return_type: Box::new(
        return_type_hint
          .as_ref()
          .map(TypeHint::trusted)
          .unwrap_or(AbstractType::Unknown),
      ),
    },
    return_type_hint,
    memo: RefCell::default(),
    active: Cell::new(false),
  }))
}

/// Binds `arg` into the variables of `param`.  Fails when a variable-free part of `param`
/// cannot hold the matching part of `arg`.
fn unify(
  param: &AbstractType,
  arg: &AbstractType,
  vars: &mut [Option<AbstractType>],
) -> Result<(), ()> {
  match (param, arg) {
    (AbstractType::Var(_), _) => {
      widen(param, arg, vars);
      Ok(())
    }
    (AbstractType::Seq(elem), AbstractType::Seq(arg_elem)) => unify(elem, arg_elem, vars),
    (AbstractType::Seq(elem), AbstractType::Unknown) => unify(elem, arg, vars),
    (AbstractType::Seq(_), AbstractType::Union(members)) => members
      .iter()
      .filter(|member| matches!(member, AbstractType::Seq(_)))
      .try_for_each(|member| unify(param, member, vars)),
    (AbstractType::Union(members), _) => {
      let fixed = members
        .iter()
        .filter(|member| !member.has_vars())
        .fold(0, |flags, member| flags | member.possible_type_flags());
      let arg_members = match arg {
        AbstractType::Union(arg_members) => arg_members.as_slice(),
        single => std::slice::from_ref(single),
      };
      for arg_member in arg_members {
        let same_kind = members.iter().find(|member| {
          matches!(
            (member, arg_member),
            (AbstractType::Seq(_), AbstractType::Seq(_))
          )
        });
        let var = members
          .iter()
          .find(|member| matches!(member, AbstractType::Var(_)));
        match (same_kind, var, arg_member) {
          (Some(member), ..) => unify(member, arg_member, vars)?,
          (None, Some(var), AbstractType::Prim(flags)) if flags & !fixed & !LOOSE != 0 => {
            unify(var, &arg_member.without_prims(fixed), vars)?
          }
          (None, Some(_), AbstractType::Prim(_)) => {}
          (None, Some(var), _) => unify(var, arg_member, vars)?,
          _ => {}
        }
      }
      Ok(())
    }
    (AbstractType::Prim(flags), AbstractType::Prim(arg_flags))
      if *arg_flags != 0 && flags & arg_flags & !LOOSE == 0 =>
    {
      Err(())
    }
    (AbstractType::Prim(_), AbstractType::Seq(_)) => Err(()),
    _ => Ok(()),
  }
}

/// Grows the variables of `param` to hold `actual`, reporting whether any changed.
fn widen(param: &AbstractType, actual: &AbstractType, vars: &mut [Option<AbstractType>]) -> bool {
  match (param, actual) {
    (AbstractType::Var(var), _) => {
      let slot = &mut vars[*var as usize];
      let widened = match &*slot {
        Some(prev) => merge_types(prev, actual),
        None => actual.clone(),
      };
      let changed = slot.as_ref() != Some(&widened);
      *slot = Some(widened);
      changed
    }
    (AbstractType::Seq(elem), AbstractType::Seq(actual_elem)) => widen(elem, actual_elem, vars),
    // the fixed members absorb their share of `actual` (`R | nil` binds R to the non-nil part)
    (AbstractType::Union(members), _) => {
      let fixed = members
        .iter()
        .filter(|member| !member.has_vars())
        .fold(0, |flags, member| flags | member.possible_type_flags());
      let rest = actual.without_prims(fixed);
      members
        .iter()
        .filter(|member| matches!(member, AbstractType::Var(_)))
        .fold(false, |changed, var| widen(var, &rest, vars) | changed)
    }
    _ => false,
  }
}

/// The callback shape of a parameter typed as one, alone or next to alternatives (`fn | nil`).
fn callback_of(param: &AbstractType) -> Option<&CallableType> {
  match param {
    AbstractType::Callable(callback) => Some(callback),
    AbstractType::Union(members) => members.iter().find_map(callback_of),
    _ => None,
  }
}

fn mark_vars(ty: &AbstractType, marks: &mut [bool]) {
  match ty {
    AbstractType::Var(var) => marks[*var as usize] = true,
    AbstractType::Seq(elem) => mark_vars(elem, marks),
    AbstractType::Union(members) => members.iter().for_each(|member| mark_vars(member, marks)),
    _ => {}
  }
}

/// Passes of the widening loop before a still-growing variable is given up as unknown.
const MAX_WIDENING_PASSES: usize = 3;

/// Types a complete call against one signature: binds its type variables from the plain
/// arguments, then calls each callable argument with the parameter types the builtin will
/// pass it, so a closure's body is inferred with them and its return binds what is left.  A
/// variable that both feeds a callback and comes from its return (`fold`'s accumulator) is
/// widened until it stops growing.
fn solve(
  ctx: &EvalCtx,
  sig: &SigTypes,
  bound: &[(usize, ArgKey, &AbstractType)],
  callbacks: &mut Vec<(ArgKey, Vec<AbstractType>)>,
) -> Result<AbstractType, ()> {
  let vars = solve_vars(
    ctx,
    &sig.params,
    vec![None; sig.vars.len()],
    bound,
    callbacks,
  )?;
  let mut vars = vars;
  for (slot, var) in vars.iter_mut().zip(&sig.vars) {
    if let (Some(solved), Some(bound)) = (&slot, &var.bound) {
      let outside = solved.possible_type_flags() & !bound.possible_type_flags();
      if matches!(solved, AbstractType::Unknown) || outside == 0 {
        continue;
      }
      if solved.possible_type_flags() & bound.possible_type_flags() == 0 {
        return Err(());
      }
      // the builtin fails on anything outside the bound, so what it returns is within it
      if let AbstractType::Prim(_) = solved {
        *slot = Some(solved.without_prims(outside));
      }
    }
  }
  Ok(sig.ret.subst(&vars, &|var| sig.unsolved(var)))
}

/// The variables of `params` as one call binds them, starting from `vars`.  `bound` pairs
/// parameter indices with the arguments given for them.
pub(crate) fn solve_vars(
  ctx: &EvalCtx,
  params: &[AbstractType],
  mut vars: Vec<Option<AbstractType>>,
  bound: &[(usize, ArgKey, &AbstractType)],
  callbacks: &mut Vec<(ArgKey, Vec<AbstractType>)>,
) -> Result<Vec<Option<AbstractType>>, ()> {
  for (param_ix, _, arg) in bound {
    unify(&params[*param_ix], arg, &mut vars)?;
  }
  let mut from_callback = vec![false; vars.len()];
  for callback in params.iter().filter_map(callback_of) {
    mark_vars(&callback.return_type, &mut from_callback);
  }
  for (slot, from_callback) in vars.iter_mut().zip(&from_callback) {
    if slot.is_none() && !from_callback {
      *slot = Some(AbstractType::Unknown);
    }
  }

  let mut passes = 0;
  loop {
    let mut changed = false;
    for (param_ix, key, arg) in bound {
      let Some(callback) = callback_of(&params[*param_ix]) else {
        continue;
      };
      if !arg.is_callable() {
        continue;
      }
      let mut passed: Vec<_> = callback
        .params
        .iter()
        .map(
          |param| match param.ty.subst(&vars, &|_| AbstractType::NEVER) {
            AbstractType::Prim(0) => AbstractType::Unknown,
            ty => ty,
          },
        )
        .collect();
      // a closure may take more than the signature lists (a trailing attribute bag)
      let takes = match arg {
        AbstractType::Closure(scheme) => &scheme.shape.params[..],
        AbstractType::Callable(callable) => &callable.params[..],
        _ => &[],
      };
      let required = takes.iter().filter(|param| !param.has_default).count();
      let padded = required > passed.len();
      passed.resize(passed.len().max(required), AbstractType::Unknown);
      let call = resolve_call(ctx, arg, &passed, &[]);
      if call.error.is_some() {
        return Err(());
      }
      // A callable still waiting for arguments is not what the builtin gets back, and only
      // some builtins pass the extra arguments a padded closure completes with.
      let returned = match call.return_ty {
        _ if padded => AbstractType::Unknown,
        AbstractType::PartiallyApplied(_) => AbstractType::Unknown,
        ty => ty,
      };
      changed |= widen(&callback.return_type, &returned, &mut vars);
      match callbacks.iter_mut().find(|(prev, _)| prev == key) {
        Some((_, prev)) => *prev = passed,
        None => callbacks.push((*key, passed)),
      }
    }
    passes += 1;
    if !changed || passes > MAX_WIDENING_PASSES {
      break;
    }
    // still growing: give up on these, then run the callbacks once more so they are typed
    // with what the call settles on
    if passes == MAX_WIDENING_PASSES {
      for (slot, from_callback) in vars.iter_mut().zip(&from_callback) {
        if *from_callback {
          *slot = Some(AbstractType::Unknown);
        }
      }
    }
  }

  for (slot, from_callback) in vars.iter_mut().zip(&from_callback) {
    // never from a callback's return is a fact (it returned nothing the variable holds);
    // never from plain arguments only means there was nothing to look at (`[]`)
    if matches!(slot, Some(AbstractType::Prim(0))) && !from_callback {
      *slot = None;
    }
  }
  Ok(vars)
}

/// Reducers the runtime never calls pairwise: `reduce(union, seq)` runs as `union(seq)`, and
/// `fold` likewise with the initial value in front.
const SEQ_BOOLEANS: [&str; 7] = [
  "union",
  "difference",
  "intersect",
  "path_union",
  "path_intersect",
  "path_difference",
  "path_xor",
];

fn resolve_builtin(
  ctx: &EvalCtx,
  target: &AbstractType,
  name: &str,
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
) -> CallResolution {
  let Some(entry_ix) = get_builtin_fn_sig_entry_ix(name) else {
    return CallResolution::inferred(AbstractType::Unknown);
  };
  let sigs = fn_sigs().entries[entry_ix].1.signatures;
  let types = sig_types(entry_ix);
  if sigs
    .first()
    .and_then(|sig| sig.arg_defs.first())
    .is_some_and(|arg| arg.name.is_empty())
  {
    return CallResolution::inferred(types[0].erased_ret());
  }
  let allow_excess =
    args.len() > max_positional_capacity(sigs, kwargs.iter().map(|(name, _)| *name));
  let mut result: Option<AbstractType> = None;
  let mut possible_partial = false;
  let mut proven_complete = false;
  let mut matched_signature = None;
  let mut callbacks = Vec::new();
  let mut callback_sig = None;
  let mut merged = 1;
  let bound_args = |sig| {
    let mut bound = Vec::new();
    const ANY: u32 = ArgType::Any.as_bitflags();
    bind_signature(
      sig,
      args.len(),
      |_| ANY,
      kwargs.iter().map(|(name, _)| *name),
      |name| kwargs.iter().any(|(key, _)| *key == name).then_some(ANY),
      allow_excess,
      true,
      |param_ix, source| match source {
        ArgumentSource::Positional(ix) => bound.push((param_ix, ArgKey::Positional(ix), &args[ix])),
        ArgumentSource::Keyword(name, _) => {
          let (_, ty) = kwargs.iter().find(|(key, _)| *key == name).unwrap();
          bound.push((param_ix, ArgKey::Keyword(name), ty))
        }
        _ => {}
      },
    );
    bound
  };
  let bind = |sig, flags: fn(u32) -> u32| {
    bind_signature(
      sig,
      args.len(),
      |ix| flags(args[ix].possible_type_flags()),
      kwargs.iter().map(|(name, _)| *name),
      |name| {
        kwargs
          .iter()
          .find(|(key, _)| *key == name)
          .map(|(_, ty)| flags(ty.possible_type_flags()))
      },
      allow_excess,
      true,
      |_, _| {},
    )
  };
  let flags: fn(u32) -> u32 = if sigs.iter().all(|sig| bind(sig, |f| f).is_none()) {
    crate::as_fn_flags
  } else {
    |f| f
  };
  for (ix, sig) in sigs.iter().enumerate() {
    let Some(binding) = bind(sig, flags) else {
      continue;
    };
    if binding.partial {
      possible_partial = true;
      continue;
    }
    if binding.certain && result.is_none() {
      matched_signature = Some(ix);
    }
    let boolean_reduce = match (name, args) {
      ("reduce", [AbstractType::Builtin(reducer), seq]) if SEQ_BOOLEANS.contains(&&**reducer) => {
        Some(resolve_operator(ctx, reducer, std::slice::from_ref(seq)).return_ty)
      }
      ("fold", [init, AbstractType::Builtin(reducer), AbstractType::Seq(elem)])
        if SEQ_BOOLEANS.contains(&&**reducer) =>
      {
        let operands = AbstractType::seq(merge_types(init, elem));
        Some(resolve_operator(ctx, reducer, &[operands]).return_ty)
      }
      _ => None,
    };
    let ty = if let Some(ty) = boolean_reduce {
      ty
    } else if types[ix].structured {
      // an overload that was tried and dropped leaves nothing behind
      if result.is_none() {
        callbacks.clear();
        callback_sig = Some(sig);
      }
      match solve(ctx, &types[ix], &bound_args(sig), &mut callbacks) {
        Ok(ty) => ty,
        // the runtime still selects this overload by tags when nothing else can be
        Err(()) if binding.certain => break,
        Err(()) => continue,
      }
    } else {
      types[ix].ret.clone()
    };
    result = Some(match result {
      Some(previous) if previous == ty => previous,
      Some(previous) => {
        merged += 1;
        merge_types(&previous, &ty)
      }
      None => ty,
    });
    // Later signatures cannot be selected when this one accepts every possible input.
    if binding.certain {
      proven_complete = true;
      break;
    }
  }
  if possible_partial && !proven_complete {
    let paf = partial(target, args, kwargs);
    result = Some(match result {
      Some(ty) => merge_types(&ty, &paf),
      None => paf,
    });
  }
  // Several overloads only stay possible because an argument's type is unknown; a union of
  // their returns would claim more than is known.
  let unknown_arg = args
    .iter()
    .chain(kwargs.iter().map(|(_, ty)| ty))
    .any(|ty| matches!(ty, AbstractType::Unknown));
  let undetermined = unknown_arg
    || args
      .iter()
      .chain(kwargs.iter().map(|(_, ty)| ty))
      .any(AbstractType::is_loose);
  if undetermined && matched_signature.is_none() {
    result = match result {
      Some(AbstractType::Union(_)) => Some(AbstractType::Unknown),
      Some(ty) if merged > 1 => Some(ty.loose()),
      result => result,
    };
  }
  match result {
    Some(return_ty) => {
      let builtin = fn_sigs().entries[entry_ix].0;
      let bound = callback_sig.map(bound_args).unwrap_or_default();
      let callback_defs = callbacks
        .iter()
        .filter_map(|(key, _)| {
          let (param_ix, ..) = bound.iter().find(|(_, bound, _)| bound == key)?;
          Some((*key, builtin, &callback_sig?.arg_defs[*param_ix]))
        })
        .collect();
      CallResolution {
        return_ty,
        matched_signature,
        error: None,
        callbacks,
        callback_defs,
      }
    }
    None => {
      let show = |ty: &AbstractType| ty.display_str().unwrap_or_else(|| "?".to_owned());
      let mut types: Vec<_> = args.iter().map(show).collect();
      types.extend(kwargs.iter().map(|(_, ty)| format!("_={}", show(ty))));
      CallResolution::invalid(format!(
        "no overload of `{name}` matches argument types ({})",
        types.join(", ")
      ))
    }
  }
}

/// Binds a call's arguments to closure parameters.  `returns` gets the argument type given
/// for each parameter, `None` where its default is used.
fn resolve_closure_call(
  target: &AbstractType,
  params: &[CallableParam],
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
  returns: impl FnOnce(Vec<Option<AbstractType>>) -> Result<AbstractType, String>,
) -> CallResolution {
  let mut binder = ArgumentBinder::new(args.len(), |name| {
    kwargs
      .iter()
      .find(|(key, _)| *key == name)
      .map(|(_, ty)| ty)
  });
  let mut supplied = false;
  let mut missing = None;
  let mut bound = Vec::with_capacity(params.len());
  for (ix, param) in params.iter().enumerate() {
    let ty = match binder.next(param.symbol, param.has_default) {
      ArgumentSource::Positional(ix) => &args[ix],
      ArgumentSource::Keyword(_, ty) => ty,
      ArgumentSource::Default => {
        bound.push(None);
        continue;
      }
      ArgumentSource::Missing => {
        missing.get_or_insert(ix);
        continue;
      }
    };
    supplied = true;
    if ty.possible_type_flags() & param.ty.possible_type_flags() == 0 {
      return CallResolution::invalid(format!(
        "type mismatch for closure argument `{}`: expected {}, found {}",
        param.name.clone().unwrap_or_else(|| format!("#{}", ix + 1)),
        param.ty.display_str().unwrap_or_else(|| "?".to_owned()),
        ty.display_str().unwrap_or_else(|| "?".to_owned())
      ));
    }
    bound.push(Some(ty.clone()));
  }
  match missing {
    Some(_) if supplied => CallResolution::inferred(partial(target, args, kwargs)),
    Some(ix) => CallResolution::invalid(format!(
      "missing required closure argument `{}`",
      params[ix]
        .name
        .clone()
        .unwrap_or_else(|| format!("#{}", ix + 1))
    )),
    None => match returns(bound) {
      Ok(return_ty) => CallResolution::inferred(return_ty),
      Err(message) => CallResolution::invalid(message),
    },
  }
}

pub fn resolve_call(
  ctx: &EvalCtx,
  target: &AbstractType,
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
) -> CallResolution {
  match target {
    AbstractType::Builtin(name) => resolve_builtin(ctx, target, name, args, kwargs),
    AbstractType::OpaqueCallable(return_ty) => {
      // host callables apply per pixel to a texture argument, giving a texture back
      let texture = AbstractType::of(ArgType::Texture);
      let may_be_texture =
        |ty: &AbstractType| ty.possible_type_flags() & ArgType::Texture.as_bitflags() != 0;
      CallResolution::inferred(if args.iter().any(|ty| ty.is(ArgType::Texture)) {
        texture
      } else if args.iter().any(may_be_texture) {
        merge_types(return_ty, &texture)
      } else {
        (**return_ty).clone()
      })
    }
    AbstractType::PartiallyApplied(paf) => resolve_paf_call(ctx, paf, args, kwargs),
    AbstractType::Callable(callable) => {
      resolve_closure_call(target, &callable.params, args, kwargs, |_| {
        Ok((*callable.return_type).clone())
      })
    }
    AbstractType::Closure(scheme) => {
      resolve_closure_call(target, &scheme.shape.params, args, kwargs, |supplied| {
        crate::type_infer::call_scheme(ctx, scheme, supplied)
      })
    }
    _ if target.is(ArgType::Path) => {
      let arg = match (args, kwargs) {
        ([arg], []) => Some(arg),
        ([], [(name, arg)])
          if ctx
            .interned_symbols
            .with_resolved(*name, |name| name == "t")
            == Some(true) =>
        {
          Some(arg)
        }
        _ => None,
      };
      if arg.is_some_and(|ty| ty.possible_type_flags() & ArgType::Numeric.as_bitflags() != 0) {
        CallResolution::inferred(AbstractType::of(ArgType::Vec2))
      } else {
        CallResolution::invalid("paths take exactly one numeric argument `t`".to_owned())
      }
    }
    _ if target.is(ArgType::Sdf2d) => {
      let arg = match (args, kwargs) {
        ([arg], []) => Some(arg),
        ([], [(name, arg)])
          if ctx
            .interned_symbols
            .with_resolved(*name, |name| name == "p")
            == Some(true) =>
        {
          Some(arg)
        }
        _ => None,
      };
      if arg.is_some_and(|ty| ty.possible_type_flags() & ArgType::Vec2.as_bitflags() != 0) {
        CallResolution::inferred(AbstractType::of(ArgType::Float))
      } else {
        CallResolution::invalid("an sdf2d takes exactly one `vec2` argument `p`".to_owned())
      }
    }
    _ if target.possible_type_flags()
      & (ArgType::Callable.as_bitflags()
        | ArgType::Path.as_bitflags()
        | ArgType::Sdf2d.as_bitflags())
      != 0 =>
    {
      CallResolution::inferred(AbstractType::Unknown)
    }
    _ => CallResolution::invalid(format!(
      "value of type `{}` is not callable",
      target.display_str().unwrap_or_else(|| "?".to_owned())
    )),
  }
}

/// For a call that resolves: an argument one of whose possible types nothing takes.  Gives
/// the argument, that type, and the parameter's type where there is just one candidate.
pub fn unaccepted(
  ctx: &EvalCtx,
  target: &AbstractType,
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
) -> Option<(ArgKey, AbstractType, Option<String>)> {
  let params = match target {
    AbstractType::Builtin(name) => return unaccepted_by_builtin(name, args, kwargs),
    AbstractType::PartiallyApplied(paf) => {
      let bound = paf.bound_args.len();
      let mut all_args = paf.bound_args.clone();
      all_args.extend_from_slice(args);
      let mut all_kwargs: Vec<_> = paf
        .bound_kwargs
        .iter()
        .filter(|(name, _)| kwargs.iter().all(|(key, _)| key != name))
        .cloned()
        .collect();
      all_kwargs.extend_from_slice(kwargs);
      // what was bound earlier was reported where it was written
      return match unaccepted(ctx, &paf.target, &all_args, &all_kwargs)? {
        (ArgKey::Positional(ix), ty, expected) if ix >= bound => {
          Some((ArgKey::Positional(ix - bound), ty, expected))
        }
        (ArgKey::Keyword(name), ty, expected) if kwargs.iter().any(|(key, _)| *key == name) => {
          Some((ArgKey::Keyword(name), ty, expected))
        }
        _ => None,
      };
    }
    AbstractType::Callable(callable) => &callable.params,
    AbstractType::Closure(scheme) => &scheme.shape.params,
    _ => return None,
  };
  let mut binder = ArgumentBinder::new(args.len(), |name| {
    kwargs.iter().find(|(key, _)| *key == name)
  });
  params.iter().find_map(|param| {
    let (key, ty) = match binder.next(param.symbol, param.has_default) {
      ArgumentSource::Positional(ix) => (ArgKey::Positional(ix), &args[ix]),
      ArgumentSource::Keyword(name, (_, ty)) => (ArgKey::Keyword(name), ty),
      _ => return None,
    };
    let expected = param.ty.display_str().unwrap_or_else(|| "?".to_owned());
    Some((key, param.ty.rejects(ty)?, Some(expected)))
  })
}

fn unaccepted_by_builtin(
  name: &str,
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
) -> Option<(ArgKey, AbstractType, Option<String>)> {
  const ANY: u32 = ArgType::Any.as_bitflags();
  let sigs = fn_sigs().entries[get_builtin_fn_sig_entry_ix(name)?]
    .1
    .signatures;
  let first = sigs.first().and_then(|sig| sig.arg_defs.first());
  if first.is_some_and(|arg| arg.name.is_empty()) {
    return None;
  }
  let allow_excess =
    args.len() > max_positional_capacity(sigs, kwargs.iter().map(|(name, _)| *name));
  let positional = (0..args.len()).map(|ix| (ArgKey::Positional(ix), &args[ix]));
  let keyword = kwargs.iter().map(|(name, ty)| (ArgKey::Keyword(*name), ty));
  for (key, ty) in positional.chain(keyword) {
    let own = ty.possible_type_flags();
    if own == ANY || ty.is_loose() {
      continue;
    }
    // every other argument as loosely as the runtime could take it
    let flags = |other: ArgKey, ty: &AbstractType, probe: u32| {
      if other == key {
        probe
      } else {
        crate::as_fn_flags(ty.possible_type_flags())
      }
    };
    let taken = |probe: u32| {
      sigs.iter().any(|sig| {
        bind_signature(
          sig,
          args.len(),
          |ix| flags(ArgKey::Positional(ix), &args[ix], probe),
          kwargs.iter().map(|(name, _)| *name),
          |name| {
            let (_, ty) = kwargs.iter().find(|(key, _)| *key == name)?;
            Some(flags(ArgKey::Keyword(name), ty, probe))
          },
          allow_excess,
          true,
          |_, _| {},
        )
        .is_some()
      })
    };
    let bits = (0..u32::BITS)
      .map(|bit| 1 << bit)
      .filter(|bit| own & bit != 0);
    for bit in bits {
      if !taken(bit) && !taken(crate::as_fn_flags(bit)) {
        return Some((key, AbstractType::from_flags(bit), None));
      }
    }
  }
  None
}

/// An operator applied to its operands, as a call of the builtin that implements it.
pub fn resolve_operator(ctx: &EvalCtx, builtin: &str, operands: &[AbstractType]) -> CallResolution {
  resolve_builtin(
    ctx,
    &AbstractType::Builtin(builtin.to_owned()),
    builtin,
    operands,
    &[],
  )
}

/// Evaluate the RHS to a value first, then invoke it if callable or dispatch bit-or.
pub fn resolve_pipeline(ctx: &EvalCtx, lhs: &AbstractType, rhs: &AbstractType) -> CallResolution {
  match rhs {
    _ if rhs.is_callable() => resolve_call(ctx, rhs, std::slice::from_ref(lhs), &[]),
    _ if rhs.possible_type_flags() & ArgType::Callable.as_bitflags() != 0 => {
      CallResolution::inferred(AbstractType::Unknown)
    }
    // piping its argument into a path or field calls it; anything else is the `|` operator
    _ if (rhs.is(ArgType::Path) || rhs.is(ArgType::Sdf2d))
      && lhs.possible_type_flags() & rhs.possible_type_flags() == 0 =>
    {
      let arg = if rhs.is(ArgType::Path) {
        ArgType::Numeric
      } else {
        ArgType::Vec2
      };
      if lhs.possible_type_flags() & !arg.as_bitflags() == 0 {
        resolve_call(ctx, rhs, std::slice::from_ref(lhs), &[])
      } else {
        CallResolution::inferred(AbstractType::Unknown)
      }
    }
    _ => resolve_operator(ctx, "bit_or", &[lhs.clone(), rhs.clone()]),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn host_callable_return_contract_survives_value_and_pipeline_inference() {
    let ctx = EvalCtx::default();
    let mut program = parse_program_src(&ctx, r#"ramp([[0., 0.], [1., 10.]])"#).unwrap();
    optimize_ast(&ctx, &mut program).unwrap();
    let value = crate::eval_program_into_scope(&ctx, &program, &ctx.globals).unwrap();
    let target = value_type(&ctx, &value);
    let input = AbstractType::of(ArgType::Float);
    assert!(
      resolve_call(&ctx, &target, std::slice::from_ref(&input), &[])
        .return_ty
        .is(ArgType::Float)
    );
    assert!(resolve_pipeline(&ctx, &input, &target)
      .return_ty
      .is(ArgType::Float));
  }

  #[test]
  fn preselection_respects_earlier_possible_overloads() {
    use crate::builtins::fn_defs::{arg, FnSignature};
    static SIGS: &[FnSignature] = &[
      FnSignature {
        arg_defs: const { &[arg("x", "int")] },
        ret: "int",
        description: "",
      },
      FnSignature {
        arg_defs: const { &[arg("x", "num")] },
        ret: "float",
        description: "",
      },
    ];
    assert!(crate::match_signature_by_arg_types(SIGS, &[ArgType::Numeric], &[]).is_none());
    assert_eq!(
      crate::match_signature_by_arg_types(SIGS, &[ArgType::Int], &[])
        .unwrap()
        .def_ix,
      0
    );
    assert_eq!(
      crate::match_signature_by_arg_types(SIGS, &[ArgType::Float], &[])
        .unwrap()
        .def_ix,
      1
    );
  }

  #[test]
  fn optimized_and_unoptimized_application_agree() {
    fn run(src: &str, optimize: bool) -> String {
      let ctx = EvalCtx::default();
      let mut program = parse_program_src(&ctx, src).unwrap();
      crate::desugar::desugar_exits(&ctx, &mut program).unwrap();
      if optimize {
        optimize_ast(&ctx, &mut program).unwrap();
      } else {
        crate::resolve::resolve_program(&mut program).unwrap();
      }
      format!(
        "{:?}",
        crate::eval_program_into_scope(&ctx, &program, &ctx.globals).unwrap()
      )
    }
    for src in [
      r#"a = 10
f = |a: int, b: int=(a+1)| b
f(2)"#,
      r#"f = |x: num| abs(x)
f(9007199254740993)"#,
      r#"f = |x: num| x+1
f(2)"#,
      r#"f = |x: float| {
p = sub(a=v3(1))
p(x, a=4)
}
f(2.5)"#,
      r#"f = |x: int, y: int=4| x+y
p = f(y=2)
p(1, y=3)"#,
      r#"factory = |x: int| |y: int| x+y
3 | factory(2)"#,
    ] {
      assert_eq!(run(src, true), run(src, false), "{src}");
    }
  }

  use crate::{
    ast::{Expr, FunctionCallTarget, Statement, TopLevelStatement},
    optimizer::optimize_ast,
    parse_program_src,
  };

  #[test]
  fn inferred_returns_enable_safe_downstream_preselection() {
    let ctx = EvalCtx::default();
    let mut program = parse_program_src(
      &ctx,
      r#"f = |items: seq, t: float| {
      a = lerp_paths(items[0], items[1], t)
      b = lerp_paths(items[1], items[0], t)
      path_union(a, b)
    }"#,
    )
    .unwrap();
    optimize_ast(&ctx, &mut program).unwrap();
    let TopLevelStatement::Statement(Statement::Assignment {
      expr: Expr::Literal {
        value: Value::Callable(callable),
        ..
      },
      ..
    }) = &program.statements[0]
    else {
      panic!("expected optimized closure");
    };
    let Callable::Closure(closure) = &**callable else {
      panic!("expected closure");
    };
    let mut lerps = 0;
    let mut unions = 0;
    for statement in &closure.body.0 {
      statement.traverse_exprs(&mut |expr| {
        let Expr::Call { call, .. } = expr else {
          return;
        };
        let FunctionCallTarget::Literal(callable) = &call.target else {
          return;
        };
        let Callable::Builtin {
          fn_entry_ix,
          pre_resolved_signature,
          ..
        } = &**callable
        else {
          return;
        };
        match fn_sigs().entries[*fn_entry_ix].0 {
          "lerp_paths" => {
            lerps += 1;
            assert!(
              pre_resolved_signature.is_none(),
              "indexed inputs still need validation"
            );
          }
          "path_union" => {
            unions += 1;
            assert!(
              pre_resolved_signature.is_some(),
              "known path intermediates establish the overload"
            );
          }
          _ => {}
        }
      });
    }
    assert_eq!((lerps, unions), (2, 1));
  }
}

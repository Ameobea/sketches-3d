//! Shared forward type inference for the geoscript optimizer and the geoscript_analysis IDE
//! walker.  Produces an [`AbstractType`] for any expression in a given [`TypeEnv`].
//!
//! Inference itself keeps nothing.  Under [`record::run`] it also notes the type of every
//! expression and closure parameter and the type errors it meets, which is what the editor
//! and verification mode read.

use std::{cell::Cell, rc::Rc};

use fxhash::FxHashMap;

use crate::builtins::fn_defs::ArgDef;
use crate::{
  ast::{
    infer_dynamic_field_access_ty, infer_static_field_access_ty, BinOp, ClosureArg, ClosureBody,
    DestructurePattern, Expr, FunctionCall, FunctionCallTarget, MapLiteralEntry, Program,
    ScopeTracker, SourceLoc, Statement, TopLevelStatement, TrackedValue,
  },
  resolve::resolve_global,
  ty::{merge_types, AbstractType, CallableParam, CallableType, ClosureScheme, TypeHint},
  ArgType, EvalCtx, Sym, Value,
};

/// Scope stack for type inference.  Owned frames hold bindings made during inference; on a
/// miss, lookup falls through to a borrowed optimizer [`ScopeTracker`] chain and then the
/// language's default globals (`pi`, `tau`).  Borrowing instead of snapshotting keeps an env
/// O(1) to build, which matters because the optimizer builds one per type query.
#[derive(Debug)]
pub struct TypeEnv<'a> {
  /// Type variables of the generic closures whose bodies are being inferred.
  pub type_vars: Vec<Option<AbstractType>>,
  /// Exits of the closure bodies being inferred: each `return`'s type and where it is.
  returns: Vec<Vec<(AbstractType, SourceLoc)>>,
  /// `break` types per enclosing block; `None` is a closure body, which a break cannot leave.
  breaks: Vec<Option<Vec<AbstractType>>>,
  frames: Vec<FxHashMap<Sym, AbstractType>>,
  base: Option<&'a ScopeTracker<'a>>,
  ctx: &'a EvalCtx,
}

impl<'a> TypeEnv<'a> {
  pub fn new(ctx: &'a EvalCtx) -> Self {
    TypeEnv {
      type_vars: Vec::new(),
      returns: Vec::new(),
      breaks: Vec::new(),
      frames: vec![FxHashMap::default()],
      base: None,
      ctx,
    }
  }

  pub(crate) fn with_base(ctx: &'a EvalCtx, base: &'a ScopeTracker<'a>) -> Self {
    TypeEnv {
      type_vars: Vec::new(),
      returns: Vec::new(),
      breaks: Vec::new(),
      frames: vec![FxHashMap::default()],
      base: Some(base),
      ctx,
    }
  }

  pub fn push_scope(&mut self) {
    self.frames.push(FxHashMap::default());
  }

  pub fn pop_scope(&mut self) {
    self.frames.pop();
  }

  pub fn define(&mut self, name: Sym, ty: AbstractType) {
    if let Some(frame) = self.frames.last_mut() {
      frame.insert(name, ty);
    }
  }

  fn lookup_base(&self, name: Sym) -> Option<AbstractType> {
    let mut cur = self.base;
    while let Some(frame) = cur {
      if let Some(val) = frame.vars.get(&name) {
        return Some(match val {
          TrackedValue::Const(v) => value_type(self.ctx, v),
          TrackedValue::Dyn => frame
            .types
            .get(&name)
            .cloned()
            .unwrap_or(AbstractType::Unknown),
        });
      }
      cur = frame.parent;
    }
    None
  }

  fn lookup_default_global(&self, name: Sym) -> Option<AbstractType> {
    let ctx = self.ctx;
    ctx
      .default_global_types
      .get_or_init(|| {
        crate::get_default_globals()
          .iter()
          .map(|(n, v)| (ctx.interned_symbols.intern(n), v.get_type()))
          .collect()
      })
      .iter()
      .find(|(sym, _)| *sym == name)
      .map(|(_, ty)| AbstractType::of(*ty))
  }

  pub fn lookup(&self, name: Sym) -> Option<AbstractType> {
    for frame in self.frames.iter().rev() {
      if let Some(ty) = frame.get(&name) {
        return Some(ty.clone());
      }
    }
    self
      .lookup_base(name)
      .or_else(|| self.lookup_default_global(name))
  }

  pub fn contains(&self, name: Sym) -> bool {
    self.lookup(name).is_some()
  }
}

use crate::call_infer::{
  builtin_type, callable_param, closure_scheme, is_deferred, literal_callable_type, resolve_call,
  resolve_operator, resolve_pipeline, solve_vars, unaccepted, value_type, ArgKey, CallResolution,
};

/// Infer the abstract type of an expression in the given environment.  Mutates `env`
/// transiently for blocks / closures but restores it before returning.
pub fn infer_expr(ctx: &EvalCtx, env: &mut TypeEnv, expr: &Expr) -> AbstractType {
  let ty = infer_expr_inner(ctx, env, expr);
  record::expr(expr, &ty);
  ty
}

pub fn infer_program(ctx: &EvalCtx, env: &mut TypeEnv, program: &Program) {
  for stmt in &program.statements {
    match stmt {
      TopLevelStatement::Statement(stmt) => infer_statement(ctx, env, stmt),
      TopLevelStatement::Export {
        name,
        expr,
        type_hint,
        ..
      } => infer_binding(ctx, env, *name, expr, type_hint.as_ref()),
      TopLevelStatement::Import { bindings, .. } => {
        bindings.visit_idents(&mut |name| env.define(name, AbstractType::Unknown))
      }
    }
  }
}

/// Bookkeeping for the editor and verification mode: what inference found, by the address of
/// the syntax it was found for.  Types seen over several inferences of one body are merged.
///
/// A closure body's types hold for the calls that were inferred.  That covers every call only
/// for a closure literal passed straight to a builtin whose signature types the callback
/// ("sealed" here); any other closure may be called from places inference didn't follow.
pub mod record {
  use std::cell::RefCell;

  use fxhash::FxHashSet;

  use super::*;

  #[derive(Debug)]
  pub struct TypeError {
    pub start: SourceLoc,
    /// The expression the error runs up to the start of, for one spanning two operands.
    pub end: Option<SourceLoc>,
    pub width: u32,
    pub message: String,
    /// The types involved may fit; some member of a union does not.
    pub strict: bool,
    /// The call whose argument types gave the enclosing closure body the types in `message`.
    pub context: Option<(SourceLoc, String)>,
  }

  #[derive(Default)]
  pub struct Recording {
    pub types: FxHashMap<usize, AbstractType>,
    /// By `ClosureArg` address.
    pub params: FxHashMap<usize, AbstractType>,
    /// The overload a call is proven to select, by `FunctionCall` address.
    pub calls: FxHashMap<usize, Option<usize>>,
    /// For a parameter of a closure literal passed to a builtin: the builtin, the argument
    /// it was passed for, and which of that callback's parameters it is.  By `ClosureArg`.
    pub callback_params: FxHashMap<usize, (&'static str, &'static ArgDef, usize)>,
    pub errors: Vec<TypeError>,
    schemes: Vec<Rc<ClosureScheme>>,
    sealed: FxHashSet<usize>,
    sites: Vec<SourceLoc>,
    frames: Vec<Option<(SourceLoc, String)>>,
  }

  thread_local! {
    static ACTIVE: RefCell<Option<Recording>> = const { RefCell::new(None) };
    static ON: Cell<bool> = const { Cell::new(false) };
  }

  pub fn on() -> bool {
    ON.get()
  }

  fn with(f: impl FnOnce(&mut Recording)) {
    if on() {
      ACTIVE.with_borrow_mut(|active| f(active.as_mut().unwrap()))
    }
  }

  fn merge_into(types: &mut FxHashMap<usize, AbstractType>, key: usize, ty: &AbstractType) {
    types
      .entry(key)
      .and_modify(|prev| *prev = merge_types(prev, ty))
      .or_insert_with(|| ty.clone());
  }

  pub fn expr(expr: &Expr, ty: &AbstractType) {
    with(|recording| {
      merge_into(&mut recording.types, expr as *const Expr as usize, ty);
      if let AbstractType::Closure(scheme) = ty {
        recording.schemes.push(Rc::clone(scheme));
      }
    })
  }

  pub fn param(param: &ClosureArg, ty: &AbstractType) {
    with(|recording| {
      let key = param as *const ClosureArg as usize;
      merge_into(&mut recording.params, key, ty)
    })
  }

  pub fn call(call: &FunctionCall, matched: Option<usize>) {
    with(|recording| {
      recording
        .calls
        .entry(call as *const FunctionCall as usize)
        .and_modify(|prev| *prev = prev.filter(|prev| Some(*prev) == matched))
        .or_insert(matched);
    })
  }

  pub fn error(
    start: SourceLoc,
    end: Option<SourceLoc>,
    width: u32,
    message: String,
    strict: bool,
  ) {
    with(|recording| {
      let seen = |prev: &TypeError| prev.start == start && prev.message == message;
      if !recording.errors.iter().any(seen) {
        recording.errors.push(TypeError {
          start,
          end,
          width,
          message,
          strict,
          context: recording.frames.last().cloned().flatten(),
        })
      }
    })
  }

  /// Runs `resolve` as the call of `target` written at `site`.  Errors met in callback bodies
  /// are dropped when no overload is proven: the bodies were typed for each candidate.
  pub fn at(
    site: SourceLoc,
    target: &AbstractType,
    resolve: impl FnOnce() -> CallResolution,
  ) -> CallResolution {
    fn user_defined(target: &AbstractType) -> bool {
      match target {
        AbstractType::Closure(_) | AbstractType::Callable(_) => true,
        AbstractType::PartiallyApplied(paf) => user_defined(&paf.target),
        _ => false,
      }
    }
    let mut mark = 0;
    with(|recording| {
      recording.sites.push(site);
      mark = recording.errors.len()
    });
    let out = resolve();
    with(|recording| {
      recording.sites.pop();
      if out.matched_signature.is_none() && !user_defined(target) {
        recording.errors.truncate(mark)
      }
    });
    out
  }

  /// Runs `infer` over a closure body as typed by the call being resolved.
  pub fn in_body<T>(params: &[AbstractType], infer: impl FnOnce() -> T) -> T {
    with(|recording| {
      let frame = recording.sites.last().map(|site| {
        let shown: Vec<_> = params
          .iter()
          .map(|ty| ty.display_str().unwrap_or_else(|| "?".to_owned()))
          .collect();
        (*site, shown.join(", "))
      });
      recording.frames.push(frame)
    });
    let out = infer();
    with(|recording| {
      recording.frames.pop();
    });
    out
  }

  /// `arg` finds the expression passed for a key, if it is written at this call.  Without a
  /// proven overload the runtime may pick one that calls the closure with other types.
  pub fn seal<'a>(resolution: &CallResolution, arg: impl Fn(&ArgKey) -> Option<&'a Expr>) {
    with(|recording| {
      for (key, builtin, def) in &resolution.callback_defs {
        if let Some(Expr::Closure { params, .. }) = arg(key) {
          for (ix, param) in params.iter().enumerate() {
            let key = param as *const ClosureArg as usize;
            recording.callback_params.insert(key, (*builtin, *def, ix));
          }
        }
      }
    });
    if resolution.matched_signature.is_none() {
      return;
    }
    with(|recording| {
      for (key, _) in &resolution.callbacks {
        if let Some(Expr::Closure { body, .. }) = arg(key) {
          recording.sealed.insert(Rc::as_ptr(body) as usize);
        }
      }
    })
  }

  /// Records what `infer` infers.  Closures no inferred call reached are then inferred with
  /// unknown parameters; with `widen`, so is every closure that is not sealed, which leaves
  /// its body's types true of calls inference didn't follow.
  pub fn run(ctx: &EvalCtx, widen: bool, infer: impl FnOnce()) -> Recording {
    let outer = (ACTIVE.replace(Some(Recording::default())), ON.replace(true));
    infer();
    let mut done = FxHashSet::default();
    loop {
      let open: Vec<_> = ACTIVE.with_borrow(|active| {
        let recording = active.as_ref().unwrap();
        recording
          .schemes
          .iter()
          .filter(|scheme| {
            let body = Rc::as_ptr(&scheme.body) as usize;
            let reached = if widen {
              recording.sealed.contains(&body)
            } else {
              !scheme.memo.borrow().is_empty()
            };
            !reached && !done.contains(&Rc::as_ptr(*scheme))
          })
          .cloned()
          .collect()
      });
      if open.is_empty() {
        break;
      }
      for scheme in open {
        done.insert(Rc::as_ptr(&scheme));
        let hinted = scheme.shape.params.iter().map(|p| p.ty.clone()).collect();
        instantiate(ctx, &scheme, hinted, scheme.type_vars.clone());
      }
    }
    ON.set(outer.1);
    ACTIVE.replace(outer.0).unwrap()
  }
}

fn infer_expr_inner(ctx: &EvalCtx, env: &mut TypeEnv, expr: &Expr) -> AbstractType {
  match expr {
    Expr::Literal { value, .. } => value_type(ctx, value),

    Expr::Ident { name, .. } => match env.lookup(*name) {
      Some(ty) => ty,
      None => builtin_type(ctx, *name)
        .or_else(|| {
          ctx
            .interned_symbols
            .with_resolved(*name, |s| s.strip_prefix('@').and_then(resolve_global))
            .flatten()
            .map(|v| value_type(ctx, &v))
        })
        .unwrap_or(AbstractType::Unknown),
    },

    Expr::Call { call, loc } => infer_call_expr(ctx, env, call, *loc),

    Expr::BinOp { op, lhs, rhs, .. } => infer_binop(ctx, env, *op, lhs, rhs),

    Expr::PrefixOp {
      op, expr: inner, ..
    } => {
      let arg_ty = infer_expr(ctx, env, inner);
      let operands = [arg_ty];
      let resolution = resolve_operator(ctx, op.get_builtin_fn_name(), &operands);
      report_operator(
        ctx,
        &resolution,
        op.get_builtin_fn_name(),
        &operands,
        expr.loc(),
        None,
      );
      resolution.return_ty
    }

    Expr::Range { start, end, .. } => {
      infer_expr(ctx, env, start);
      if let Some(end) = end {
        infer_expr(ctx, env, end);
      }
      AbstractType::seq(AbstractType::of(ArgType::Int))
    }

    Expr::StaticFieldAccess { lhs, field, .. } => {
      let lhs_ty = infer_expr(ctx, env, lhs);
      let Some(lhs_c) = lhs_ty.as_single_arg_type() else {
        return AbstractType::Unknown;
      };
      infer_static_field_access_ty(lhs_c, field)
        .map(AbstractType::of)
        .unwrap_or(AbstractType::Unknown)
    }

    Expr::FieldAccess {
      lhs, field, field2, ..
    } => {
      let lhs_ty = infer_expr(ctx, env, lhs);
      let field_ty = infer_expr(ctx, env, field);
      // out of bounds is an error, not nil
      if let (AbstractType::Seq(elem), None, true) = (&lhs_ty, field2, field_ty.is(ArgType::Int)) {
        return match &**elem {
          AbstractType::Prim(0) => AbstractType::Unknown,
          elem => elem.clone(),
        };
      }
      let Some(lhs_c) = lhs_ty.as_single_arg_type() else {
        return AbstractType::Unknown;
      };
      let Some(field_c) = field_ty.as_single_arg_type() else {
        return AbstractType::Unknown;
      };
      let field2_c = match field2 {
        Some(f2) => match infer_expr(ctx, env, f2).as_single_arg_type() {
          Some(t) => Some(t),
          None => return AbstractType::Unknown,
        },
        None => None,
      };
      infer_dynamic_field_access_ty(lhs_c, field, field_c, field2_c)
        .unwrap_or(AbstractType::Unknown)
    }

    Expr::Closure {
      params,
      body,
      return_type_hint,
      loc,
      ..
    } => infer_closure(ctx, env, params, body, return_type_hint, *loc),

    Expr::ArrayLiteral { elements, .. } => {
      AbstractType::seq(elements.iter().fold(AbstractType::NEVER, |acc, el| {
        let ty = infer_expr(ctx, env, &el.expr);
        let elem = match (el.splat, &ty) {
          (false, _) => &ty,
          (true, AbstractType::Seq(elem)) => &**elem,
          (true, _) => &AbstractType::Unknown,
        };
        merge_types(&acc, elem)
      }))
    }

    Expr::MapLiteral { entries, .. } => {
      for entry in entries {
        match entry {
          MapLiteralEntry::KeyValue { value, .. } => {
            infer_expr(ctx, env, value);
          }
          MapLiteralEntry::Computed { key, value } => {
            infer_expr(ctx, env, key);
            infer_expr(ctx, env, value);
          }
          MapLiteralEntry::Splat { expr } => {
            infer_expr(ctx, env, expr);
          }
        }
      }
      AbstractType::of(ArgType::Map)
    }

    Expr::Conditional {
      cond,
      then,
      else_if_exprs,
      else_expr,
      ..
    } => {
      // each branch runs knowing how the nil tests before it came out
      let depth = env.frames.len();
      let mut ty = AbstractType::NEVER;
      let mut exhausted = false;
      let conds =
        std::iter::once((&**cond, &**then)).chain(else_if_exprs.iter().map(|(c, e)| (c, e)));
      for (cond, branch) in conds {
        infer_expr(ctx, env, cond);
        let narrowed = nil_test(env, cond);
        env.push_scope();
        if let Some((name, holds, fails)) = &narrowed {
          // a branch the test rules out for these types is never entered
          if !matches!(holds, AbstractType::Prim(0)) {
            env.define(*name, holds.clone());
            ty = merge_types(&ty, &infer_branch(ctx, env, branch));
          }
          env.define(*name, fails.clone());
          if matches!(fails, AbstractType::Prim(0)) {
            exhausted = true;
            break;
          }
        } else {
          ty = merge_types(&ty, &infer_branch(ctx, env, branch));
        }
      }
      if !exhausted {
        ty = merge_types(
          &ty,
          &match else_expr {
            Some(else_expr) => infer_branch(ctx, env, else_expr),
            None => AbstractType::of(ArgType::Nil),
          },
        );
      }
      env.frames.truncate(depth);
      ty
    }

    Expr::Block { statements, .. } => {
      env.push_scope();
      env.breaks.push(Some(Vec::new()));
      let (result, unreachable) = infer_statement_list(ctx, env, statements);
      let mut exits = env.breaks.pop().unwrap().unwrap().into_iter();
      env.pop_scope();
      // a reachable unknown fall-through stays unknown; only an unreachable one is replaced
      let fall_through = if unreachable {
        exits.next().unwrap_or(AbstractType::Unknown)
      } else {
        result
      };
      exits.fold(fall_through, |acc, exit| merge_types(&acc, &exit))
    }
  }
}

/// `x == nil` / `x != nil` on a plain name: the name with its type where the test holds and
/// where it does not.
fn nil_test(env: &TypeEnv, cond: &Expr) -> Option<(Sym, AbstractType, AbstractType)> {
  let Expr::BinOp {
    op: op @ (BinOp::Eq | BinOp::Neq),
    lhs,
    rhs,
    ..
  } = cond
  else {
    return None;
  };
  let nil = |expr: &Expr| matches!(expr.as_literal(), Some(Value::Nil));
  let name = match (&**lhs, &**rhs) {
    (Expr::Ident { name, .. }, other) | (other, Expr::Ident { name, .. }) if nil(other) => *name,
    _ => return None,
  };
  let ty = env.lookup(name)?;
  if matches!(ty, AbstractType::Unknown) {
    return None;
  }
  const NIL: u32 = ArgType::Nil.as_bitflags();
  let (is_nil, not_nil) = (AbstractType::Prim(NIL), ty.without_prims(NIL));
  Some(match op {
    BinOp::Eq => (name, is_nil, not_nil),
    _ => (name, not_nil, is_nil),
  })
}

/// A conditional's branch block is not a `break` target.  A branch that always exits early
/// says nothing about the conditional's value.
fn infer_branch(ctx: &EvalCtx, env: &mut TypeEnv, expr: &Expr) -> AbstractType {
  let Expr::Block { statements, .. } = expr else {
    return infer_expr(ctx, env, expr);
  };
  env.push_scope();
  let (result, unreachable) = infer_statement_list(ctx, env, statements);
  env.pop_scope();
  let ty = if unreachable {
    AbstractType::Unknown
  } else {
    result
  };
  record::expr(expr, &ty);
  ty
}

/// A statement list's type is its trailing expression's (Nil if it doesn't end in one), and
/// whether it ends by leaving through a `return` or `break` instead.
fn infer_statement_list(
  ctx: &EvalCtx,
  env: &mut TypeEnv,
  statements: &[Statement],
) -> (AbstractType, bool) {
  let mut result = AbstractType::of(ArgType::Nil);
  let mut unreachable = false;
  for (i, stmt) in statements.iter().enumerate() {
    if i + 1 == statements.len() {
      match stmt {
        Statement::Expr(expr) => {
          result = infer_expr(ctx, env, expr);
          continue;
        }
        Statement::Return { .. } | Statement::Break { .. } => unreachable = true,
        _ => {}
      }
    }
    infer_statement(ctx, env, stmt);
  }
  (result, unreachable)
}

fn show(ty: &AbstractType) -> String {
  ty.display_str().unwrap_or_else(|| "?".to_owned())
}

fn infer_binding(
  ctx: &EvalCtx,
  env: &mut TypeEnv,
  name: Sym,
  expr: &Expr,
  hint: Option<&TypeHint>,
) {
  let inferred = infer_expr(ctx, env, expr);
  if let Some((hint, bad)) = hint.and_then(|hint| Some((hint, hint.ty.rejects(&inferred)?))) {
    let name = ctx
      .interned_symbols
      .with_resolved(name, str::to_owned)
      .unwrap_or_default();
    let strict = bad != inferred;
    let found = if strict { "may be" } else { "has type" };
    let message = format!(
      "type mismatch: `{name}` was annotated as `{}` but the value {found} `{}`",
      hint.expr,
      show(&bad)
    );
    record::error(expr.loc(), None, 1, message, strict);
  }
  env.define(name, hinted(hint, inferred));
}

/// Infer a statement's effect on the environment.  Bindings from assignments persist; the
/// statement itself has no return value.
pub fn infer_statement(ctx: &EvalCtx, env: &mut TypeEnv, stmt: &Statement) {
  match stmt {
    Statement::Assignment {
      name,
      expr,
      type_hint,
      ..
    } => infer_binding(ctx, env, *name, expr, type_hint.as_ref()),
    Statement::DestructureAssignment { lhs, rhs, .. } => {
      infer_expr(ctx, env, rhs);
      lhs.visit_idents(&mut |sym| env.define(sym, AbstractType::Unknown));
    }
    Statement::Expr(expr) => {
      infer_expr(ctx, env, expr);
    }
    // only in code that has not been through `desugar_exits`: what the editor analyzes
    Statement::Return { value, loc } | Statement::Break { value, loc } => {
      let exit = match value {
        Some(expr) => (infer_expr(ctx, env, expr), expr.loc()),
        None => (AbstractType::of(ArgType::Nil), *loc),
      };
      if matches!(stmt, Statement::Return { .. }) {
        if let Some(exits) = env.returns.last_mut() {
          exits.push(exit)
        }
      } else if let Some(Some(exits)) = env.breaks.last_mut() {
        exits.push(exit.0)
      }
    }
  }
}

/// Reports a failed or doubtful operator application; `rhs` is where the second operand starts.
fn report_operator(
  ctx: &EvalCtx,
  resolution: &CallResolution,
  builtin: &str,
  operands: &[AbstractType],
  loc: SourceLoc,
  rhs: Option<SourceLoc>,
) {
  if !record::on() {
    return;
  }
  let shown: Vec<_> = operands
    .iter()
    .map(|ty| format!("`{}`", show(ty)))
    .collect();
  let shown = shown.join(" and ");
  if resolution.error.is_some() {
    let message = format!("operator is not defined for {shown}");
    return record::error(loc, rhs, 1, message, false);
  }
  let target = AbstractType::Builtin(builtin.to_owned());
  if let Some((key, member, _)) = unaccepted(ctx, &target, operands, &[]) {
    let side = match (operands.len(), key) {
      (1, _) => "operand",
      (_, ArgKey::Positional(0)) => "left operand",
      _ => "right operand",
    };
    let message = format!(
      "operator is not defined for {shown}: the {side} may be `{}`",
      show(&member)
    );
    record::error(loc, rhs, 1, message, true);
  }
}

/// Reports a failed or doubtful call of `target`.
fn report_call(
  ctx: &EvalCtx,
  resolution: &CallResolution,
  target: &AbstractType,
  args: &[AbstractType],
  kwargs: &[(Sym, AbstractType)],
  loc: SourceLoc,
  width: u32,
) {
  if !record::on() {
    return;
  }
  if let Some(message) = &resolution.error {
    return record::error(loc, None, width, message.clone(), false);
  }
  if let Some((key, member, expected)) = unaccepted(ctx, target, args, kwargs) {
    let arg = match key {
      ArgKey::Positional(ix) => format!("argument {}", ix + 1),
      ArgKey::Keyword(name) => ctx
        .interned_symbols
        .with_resolved(name, |name| format!("argument `{name}`"))
        .unwrap_or_default(),
    };
    let message = match expected {
      Some(expected) => format!(
        "{arg} may be `{}`, but `{expected}` is expected",
        show(&member)
      ),
      None => format!(
        "{arg} may be `{}`, which no overload accepts",
        show(&member)
      ),
    };
    record::error(loc, None, width, message, true);
  }
}

/// `lhs -> rhs` lowers to `map(rhs, lhs)`, which is `warp` for a mesh.
pub fn infer_map_op_result_type(
  ctx: &EvalCtx,
  lhs_ty: &AbstractType,
  rhs_ty: &AbstractType,
) -> AbstractType {
  resolve_operator(ctx, "map", &[rhs_ty.clone(), lhs_ty.clone()]).return_ty
}

fn infer_binop(
  ctx: &EvalCtx,
  env: &mut TypeEnv,
  op: BinOp,
  lhs: &Expr,
  rhs: &Expr,
) -> AbstractType {
  if op == BinOp::Pipeline {
    return infer_pipeline(ctx, env, lhs, rhs);
  }
  let lhs_ty = infer_expr(ctx, env, lhs);
  let rhs_ty = infer_expr(ctx, env, rhs);
  let (name, operands) = match op {
    BinOp::Nullish => {
      return match lhs_ty {
        AbstractType::Unknown => AbstractType::Unknown,
        lhs_ty => merge_types(&lhs_ty.without_prims(ArgType::Nil.as_bitflags()), &rhs_ty),
      }
    }
    BinOp::Map => ("map", [rhs_ty, lhs_ty]),
    _ => match op.get_builtin_fn_name() {
      Some(name) => (name, [lhs_ty, rhs_ty]),
      None => return AbstractType::Unknown,
    },
  };
  let target = AbstractType::Builtin(name.to_owned());
  let resolution = record::at(lhs.loc(), &target, || {
    resolve_operator(ctx, name, &operands)
  });
  if op == BinOp::Map {
    record::seal(&resolution, |key| {
      (*key == ArgKey::Positional(0)).then_some(rhs)
    });
    report_call(ctx, &resolution, &target, &operands, &[], lhs.loc(), 1);
  } else {
    report_operator(
      ctx,
      &resolution,
      name,
      &operands,
      lhs.loc(),
      Some(rhs.loc()),
    );
  }
  resolution.return_ty
}

fn name_width(ctx: &EvalCtx, call: &FunctionCall) -> u32 {
  match &call.target {
    FunctionCallTarget::Name(name) => ctx
      .interned_symbols
      .with_resolved(*name, |name| name.len() as u32)
      .unwrap_or(1),
    FunctionCallTarget::Literal(_) => 1,
  }
}

fn infer_pipeline(ctx: &EvalCtx, env: &mut TypeEnv, lhs: &Expr, rhs: &Expr) -> AbstractType {
  let lhs_ty = infer_expr(ctx, env, lhs);
  let rhs_ty = infer_expr(ctx, env, rhs);
  let call = match rhs {
    Expr::Call { call, .. } => Some(call),
    _ => None,
  };
  // the written call has already reported its own failure
  let failed = call.is_some() && matches!(rhs_ty, AbstractType::Unknown);
  let resolution = record::at(rhs.loc(), &rhs_ty, || {
    resolve_pipeline(ctx, &lhs_ty, &rhs_ty)
  });
  if let (Some(call), AbstractType::PartiallyApplied(_)) = (call, &rhs_ty) {
    record::seal(&resolution, |key| call_arg(call, key));
    record::call(call, resolution.matched_signature);
  }
  if rhs_ty.is_callable() && !failed {
    let width = call.map_or(1, |call| name_width(ctx, call));
    let args = std::slice::from_ref(&lhs_ty);
    report_call(ctx, &resolution, &rhs_ty, args, &[], rhs.loc(), width);
  } else if let (Some(message), false) = (&resolution.error, failed) {
    record::error(rhs.loc(), None, 1, message.clone(), false);
  }
  resolution.return_ty
}

fn call_arg<'a>(call: &'a FunctionCall, key: &ArgKey) -> Option<&'a Expr> {
  match key {
    ArgKey::Positional(ix) => call.args.get(*ix),
    ArgKey::Keyword(name) => call
      .kwargs
      .iter()
      .find(|(key, _)| *key == name)
      .map(|(_, expr)| expr),
  }
}

fn infer_call_expr(
  ctx: &EvalCtx,
  env: &mut TypeEnv,
  call: &FunctionCall,
  loc: SourceLoc,
) -> AbstractType {
  let args: Vec<_> = call
    .args
    .iter()
    .map(|arg| infer_expr(ctx, env, arg))
    .collect();
  let kwargs: Vec<_> = call
    .kwargs
    .iter()
    .map(|(name, expr)| (*name, infer_expr(ctx, env, expr)))
    .collect();
  let target = match &call.target {
    FunctionCallTarget::Name(name) => env
      .lookup(*name)
      .or_else(|| builtin_type(ctx, *name))
      .unwrap_or(AbstractType::Unknown),
    FunctionCallTarget::Literal(callable) => literal_callable_type(ctx, callable),
  };
  let resolution = record::at(loc, &target, || resolve_call(ctx, &target, &args, &kwargs));
  record::seal(&resolution, |key| call_arg(call, key));
  record::call(call, resolution.matched_signature);
  report_call(
    ctx,
    &resolution,
    &target,
    &args,
    &kwargs,
    loc,
    name_width(ctx, call),
  );
  resolution.return_ty
}

fn param_bindings<'a>(
  params: &'a [ClosureArg],
  tys: impl IntoIterator<Item = AbstractType> + 'a,
) -> impl Iterator<Item = (Sym, AbstractType)> + 'a {
  params.iter().zip(tys).flat_map(|(param, ty)| {
    let ty = match param.ident {
      DestructurePattern::Ident(..) => ty,
      _ => AbstractType::Unknown,
    };
    param.ident.iter_idents().map(move |sym| (sym, ty.clone()))
  })
}

/// The type of a value held under `hint`.  A hint with type variables is not checked in
/// full at runtime, so there the value's own type stands when it has one.
pub fn hinted(hint: Option<&TypeHint>, inferred: AbstractType) -> AbstractType {
  match hint {
    Some(hint) if !hint.ty.has_vars() || matches!(inferred, AbstractType::Unknown) => {
      hint.trusted()
    }
    _ => inferred,
  }
}

fn infer_closure(
  ctx: &EvalCtx,
  env: &mut TypeEnv,
  params: &Rc<Vec<ClosureArg>>,
  body: &Rc<ClosureBody>,
  return_type_hint: &Option<TypeHint>,
  loc: SourceLoc,
) -> AbstractType {
  // The resolver binds defaults in the captured environment, before parameters enter scope.
  for param in params.iter() {
    if let Some(default) = &param.default_val {
      infer_expr(ctx, env, default);
    }
  }

  if is_deferred(params) {
    let mut captured: Vec<(Sym, AbstractType)> = Vec::new();
    let mut capture = |name: Sym| {
      if captured.iter().all(|(seen, _)| *seen != name) {
        captured.extend(env.lookup(name).map(|ty| (name, ty)));
      }
    };
    for stmt in &body.0 {
      stmt.traverse_exprs(&mut |expr| match expr {
        Expr::Ident { name, .. } => capture(*name),
        Expr::Call { call, .. } => {
          if let FunctionCallTarget::Name(name) = &call.target {
            capture(*name)
          }
        }
        _ => {}
      });
    }
    let type_vars = env.type_vars.clone();
    return closure_scheme(
      ctx,
      params,
      body,
      return_type_hint.clone(),
      captured,
      type_vars,
      loc,
    );
  }

  let callable_params: Vec<CallableParam> = params
    .iter()
    .map(|param| callable_param(ctx, param))
    .collect();
  env.push_scope();
  for (param, callable) in params.iter().zip(&callable_params) {
    record::param(param, &callable.ty);
  }
  let tys = callable_params.iter().map(|param| param.ty.clone());
  for (sym, ty) in param_bindings(params, tys) {
    env.define(sym, ty);
  }
  let return_type = infer_body(ctx, env, body, return_type_hint.as_ref(), loc);
  env.pop_scope();

  AbstractType::Callable(CallableType {
    params: callable_params,
    return_type: Box::new(return_type),
  })
}

/// The return type of a closure body: every exit merged, each held to the declared type.
fn infer_body(
  ctx: &EvalCtx,
  env: &mut TypeEnv,
  body: &ClosureBody,
  declared: Option<&TypeHint>,
  closure_loc: SourceLoc,
) -> AbstractType {
  env.returns.push(Vec::new());
  env.breaks.push(None);
  let (result, unreachable) = infer_statement_list(ctx, env, &body.0);
  env.breaks.pop();
  let mut exits = env.returns.pop().unwrap();
  if !unreachable {
    let loc = match body.0.last() {
      Some(Statement::Expr(expr)) => expr.loc(),
      _ => closure_loc,
    };
    exits.push((result, loc));
  }
  let mut ty = AbstractType::NEVER;
  for (exit, loc) in &exits {
    ty = merge_types(&ty, exit);
    if let Some((declared, bad)) = declared.and_then(|hint| Some((hint, hint.ty.rejects(exit)?))) {
      let strict = bad != *exit;
      let found = if strict { "may be" } else { "has type" };
      let message = format!(
        "return type mismatch: expected `{}` but value {found} `{}`",
        declared.expr,
        show(&bad)
      );
      record::error(*loc, None, 1, message, strict);
    }
  }
  if exits.is_empty() {
    ty = AbstractType::Unknown;
  }
  hinted(declared, ty)
}

thread_local! {
  static INSTANTIATION_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// Closures calling closures re-infer each body per call; past this nesting the answer is
/// `Unknown` rather than more work.
const MAX_INSTANTIATION_DEPTH: u32 = 24;

/// The return type of a deferred closure for one call.  `supplied` has the argument type
/// given for each parameter, `None` where its default is used.  Type variables in the hints
/// bind across the arguments like a builtin signature's.
pub fn call_scheme(
  ctx: &EvalCtx,
  scheme: &ClosureScheme,
  supplied: Vec<Option<AbstractType>>,
) -> Result<AbstractType, String> {
  let hint = |param: &ClosureArg| param.type_hint.as_ref().map(|hint| hint.ty.clone());
  let hints: Vec<Option<AbstractType>> = scheme.params.iter().map(hint).collect();
  let var_end = hints.iter().flatten().map(AbstractType::var_end).max();
  let mut vars = scheme.type_vars.clone();
  if let Some(var_end @ 1..) = var_end {
    vars.resize(vars.len().max(var_end), None);
    let open: Vec<_> = hints
      .iter()
      .map(|hint| hint.clone().unwrap_or(AbstractType::Unknown))
      .collect();
    let bound: Vec<_> = supplied
      .iter()
      .enumerate()
      .filter_map(|(ix, arg)| Some((ix, ArgKey::Positional(ix), arg.as_ref()?)))
      .collect();
    vars = solve_vars(ctx, &open, vars, &bound, &mut Vec::new())
      .map_err(|()| "argument types do not fit the closure's type parameters".to_owned())?;
    let bounds = scheme
      .params
      .iter()
      .filter_map(|param| param.type_hint.as_ref())
      .flat_map(|hint| &hint.bounds);
    for (var, bound) in bounds {
      match &vars[*var as usize] {
        Some(solved)
          if !matches!(solved, AbstractType::Unknown)
            && solved.possible_type_flags() & bound.possible_type_flags() == 0 =>
        {
          let show = |ty: &AbstractType| ty.display_str().unwrap_or_else(|| "?".to_owned());
          return Err(format!(
            "type parameter bound not met: expected {}, found {}",
            show(bound),
            show(solved)
          ));
        }
        _ => {}
      }
    }
  }
  // a type variable is not checked at runtime, so such a parameter is typed by its argument
  let params = hints
    .into_iter()
    .zip(supplied)
    .map(|(hint, arg)| match (hint, arg) {
      (None, arg) => arg.unwrap_or(AbstractType::Unknown),
      (Some(hint), Some(arg))
        if hint.has_vars() && !matches!(arg, AbstractType::Unknown)
          || matches!(hint, AbstractType::Unknown) =>
      {
        arg
      }
      (Some(hint), _) => hint.erased(),
    })
    .collect();
  Ok(instantiate(ctx, scheme, params, vars))
}

/// The return type of a deferred closure's body with `params` as its parameter types.
pub fn instantiate(
  ctx: &EvalCtx,
  scheme: &ClosureScheme,
  params: Vec<AbstractType>,
  type_vars: Vec<Option<AbstractType>>,
) -> AbstractType {
  let declared = scheme.return_type_hint.as_ref();
  // the body's own types are only wanted when they are being recorded
  if let Some(declared) = declared.filter(|declared| !declared.ty.has_vars() && !record::on()) {
    return declared.trusted();
  }
  let memo = scheme.memo.borrow();
  if let Some((.., ret)) = memo
    .iter()
    .find(|(key, vars, _)| *key == params && *vars == type_vars)
  {
    return ret.clone();
  }
  drop(memo);
  let depth = INSTANTIATION_DEPTH.get();
  if depth >= MAX_INSTANTIATION_DEPTH || scheme.active.replace(true) {
    return AbstractType::Unknown;
  }
  INSTANTIATION_DEPTH.set(depth + 1);
  let mut env = TypeEnv::new(ctx);
  env.type_vars = type_vars.clone();
  for (name, ty) in &scheme.captured {
    env.define(*name, ty.clone());
  }
  env.push_scope();
  for (sym, ty) in param_bindings(&scheme.params, params.iter().cloned()) {
    env.define(sym, ty);
  }
  for (param, ty) in scheme.params.iter().zip(&params) {
    record::param(param, ty);
  }
  let ret = record::in_body(&params, || {
    infer_body(ctx, &mut env, &scheme.body, declared, scheme.loc)
  });
  INSTANTIATION_DEPTH.set(depth);
  scheme.active.set(false);
  scheme
    .memo
    .borrow_mut()
    .push((params, type_vars, ret.clone()));
  ret
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::ast::TopLevelStatement;
  use crate::parse_program_src;

  /// Inference runs on desugared trees only (the pass is the first step of `optimize_ast`),
  /// so exercise it the way production does.
  fn infer_first_rhs(src: &str) -> AbstractType {
    let ctx = EvalCtx::default();
    let mut ast = parse_program_src(&ctx, src).unwrap();
    crate::desugar::desugar_exits(&ctx, &mut ast).unwrap();
    let TopLevelStatement::Statement(Statement::Assignment { expr, .. }) = &ast.statements[0]
    else {
      panic!("expected assignment statement");
    };
    let mut env = TypeEnv::new(&ctx);
    infer_expr(&ctx, &mut env, expr)
  }

  /// Display of the type bound by the program's last assignment.
  fn last_binding(src: &str) -> String {
    let ctx = EvalCtx::default();
    let mut ast = parse_program_src(&ctx, src).unwrap();
    crate::desugar::desugar_exits(&ctx, &mut ast).unwrap();
    let mut env = TypeEnv::new(&ctx);
    let mut last = None;
    for stmt in &ast.statements {
      let TopLevelStatement::Statement(stmt) = stmt else {
        panic!("expected statement");
      };
      infer_statement(&ctx, &mut env, stmt);
      if let Statement::Assignment { name, .. } = stmt {
        last = env.lookup(*name);
      }
    }
    last
      .unwrap()
      .display_str()
      .unwrap_or_else(|| "?".to_owned())
  }

  #[test]
  fn closures_take_their_parameter_types_from_the_call() {
    for (src, expected) in [
      (
        "m = 0.. -> |i| srandv(i, v3(-15, -15, -20), v3(20, 15, 15))",
        "seq<vec3>",
      ),
      ("m = map(|i| i * 2, 0..10)", "seq<int>"),
      (
        "m = [1, 2, 3] | map(|x| x * 0.5) | filter(|x| x > 1) | take(2)",
        "seq<float>",
      ),
      ("apply = |f, x| f(x)\nr = apply(|i| i + 1, 3)", "int"),
      ("mk = |a| |b| a + b\ng = mk(1)\nr = g(2.5)", "float"),
      ("k = 2.5\nf = |x| x * k\nr = f(2)", "float"),
      ("xs = [1, 'a', *[v2(0)]]", "seq<int | vec2 | str>"),
      ("r = fold(0, |acc, x| acc + x * 0.5, [1, 2, 3])", "num"),
      (
        "r = fold_while(0, |acc, x| if x > 2 { nil } else { acc + x * 0.5 }, 0..10)",
        "num",
      ),
      ("r = fold_while(1, |acc, x| nil, 0..10)", "int"),
      ("r = [1., 2.] | reduce(|a, b| a + b)", "float"),
      ("r = [1, 2] | reduce(add)", "int"),
      (
        "xs = 0..3 -> |i| [i, i * 0.5]\nr = (xs | collect)[1][0]",
        "num",
      ),
      ("r = join([box(1), box(2)])", "mesh"),
      (
        "r = scan(0, |acc, x, i| acc + x * 0.5, [1, 2, 3])",
        "seq<float>",
      ),
      ("r = flatten([vec2(1, 2), [vec2(3, 4)]])", "seq<vec2>"),
      ("r = first([vec3(1, 2, 3)])", "vec3 | nil"),
      ("r = sort([3, 1, 2], by=|x, i| -x)", "seq<int>"),
      ("r = min([v2(1, 2), v2(0, 5)], by=|v| v.y)", "vec2 | nil"),
      (
        "r = subpaths(circle(vec2(0, 0), 1)) | map(|p| p(0.25))",
        "seq<vec2>",
      ),
      ("r = verts(box(1)) -> |v| v.x", "seq<float>"),
      ("r = pos(3)", "int"),
      ("p = (0..3 -> |i| circle(v2(i, 0), 1)) | join", "path"),
      ("r = [box(1), box(2)] | reduce(union)", "mesh"),
      ("r = [circle(v2(0), 1), circle(v2(1), 1)] | union", "path"),
      ("r = box(1) -> |v, n| v + n", "mesh"),
      ("f = |n| if n == 0 { 0 } else { f(n - 1) }\nr = f(3)", "?"),
    ] {
      assert_eq!(last_binding(src), expected, "{src}");
    }
  }

  #[test]
  fn hints_type_what_they_say() {
    for (src, expected) in [
      ("xs: seq<int> = []\nr = xs -> |x| x * 2", "seq<int>"),
      (
        "f = |cb: <|int|: float>, n: int| cb(n)\nr = f(|x| x * 0.5, 2)",
        "float",
      ),
      (
        "type Pt = vec2 | vec3\nf = |p: Pt| p\nr = f(v2(1))",
        "vec2 | vec3",
      ),
      (
        "first_of = <T>|xs: seq<T>|: T xs[0]\nr = first_of([v3(1)])",
        "vec3",
      ),
      (
        "apply = <T, U>|f: <|T|: U>, xs: seq<T>|: seq<U> xs -> f\nr = apply(|x| x * 0.5, [1, 2])",
        "seq<float>",
      ),
      (
        "type Cb<T> = |T|: T\ng = <T>|f: Cb<T>, x: T| f(x)\nr = g(|x| x * 2, 4)",
        "int",
      ),
      // the body is inferred per call with `T` replaced, not checked against an abstract `T`
      ("inc = <T>|x: T| x + 1\nr = inc(2.5)", "float"),
      (
        "outer = <T>|x: T| {\n  inner = |ys: seq<T>| ys[0]\n  inner([x])\n}\nr = outer('a')",
        "str",
      ),
      ("f = <T: num>|x: T| x\nr = f('a')", "?"),
      (
        "f = <T>|a: T, g: <|T|: int>| g(a)\nr = f(1, |x: str| 3)",
        "?",
      ),
    ] {
      assert_eq!(last_binding(src), expected, "{src}");
    }
    for (src, expected) in [
      ("xs: seq<int> = []\nr = xs[0]", "int"),
      ("x: int | str = 3\nr = x", "int | str"),
      // type variables are not checked at runtime, so nothing is taken from them
      ("f = <T>|x: T|: T get_in({a: 1}, x)\nr = f(2)", "?"),
      (
        "f = <T>|x: T, cb: <|T|: T>| cb(x)\ng = |h| f(1, h)\nr = g(|x| 'a')",
        "str",
      ),
      (
        "f = <T>|x: T, cb: <|T|: T>| cb(x)\nr = f(1, get_in({}, 'k'))",
        "?",
      ),
    ] {
      assert_eq!(last_binding(src), expected, "{src}");
    }
  }

  #[test]
  fn small_math_helpers_have_exact_types() {
    for (src, expected) in [
      ("r = distance(1, 2.5)", "float"),
      ("r = v3(1) % v3(2)", "vec3"),
      ("r = mod(v2(1), 2)", "vec2"),
      ("r = float(1 > 2)", "float"),
      ("r = v4(1) == v4(2)", "bool"),
      ("r = v2(1) != v2(2)", "bool"),
      ("r = gfract(-0.25)", "float"),
      ("r = fract_floor(v3(1.5))", "vec3"),
      ("r = gmod(v4(1), 2)", "vec4"),
      ("r = mod_floor(-1, 3)", "float"),
      ("r = step(0.5, v2(1))", "vec2"),
      ("r = step(0.5, 1)", "float"),
      ("r = smoothstep(0, v3(1), v3(0.5))", "vec3"),
      ("r = mix(v2(0.5), v2(0), v2(1))", "vec2"),
      (
        "r = v4(1, v3(1)) + vec4(1, v2(1), 2) + v4(v2(1), 1, 2) + vec4(1, 2, v2(1))",
        "vec4",
      ),
      ("r = voronoi(v2(1), 8.)", "vec4"),
    ] {
      assert_eq!(last_binding(src), expected, "{src}");
    }
  }

  #[test]
  fn block_types_merge_break_exits() {
    let shown = |src| infer_first_rhs(src).display_str();
    // Break through a transparent branch merges with the fall-through type.
    assert_eq!(
      shown("v = {\n  if 1 > 0 { break 1 }\n  2.5\n}").as_deref(),
      Some("num")
    );

    // Tail break IS the block's value.
    assert_eq!(shown("v = { break 'done' }").as_deref(), Some("str"));

    // Closure bodies are a break barrier: a break inside a nested closure's own block cannot
    // reach the outer block. (A break with no block inside the closure is a static error —
    // see `desugar::tests::rejects_exits_in_operands`.)
    assert_eq!(
      shown("v = {\n  f = |x| { { if x { break 1.5 }\n  2 } }\n  9\n}").as_deref(),
      Some("int")
    );

    // A reachable-Unknown fall-through absorbs break exits — it must NOT be narrowed to
    // the break type (only an unreachable fall-through takes its type from the exits).
    assert_eq!(
      shown("f = |g, c| {\n  v = {\n    if c { break 1 }\n    g(0)\n  }\n  v\n}").as_deref(),
      Some("|g, c|: ?")
    );
  }
}

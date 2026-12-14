//! Extraction of "guard" (switching) functions from closures: the scalar expressions whose zero
//! sets mark C¹ discontinuities in the closure's output — `abs`/`min`/`max`/`clamp` arguments and
//! conditional comparison boundaries.  `embed_path`'s crease-aware refinement (design doc §12)
//! root-finds guard sign changes to place Steiner points exactly on creases.
//!
//! Unlike autodiff this is not a transform: the synthesized closure reuses the original's
//! statements and captured scope verbatim and just returns the lifted guard subexpressions as an
//! array, so there are no type requirements and no capture inlining.  Anything that can't be
//! lifted is skipped — a missed guard degrades to plain a-posteriori refinement, never worse.
//! Guards are lifted to the top level of the body, so a candidate is kept only when its free
//! identifiers all resolve there (params, prior top-level assignments, captures, builtins); the
//! rare block-local shadow slips through as a constant-valued (hence inert) guard.

use std::rc::Rc;

use fxhash::{FxHashMap, FxHashSet};

use crate::{
  ast::{
    ArrayLiteralElem, BinOp, ClosureBody, Expr, FunctionCall, FunctionCallTarget, MapLiteralEntry,
    SourceLoc, Statement, VarRes,
  },
  builtins::{fn_defs::get_builtin_fn_sig_entry_ix, FUNCTION_ALIASES},
  Closure, EvalCtx, Scope, Sym, Value,
};

pub(crate) const MAX_GUARDS: usize = 16;

/// Which construct a guard was lifted from, so a region split can pin it to one branch.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum SiteKind {
  Abs,
  Min,
  Max,
  ClampLo,
  ClampHi,
  Cmp(BinOp),
  /// Compound condition folded into one switching function: holds iff the guard is positive.
  Cond,
  Floor,
  Ceil,
  Fract,
  Round,
}

impl SiteKind {
  pub fn is_step(self) -> bool {
    matches!(self, Self::Floor | Self::Ceil | Self::Fract | Self::Round)
  }
}

/// `ord` numbers `Call`/`Conditional` nodes in visit pre-order; [`specialise`] walks the same
/// order.  `stmt` is the top-level statement the construct sits in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GuardSite {
  pub ord: usize,
  pub kind: SiteKind,
  pub stmt: usize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Pin {
  Arg(usize),
  NegArg(usize),
  /// The arm a conditional takes: 0 = `then`, then the else-ifs in order, then `else`.
  Arm(usize),
  Const(f32),
  /// `arg − k`
  ArgMinus(f32),
}

fn lit(v: f32, loc: SourceLoc) -> Expr {
  Expr::Literal {
    value: Value::Float(v),
    loc,
  }
}

fn sub(lhs: Expr, rhs: Expr, loc: SourceLoc) -> Expr {
  Expr::BinOp {
    op: BinOp::Sub,
    lhs: Box::new(lhs),
    rhs: Box::new(rhs),
    pre_resolved_def_ix: None,
    loc,
  }
}

fn call(ctx: &EvalCtx, name: &str, args: Vec<Expr>, loc: SourceLoc) -> Expr {
  Expr::Call {
    call: FunctionCall {
      target_res: VarRes::Unresolved,
      target: FunctionCallTarget::Name(ctx.interned_symbols.intern(name)),
      args,
      kwargs: FxHashMap::default(),
    },
    loc,
  }
}

/// `trig(π·arg)`: a single evaluable guard whose sign flips at every threshold of a step-lattice
/// builtin — `sin` vanishes at all integers of `arg` (floor/ceil/fract), `cos` at all
/// half-integers (round).
fn lattice_guard(ctx: &EvalCtx, trig: &str, arg: Expr, loc: SourceLoc) -> Expr {
  let scaled = Expr::BinOp {
    op: BinOp::Mul,
    lhs: Box::new(lit(std::f32::consts::PI, loc)),
    rhs: Box::new(arg),
    pre_resolved_def_ix: None,
    loc,
  };
  call(ctx, trig, vec![scaled], loc)
}

/// A function positive exactly where `cond` holds (up to the zero set's boundary convention).
fn switch_fn(ctx: &EvalCtx, cond: &Expr) -> Option<Expr> {
  match cond {
    Expr::BinOp {
      op, lhs, rhs, loc, ..
    } => match op {
      BinOp::Gt | BinOp::Gte => Some(sub((**lhs).clone(), (**rhs).clone(), *loc)),
      BinOp::Lt | BinOp::Lte => Some(sub((**rhs).clone(), (**lhs).clone(), *loc)),
      BinOp::And | BinOp::Or => {
        let f = if *op == BinOp::And { "min" } else { "max" };
        Some(call(
          ctx,
          f,
          vec![switch_fn(ctx, lhs)?, switch_fn(ctx, rhs)?],
          *loc,
        ))
      }
      _ => None,
    },
    Expr::PrefixOp {
      op: crate::ast::PrefixOp::Not,
      expr,
      loc,
    } => Some(Expr::PrefixOp {
      op: crate::ast::PrefixOp::Neg,
      expr: Box::new(switch_fn(ctx, expr)?),
      loc: *loc,
    }),
    _ => None,
  }
}

struct GuardCtx<'a> {
  ctx: &'a EvalCtx,
  captures: Rc<Scope>,
  bindable: FxHashSet<Sym>,
  guards: Vec<Expr>,
  /// Per guard, the step builtin's argument for lattice sites, else the guard itself.
  raw: Vec<Expr>,
  sites: Vec<GuardSite>,
  stmt: usize,
  ord: usize,
  opaque_calls: bool,
  /// User closures called through a literal target.
  callees: Vec<Rc<crate::Callable>>,
  /// Per conditional with an `else`: (ord, statement, the conditional with its arms replaced by
  /// their index).
  arms: Vec<(usize, usize, Expr)>,
}

impl GuardCtx<'_> {
  fn resolves(&self, sym: Sym) -> bool {
    self.bindable.contains(&sym)
      || self.captures.get(sym).is_some()
      || self.ctx.with_resolved_sym(sym, |s| {
        get_builtin_fn_sig_entry_ix(s).is_some() || FUNCTION_ALIASES.contains_key(s)
      })
  }

  /// A candidate guard is liftable iff every free identifier resolves at the body's top level and
  /// it contains no closure literal (whose params would escape).
  fn liftable(&self, e: &Expr) -> bool {
    match e {
      Expr::Ident { name, .. } => self.resolves(*name),
      Expr::Literal { .. } => true,
      Expr::Closure { .. } => false,
      Expr::BinOp { lhs, rhs, .. } => self.liftable(lhs) && self.liftable(rhs),
      Expr::PrefixOp { expr, .. } => self.liftable(expr),
      Expr::Range { start, end, .. } => {
        self.liftable(start) && end.as_deref().map(|e| self.liftable(e)).unwrap_or(true)
      }
      Expr::StaticFieldAccess { lhs, .. } => self.liftable(lhs),
      Expr::FieldAccess {
        lhs, field, field2, ..
      } => {
        self.liftable(lhs)
          && self.liftable(field)
          && field2.as_ref().map(|f2| self.liftable(f2)).unwrap_or(true)
      }
      Expr::Call { call, .. } => {
        let target_ok = match &call.target {
          FunctionCallTarget::Name(sym) => self.resolves(*sym),
          FunctionCallTarget::Literal(_) => true,
        };
        target_ok
          && call.args.iter().all(|a| self.liftable(a))
          && call.kwargs.values().all(|a| self.liftable(a))
      }
      Expr::ArrayLiteral { elements, .. } => elements.iter().all(|e| self.liftable(&e.expr)),
      Expr::MapLiteral { entries, .. } => entries.iter().all(|e| match e {
        MapLiteralEntry::KeyValue { value, .. } => self.liftable(value),
        MapLiteralEntry::Computed { key, value } => self.liftable(key) && self.liftable(value),
        MapLiteralEntry::Splat { expr } => self.liftable(expr),
      }),
      Expr::Conditional {
        cond,
        then,
        else_if_exprs,
        else_expr,
        ..
      } => {
        self.liftable(cond)
          && self.liftable(then)
          && else_if_exprs
            .iter()
            .all(|(c, e)| self.liftable(c) && self.liftable(e))
          && else_expr
            .as_deref()
            .map(|e| self.liftable(e))
            .unwrap_or(true)
      }
      // Blocks bind locals; lifting one out of context is not worth reasoning about.
      Expr::Block { .. } => false,
    }
  }

  fn push_guard(&mut self, e: Expr, ord: usize, kind: SiteKind) {
    self.push_guard_raw(e, None, ord, kind)
  }

  fn push_guard_raw(&mut self, e: Expr, raw: Option<Expr>, ord: usize, kind: SiteKind) {
    if self.guards.len() < MAX_GUARDS && self.liftable(&e) {
      self.raw.push(raw.unwrap_or_else(|| e.clone()));
      self.guards.push(e);
      self.sites.push(GuardSite {
        ord,
        kind,
        stmt: self.stmt,
      });
    }
  }

  /// Guards hiding in a boolean condition: a comparison contributes `lhs − rhs`, a compound of
  /// comparisons one [`switch_fn`]; anything else falls back to one guard per comparison.
  fn collect_cond_guards(&mut self, cond: &Expr, ord: usize) {
    if let Expr::BinOp {
      op: op @ (BinOp::Gt | BinOp::Gte | BinOp::Lt | BinOp::Lte),
      lhs,
      rhs,
      loc,
      ..
    } = cond
    {
      return self.push_guard(
        sub((**lhs).clone(), (**rhs).clone(), *loc),
        ord,
        SiteKind::Cmp(*op),
      );
    }
    if let Some(g) = switch_fn(self.ctx, cond) {
      return self.push_guard(g, ord, SiteKind::Cond);
    }
    match cond {
      Expr::BinOp { op, lhs, rhs, .. } => match op {
        BinOp::And | BinOp::Or => {
          self.collect_cond_guards(lhs, ord);
          self.collect_cond_guards(rhs, ord);
        }
        _ => (),
      },
      Expr::PrefixOp { expr, .. } => self.collect_cond_guards(expr, ord),
      _ => (),
    }
  }

  fn collect_call_guards(
    &mut self,
    target: &FunctionCallTarget,
    args: &[Expr],
    loc: SourceLoc,
    ord: usize,
  ) {
    let canonical = match target {
      FunctionCallTarget::Name(sym) => {
        if self.bindable.contains(sym) || self.captures.get(*sym).is_some() {
          return; // shadowed / user callable: args were already visited, nothing to lift here
        }
        match self.ctx.with_resolved_sym(*sym, |s| {
          if get_builtin_fn_sig_entry_ix(s).is_some() {
            Some(s.to_owned())
          } else {
            FUNCTION_ALIASES.get(s).map(|a| a.to_string())
          }
        }) {
          Some(name) => name,
          None => return,
        }
      }
      FunctionCallTarget::Literal(callable) => match &**callable {
        crate::Callable::Builtin { fn_entry_ix, .. } => crate::builtins::fn_defs::fn_sigs().entries
          [*fn_entry_ix]
          .0
          .to_owned(),
        _ => return,
      },
    };
    match (canonical.as_str(), args.len()) {
      ("abs", 1) => self.push_guard(args[0].clone(), ord, SiteKind::Abs),
      ("min" | "max", 2) => {
        let kind = if canonical == "min" {
          SiteKind::Min
        } else {
          SiteKind::Max
        };
        self.push_guard(sub(args[0].clone(), args[1].clone(), loc), ord, kind)
      }
      // clamp(lo, hi, x): kinks where x crosses either edge
      ("clamp", 3) => {
        self.push_guard(
          sub(args[2].clone(), args[0].clone(), loc),
          ord,
          SiteKind::ClampLo,
        );
        self.push_guard(
          sub(args[2].clone(), args[1].clone(), loc),
          ord,
          SiteKind::ClampHi,
        );
      }
      // Step lattices: discontinuous at every integer (or half-integer for round) of the arg.
      // Note the *value* generally jumps there — alignment bounds and cleans up the jump line but
      // convergence still stalls unless the composite is continuous (e.g. `abs(fract(x) − 0.5)`).
      ("floor" | "ceil" | "fract" | "round", 1) => {
        let (trig, kind) = match canonical.as_str() {
          "floor" => ("sin", SiteKind::Floor),
          "ceil" => ("sin", SiteKind::Ceil),
          "fract" => ("sin", SiteKind::Fract),
          _ => ("cos", SiteKind::Round),
        };
        let g = lattice_guard(self.ctx, trig, args[0].clone(), loc);
        self.push_guard_raw(g, Some(args[0].clone()), ord, kind);
      }
      _ => (),
    }
  }

  /// Calls whose purity can't be vouched for: user callables, nested closures, effectful or
  /// RNG builtins.
  fn opaque_call(&self, target: &FunctionCallTarget) -> bool {
    let effectful = |c: &crate::Callable| c.is_side_effectful() || c.is_rng_dependent();
    match target {
      FunctionCallTarget::Literal(c) => {
        !matches!(&**c, crate::Callable::Builtin { .. }) || effectful(c)
      }
      FunctionCallTarget::Name(sym) => {
        if self.bindable.contains(sym) {
          return true;
        }
        if let Some(v) = self.captures.get(*sym) {
          return !matches!(v, Value::Callable(_));
        }
        self.ctx.with_resolved_sym(*sym, |s| {
          let name = FUNCTION_ALIASES.get(s).copied().unwrap_or(s);
          get_builtin_fn_sig_entry_ix(name).is_none_or(|ix| {
            effectful(&crate::Callable::Builtin {
              fn_entry_ix: ix,
              fn_impl: crate::builtins::resolve_builtin_impl(name),
              pre_resolved_signature: None,
              sig_cache: Default::default(),
            })
          })
        })
      }
    }
  }

  fn next_ord(&mut self) -> usize {
    self.ord += 1;
    self.ord - 1
  }

  fn visit_call(&mut self, call: &FunctionCall, args: &[Expr], loc: SourceLoc) {
    let ord = self.next_ord();
    match &call.target {
      FunctionCallTarget::Literal(c) if matches!(**c, crate::Callable::Closure(_)) => {
        self.callees.push(Rc::clone(c))
      }
      target => self.opaque_calls |= self.opaque_call(target),
    }
    for a in call.args.iter().chain(call.kwargs.values()) {
      self.visit_expr(a);
    }
    self.collect_call_guards(&call.target, args, loc, ord);
  }

  fn visit_expr(&mut self, e: &Expr) {
    match e {
      Expr::BinOp {
        op: BinOp::Pipeline,
        lhs,
        rhs,
        ..
      } if matches!(**rhs, Expr::Call { .. }) => {
        let Expr::Call { call, loc } = &**rhs else {
          unreachable!()
        };
        self.visit_expr(lhs);
        self.visit_call(call, &piped_args(call, lhs), *loc);
      }
      Expr::BinOp { lhs, rhs, .. } => {
        self.visit_expr(lhs);
        self.visit_expr(rhs);
      }
      Expr::PrefixOp { expr, .. } => self.visit_expr(expr),
      Expr::Range { start, end, .. } => {
        self.visit_expr(start);
        if let Some(end) = end {
          self.visit_expr(end);
        }
      }
      Expr::StaticFieldAccess { lhs, .. } => self.visit_expr(lhs),
      Expr::FieldAccess {
        lhs, field, field2, ..
      } => {
        self.visit_expr(lhs);
        self.visit_expr(field);
        if let Some(f2) = field2 {
          self.visit_expr(f2);
        }
      }
      Expr::Call { call, loc } => self.visit_call(call, &call.args, *loc),
      Expr::Conditional {
        cond,
        then,
        else_if_exprs,
        else_expr,
        ..
      } => {
        let ord = self.next_ord();
        if else_expr.is_some() {
          let arm = |i: usize| Box::new(lit(i as f32, SourceLoc::default()));
          let selector = Expr::Conditional {
            cond: cond.clone(),
            then: arm(0),
            else_if_exprs: (else_if_exprs.iter().enumerate())
              .map(|(i, (c, _))| (c.clone(), *arm(i + 1)))
              .collect(),
            else_expr: Some(arm(else_if_exprs.len() + 1)),
            loc: SourceLoc::default(),
          };
          if self.liftable(&selector) {
            self.arms.push((ord, self.stmt, selector));
          }
        }
        self.collect_cond_guards(cond, ord);
        self.visit_expr(cond);
        self.visit_expr(then);
        for (c, e) in else_if_exprs {
          self.collect_cond_guards(c, ord);
          self.visit_expr(c);
          self.visit_expr(e);
        }
        if let Some(e) = else_expr {
          self.visit_expr(e);
        }
      }
      Expr::Block { statements, .. } => {
        for s in statements {
          self.visit_stmt(s, false);
        }
      }
      Expr::ArrayLiteral { elements, .. } => {
        for e in elements {
          self.visit_expr(&e.expr);
        }
      }
      Expr::MapLiteral { entries, .. } => {
        for entry in entries {
          match entry {
            MapLiteralEntry::KeyValue { value, .. } => self.visit_expr(value),
            MapLiteralEntry::Computed { key, value } => {
              self.visit_expr(key);
              self.visit_expr(value);
            }
            MapLiteralEntry::Splat { expr } => self.visit_expr(expr),
          }
        }
      }
      // Nested closures' bodies reference their own params; guards inside can't be lifted.
      Expr::Closure { .. } => self.opaque_calls = true,
      Expr::Ident { .. } | Expr::Literal { .. } => (),
    }
  }

  fn visit_stmt(&mut self, stmt: &Statement, top_level: bool) {
    match stmt {
      Statement::Assignment { name, expr, .. } => {
        self.visit_expr(expr);
        if top_level {
          self.bindable.insert(*name);
        }
      }
      Statement::DestructureAssignment { lhs, rhs, .. } => {
        self.visit_expr(rhs);
        if top_level {
          lhs.visit_idents(&mut |sym| {
            self.bindable.insert(sym);
          });
        }
      }
      Statement::Expr(e) => self.visit_expr(e),
      Statement::Return { .. } | Statement::Break { .. } => {
        unreachable!("exits are desugared in `optimize_ast`")
      }
    }
  }
}

/// Extracts the switching functions of `input` as a synthesized closure with the same params and
/// captured scope whose body re-runs the original top-level statements and returns all guards as
/// an array of scalars.  `None` when the closure has no liftable guards.
pub(crate) fn extract_guards(ctx: &EvalCtx, input: &Closure) -> Option<Closure> {
  extract_guard_sites(ctx, input).map(|g| g.closure)
}

pub(crate) struct Guards {
  pub closure: Closure,
  /// The construct each guard came from, aligned with the guard array.
  pub sites: Vec<GuardSite>,
  /// Same array with each step lattice's argument in place of its guard; `None` without lattices
  /// (or if it fails to build, which leaves the guards themselves unaffected).
  pub raw: Option<Closure>,
  /// Returns the arm taken by each conditional in `arm_ords`.
  pub arms: Option<Closure>,
  pub arm_ords: Vec<usize>,
}

fn scan<'a>(ctx: &'a EvalCtx, input: &Closure) -> GuardCtx<'a> {
  let mut gcx = GuardCtx {
    ctx,
    captures: input.captured_env_scope(),
    bindable: FxHashSet::default(),
    guards: Vec::new(),
    raw: Vec::new(),
    sites: Vec::new(),
    stmt: 0,
    ord: 0,
    opaque_calls: false,
    callees: Vec::new(),
    arms: Vec::new(),
  };
  for param in input.params.iter() {
    param.ident.visit_idents(&mut |sym| {
      gcx.bindable.insert(sym);
    });
  }
  for (i, stmt) in input.body.0.iter().enumerate() {
    gcx.stmt = i;
    gcx.visit_stmt(stmt, true);
  }
  gcx
}

/// Whether evaluating `input` could reach anything but pure builtins, directly or through the
/// closures it calls or captures.
pub(crate) fn has_opaque_calls(ctx: &EvalCtx, input: &Closure) -> bool {
  fn opaque(ctx: &EvalCtx, input: &Closure, depth: usize) -> bool {
    let gcx = scan(ctx, input);
    let captured = input.captures.iter().filter_map(|v| match v {
      Value::Callable(c) => Some(c),
      _ => None,
    });
    gcx.opaque_calls
      || gcx.callees.iter().chain(captured).any(|c| match &**c {
        crate::Callable::Closure(c) => depth == 0 || opaque(ctx, c, depth - 1),
        c @ crate::Callable::Builtin { .. } => c.is_side_effectful() || c.is_rng_dependent(),
        _ => true,
      })
  }
  opaque(ctx, input, 4)
}

pub(crate) fn extract_guard_sites(ctx: &EvalCtx, input: &Closure) -> Option<Guards> {
  let gcx = scan(ctx, input);
  if gcx.guards.is_empty() {
    return None;
  }
  let stmt_of: Vec<usize> = gcx.sites.iter().map(|s| s.stmt).collect();
  let raw = gcx
    .sites
    .iter()
    .any(|s| s.kind.is_step())
    .then(|| returning(ctx, input, gcx.raw, &stmt_of))
    .flatten();
  let arm_ords = gcx.arms.iter().map(|a| a.0).collect();
  let arm_stmts: Vec<usize> = gcx.arms.iter().map(|a| a.1).collect();
  let arms = (!arm_stmts.is_empty())
    .then(|| {
      let exprs = gcx.arms.into_iter().map(|a| a.2).collect();
      returning(ctx, input, exprs, &arm_stmts)
    })
    .flatten();
  Some(Guards {
    closure: returning(ctx, input, gcx.guards, &stmt_of)?,
    sites: gcx.sites,
    raw,
    arms,
    arm_ords,
  })
}

/// `input`'s body returning `exprs` as an array instead of its result.  Each is bound just before
/// the statement it was lifted from, so it reads the names its construct saw even when a later
/// statement rebinds them.  A trailing bare result expression is dropped (its value is unused).
fn returning(
  ctx: &EvalCtx,
  input: &Closure,
  exprs: Vec<Expr>,
  stmt_of: &[usize],
) -> Option<Closure> {
  let body = &input.body.0;
  let trailing = matches!(body.last(), Some(Statement::Expr(_)));
  let mut stmts = Vec::with_capacity(body.len() + exprs.len() + 1);
  let mut elements = Vec::with_capacity(exprs.len());
  let mut pending = exprs.into_iter().zip(stmt_of.iter().copied()).peekable();
  for (i, s) in body.iter().enumerate() {
    while let Some((expr, _)) = pending.next_if(|(_, si)| *si == i) {
      let name = ctx
        .interned_symbols
        .intern(&format!("__guard{}", elements.len()));
      let loc = SourceLoc::default();
      stmts.push(Statement::Assignment {
        name,
        name_loc: loc,
        expr,
        type_hint: None,
        slot: None,
      });
      elements.push(ArrayLiteralElem {
        expr: Expr::Ident {
          name,
          res: VarRes::Unresolved,
          loc,
        },
        splat: false,
      });
    }
    if !(trailing && i + 1 == body.len()) {
      stmts.push(s.clone());
    }
  }
  stmts.push(Statement::Expr(Expr::ArrayLiteral {
    elements,
    loc: SourceLoc::default(),
  }));
  synthesize(ctx, input, stmts)
}

/// `input` with each pinned construct (keyed by [`GuardSite::ord`]) replaced by the branch named,
/// plus which top-level statements can still reach its result.
pub(crate) fn specialise(
  ctx: &EvalCtx,
  input: &Closure,
  pins: &FxHashMap<usize, Pin>,
) -> Option<(Closure, Vec<bool>)> {
  let mut stmts = input.body.0.clone();
  let mut ord = 0;
  for s in &mut stmts {
    pin_stmt(s, &mut ord, pins);
  }
  let live = live_stmts(&stmts);
  Some((synthesize(ctx, input, stmts)?, live))
}

/// Backward liveness at statement granularity; reads inside nested blocks are over-approximated
/// as reads of the enclosing statement.
fn live_stmts(stmts: &[Statement]) -> Vec<bool> {
  let mut need: FxHashSet<Sym> = FxHashSet::default();
  let mut live = vec![false; stmts.len()];
  for (i, s) in stmts.iter().enumerate().rev() {
    live[i] = match s {
      Statement::Assignment { name, .. } => need.remove(name),
      Statement::DestructureAssignment { lhs, .. } => {
        let mut any = false;
        lhs.visit_idents(&mut |sym| any |= need.remove(&sym));
        any
      }
      Statement::Expr(_) => i + 1 == stmts.len(),
      Statement::Return { .. } | Statement::Break { .. } => {
        unreachable!("exits are desugared in `optimize_ast`")
      }
    };
    if live[i] {
      crate::tex_vectorize::walk_stmt_shallow(s, &mut |e| {
        if let Expr::Ident { name, .. } = e {
          need.insert(*name);
        }
      });
    }
  }
  live
}

fn pin_stmt(s: &mut Statement, ord: &mut usize, pins: &FxHashMap<usize, Pin>) {
  match s {
    Statement::Assignment { expr, .. } | Statement::Expr(expr) => pin_expr(expr, ord, pins),
    Statement::DestructureAssignment { rhs, .. } => pin_expr(rhs, ord, pins),
    Statement::Return { .. } | Statement::Break { .. } => {
      unreachable!("exits are desugared in `optimize_ast`")
    }
  }
}

/// `x | f(a, b)` calls `f(a, b, x)` (the pipeline appends to a partial application).
fn piped_args(call: &FunctionCall, lhs: &Expr) -> Vec<Expr> {
  call.args.iter().chain([lhs]).cloned().collect()
}

fn pin_call(
  call: &mut FunctionCall,
  piped: Option<&Expr>,
  loc: SourceLoc,
  ord: &mut usize,
  pins: &FxHashMap<usize, Pin>,
) -> Option<Expr> {
  let o = *ord;
  *ord += 1;
  for a in call.args.iter_mut().chain(call.kwargs.values_mut()) {
    pin_expr(a, ord, pins);
  }
  let pick = |i: usize| call.args.iter().chain(piped).nth(i).cloned();
  match pins.get(&o) {
    Some(Pin::Arg(i)) => pick(*i),
    Some(Pin::NegArg(i)) => pick(*i).map(|a| Expr::PrefixOp {
      op: crate::ast::PrefixOp::Neg,
      expr: Box::new(a),
      loc,
    }),
    Some(Pin::Const(k)) => Some(lit(*k, loc)),
    Some(Pin::ArgMinus(k)) => pick(0).map(|a| sub(a, lit(*k, loc), loc)),
    _ => None,
  }
}

/// Mirrors [`GuardCtx::visit_expr`]'s traversal so pre-order numbering agrees.
fn pin_expr(e: &mut Expr, ord: &mut usize, pins: &FxHashMap<usize, Pin>) {
  let mut walk = |e: &mut Expr| pin_expr(e, ord, pins);
  let replacement = match e {
    Expr::BinOp {
      op: BinOp::Pipeline,
      lhs,
      rhs,
      ..
    } if matches!(**rhs, Expr::Call { .. }) => {
      walk(lhs);
      let Expr::Call { call, loc } = &mut **rhs else {
        unreachable!()
      };
      pin_call(call, Some(lhs), *loc, ord, pins)
    }
    Expr::BinOp { lhs, rhs, .. } => {
      walk(lhs);
      walk(rhs);
      None
    }
    Expr::PrefixOp { expr, .. } => {
      walk(expr);
      None
    }
    Expr::Range { start, end, .. } => {
      walk(start);
      if let Some(end) = end {
        walk(end);
      }
      None
    }
    Expr::StaticFieldAccess { lhs, .. } => {
      walk(lhs);
      None
    }
    Expr::FieldAccess {
      lhs, field, field2, ..
    } => {
      walk(lhs);
      walk(field);
      if let Some(f2) = field2 {
        walk(f2);
      }
      None
    }
    Expr::Call { call, loc } => pin_call(call, None, *loc, ord, pins),
    Expr::Conditional {
      cond,
      then,
      else_if_exprs,
      else_expr,
      ..
    } => {
      let o = *ord;
      *ord += 1;
      pin_expr(cond, ord, pins);
      pin_expr(then, ord, pins);
      for (c, x) in else_if_exprs.iter_mut() {
        pin_expr(c, ord, pins);
        pin_expr(x, ord, pins);
      }
      if let Some(x) = else_expr {
        pin_expr(x, ord, pins);
      }
      match pins.get(&o) {
        Some(Pin::Arm(0)) => Some((**then).clone()),
        Some(Pin::Arm(i)) => {
          (else_if_exprs.get(i - 1).map(|a| a.1.clone())).or_else(|| else_expr.as_deref().cloned())
        }
        _ => None,
      }
    }
    Expr::Block { statements, .. } => {
      for s in statements {
        pin_stmt(s, ord, pins);
      }
      None
    }
    Expr::ArrayLiteral { elements, .. } => {
      for el in elements {
        walk(&mut el.expr);
      }
      None
    }
    Expr::MapLiteral { entries, .. } => {
      for entry in entries {
        match entry {
          MapLiteralEntry::KeyValue { value, .. } => walk(value),
          MapLiteralEntry::Computed { key, value } => {
            walk(key);
            walk(value);
          }
          MapLiteralEntry::Splat { expr } => walk(expr),
        }
      }
      None
    }
    Expr::Closure { .. } | Expr::Ident { .. } | Expr::Literal { .. } => None,
  };
  if let Some(r) = replacement {
    *e = r;
  }
}

fn synthesize(ctx: &EvalCtx, input: &Closure, mut stmts: Vec<Statement>) -> Option<Closure> {
  let captured = input.captured_env_scope();
  // Resolves builtin call targets to literals (synthesized calls like the lattice guards' `sin`
  // would otherwise not resolve at eval) and const-folds, same as autodiff.
  let captured_consts = captured.own_bindings();
  crate::optimizer::optimize_synthesized_closure_body(
    ctx,
    &input.params,
    &captured_consts,
    &mut stmts,
  )
  .ok()?;

  // An unbound capture (e.g. a recursive self-reference, which isn't part of the capture
  // snapshot) fails resolution — skip guards.
  crate::resolve::resolve_new_closure(
    ctx,
    &captured,
    Rc::clone(&input.params),
    Rc::new(ClosureBody(stmts)),
    None,
    Some("crease guards derived from this closure"),
  )
  .ok()
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
  use super::*;
  use crate::{parse_and_eval_program, Callable, Value, Vec2, EMPTY_KWARGS};

  fn get_closure(ctx: &EvalCtx, name: &str) -> Rc<Callable> {
    let Value::Callable(cb) = ctx.get_global(name).unwrap() else {
      panic!("{name} is not callable");
    };
    cb
  }

  fn eval_guards_at(ctx: &EvalCtx, guards: &Closure, args: &[Value]) -> Vec<f32> {
    let cb = Rc::new(Callable::Closure(guards.clone()));
    let out = ctx.invoke_callable(&cb, args, EMPTY_KWARGS).unwrap();
    let seq = out.as_sequence().expect("guards should return a sequence");
    seq
      .consume(ctx)
      .map(|v| v.unwrap().as_float().expect("guard should be a float"))
      .collect()
  }

  #[test]
  fn extracts_abs_guard_through_intermediates() {
    let src = r#"
scale = 2
f = |p: vec2|: num { t = cos(p.x * scale) * cos(p.y * scale)
0.1 + abs(t) }
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let Callable::Closure(closure) = &*get_closure(&ctx, "f") else {
      panic!()
    };
    let guards = extract_guards(&ctx, closure).expect("abs should yield a guard");
    for &(x, y) in &[(0.3f32, -0.2f32), (1.1, 0.9), (2.0, 0.4)] {
      let vals = eval_guards_at(&ctx, &guards, &[Value::Vec2(Vec2::new(x, y))]);
      assert_eq!(vals.len(), 1);
      let expected = (x * 2.).cos() * (y * 2.).cos();
      assert!(
        (vals[0] - expected).abs() < 1e-5,
        "at ({x},{y}): {} vs {expected}",
        vals[0]
      );
    }
  }

  #[test]
  fn recursive_closure_skips_guards_gracefully() {
    // the self-reference isn't part of the capture snapshot, so when a recursive call survives
    // into the synthesized body (non-trailing statement) extraction must bail rather than
    // return a closure that always errors; recursion only in the popped trailing expression is
    // harmless and extraction proceeds
    let src = r#"
f = |p: vec2| {
  t = if p.x <= 0 { 0.0 } else { f(v2(p.x - 1, p.y)) }
  abs(t + p.y)
}
g = |p: vec2| if p.x <= 0 { abs(p.y) } else { g(v2(p.x - 1, p.y)) }
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let Callable::Closure(c) = &*get_closure(&ctx, "f") else {
      panic!()
    };
    assert!(extract_guards(&ctx, c).is_none());

    let Callable::Closure(c) = &*get_closure(&ctx, "g") else {
      panic!()
    };
    let guards = extract_guards(&ctx, c).expect("trailing-only recursion should still extract");
    // conditional comparison guard (p.x − 0) + abs guard (p.y)
    let v = eval_guards_at(&ctx, &guards, &[Value::Vec2(Vec2::new(-1., 0.7))]);
    assert_eq!(v, vec![-1., 0.7]);
  }

  #[test]
  fn extracts_min_clamp_and_conditional_guards() {
    let src = r#"
f = |p: vec2| min(p.x, p.y)
g = |p: vec2| clamp(0, 1, p.x)
h = |p: vec2| if p.x > 1 { p.x } else { 2 - p.x }
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    let Callable::Closure(c) = &*get_closure(&ctx, "f") else {
      panic!()
    };
    let gf = extract_guards(&ctx, c).unwrap();
    let v = eval_guards_at(&ctx, &gf, &[Value::Vec2(Vec2::new(3., 1.))]);
    assert_eq!(v, vec![2.]); // x − y

    let Callable::Closure(c) = &*get_closure(&ctx, "g") else {
      panic!()
    };
    let gg = extract_guards(&ctx, c).unwrap();
    let v = eval_guards_at(&ctx, &gg, &[Value::Vec2(Vec2::new(0.25, 0.))]);
    assert_eq!(v, vec![0.25, -0.75]); // x − lo, x − hi

    let Callable::Closure(c) = &*get_closure(&ctx, "h") else {
      panic!()
    };
    let gh = extract_guards(&ctx, c).unwrap();
    let v = eval_guards_at(&ctx, &gh, &[Value::Vec2(Vec2::new(1.5, 0.))]);
    assert_eq!(v, vec![0.5]); // x − 1
  }

  #[test]
  fn skips_unliftable_and_returns_none_when_smooth() {
    // abs inside a nested closure can't be lifted; the outer body has no direct guards.
    let src = r#"
f = |p: vec2| {
  inner = |q: num| abs(q)
  inner(p.x)
}
smooth = |p: vec2| p.x * 2 + sin(p.y)
blocky = |p: vec2| {
  if p.x > 0 {
    t = cos(p.x)
    abs(t)
  } else {
    1
  }
}
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    let Callable::Closure(c) = &*get_closure(&ctx, "f") else {
      panic!()
    };
    assert!(
      extract_guards(&ctx, c).is_none(),
      "nested-closure abs must not be lifted"
    );

    let Callable::Closure(c) = &*get_closure(&ctx, "smooth") else {
      panic!()
    };
    assert!(
      extract_guards(&ctx, c).is_none(),
      "smooth closure has no guards"
    );

    // The `abs(t)` guard references the branch-local `t` (unliftable), but the `p.x > 0`
    // comparison still contributes its boundary.
    let Callable::Closure(c) = &*get_closure(&ctx, "blocky") else {
      panic!()
    };
    let gb = extract_guards(&ctx, c).unwrap();
    let v = eval_guards_at(&ctx, &gb, &[Value::Vec2(Vec2::new(0.7, 0.))]);
    assert_eq!(v, vec![0.7]);
  }

  #[test]
  fn lattice_guards_for_step_builtins() {
    let src = r#"
tri = |p: vec2| abs(fract(p.x) - 0.5)
rnd = |p: vec2| round(p.x)
"#;
    let ctx = parse_and_eval_program(src).unwrap();

    // fract → sin(π·x) (zeros at integers) + abs → fract(x) − 0.5 (zeros at half-integers).
    let Callable::Closure(c) = &*get_closure(&ctx, "tri") else {
      panic!()
    };
    let g = extract_guards(&ctx, c).unwrap();
    let at = |x: f32| eval_guards_at(&ctx, &g, &[Value::Vec2(Vec2::new(x, 0.))]);
    let (below, on, above) = (at(0.9), at(1.0), at(1.1));
    assert_eq!(on.len(), 2);
    assert!(on[0].abs() < 1e-5, "sin(π·1) should vanish, got {}", on[0]);
    assert!(
      below[0] > 0. && above[0] < 0.,
      "lattice guard must flip sign across the integer"
    );
    assert!(
      at(0.5)[1].abs() < 1e-5,
      "abs guard should vanish at the half-integer"
    );

    // round → cos(π·x) (zeros at half-integers).
    let Callable::Closure(c) = &*get_closure(&ctx, "rnd") else {
      panic!()
    };
    let g = extract_guards(&ctx, c).unwrap();
    let v = eval_guards_at(&ctx, &g, &[Value::Vec2(Vec2::new(1.5, 0.))]);
    assert_eq!(v.len(), 1);
    assert!(v[0].abs() < 1e-5, "cos(π·1.5) should vanish, got {}", v[0]);
  }

  #[test]
  fn guards_see_their_site_and_fold_compound_conditions() {
    let src = r#"
f = |p: vec2| { d = p.x - 1
  t = abs(d)
  d = p.y
  t + d }
g = |p: vec2| if p.x > 1 && !(p.y < 2) { 1 } else { 0 }
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let at = |name: &str, x: f32, y: f32| {
      let Callable::Closure(c) = &*get_closure(&ctx, name) else {
        panic!()
      };
      let g = extract_guard_sites(&ctx, c).unwrap();
      (
        eval_guards_at(&ctx, &g.closure, &[Value::Vec2(Vec2::new(x, y))]),
        g.sites.iter().map(|s| s.kind).collect::<Vec<_>>(),
      )
    };
    assert_eq!(at("f", 3., 7.).0, vec![2.]);
    assert_eq!(at("g", 3., 5.), (vec![2.], vec![SiteKind::Cond]));
    assert_eq!(at("g", 3., 1.).0, vec![-1.]);
  }

  #[test]
  fn two_arg_thickness_guard_shape() {
    let src = "t = |pos: vec3, uv: vec2| 0.1 + abs(cos(uv.x * 2) * cos(uv.y * 2))";
    let ctx = parse_and_eval_program(src).unwrap();
    let Callable::Closure(c) = &*get_closure(&ctx, "t") else {
      panic!()
    };
    let g = extract_guards(&ctx, c).unwrap();
    let v = eval_guards_at(
      &ctx,
      &g,
      &[
        Value::Vec3(crate::Vec3::new(9., 9., 9.)),
        Value::Vec2(Vec2::new(0.785398, 0.)),
      ],
    );
    assert_eq!(v.len(), 1);
    assert!(
      v[0].abs() < 1e-4,
      "guard should vanish at u=π/4, got {}",
      v[0]
    );
  }
}

use std::collections::hash_map::Entry;

use fxhash::{FxHashMap, FxHashSet};
use geoscript::{
  ast::{
    infer_static_field_access_ty, BinOp, ClosureArg, DestructurePattern, Expr, FunctionCall,
    FunctionCallTarget, MapLiteralEntry, SourceLoc, Statement, TopLevelStatement,
  },
  builtins::{fn_defs::fn_sigs, FUNCTION_ALIASES},
  ty::{merge_types, AbstractType, CallableParam, CallableType, TypeHint},
  type_infer::{
    hinted, infer_program,
    record::{self, Recording, TypeError},
    TypeEnv,
  },
  ArgType, EvalCtx, Program, Sym, Value,
};

use crate::{
  scope::{
    CallbackParam, DefinitionId, FunctionCallInfo, PipelineInput, SourceRange, SymbolDef,
    SymbolKind, SymbolRef,
  },
  AnalysisDiagnostic, DiagnosticSeverity,
};

/// Combined scope + type analysis result for a program.
///
/// Types and type errors come from core inference, run once over the program; the walker then
/// collects definitions, references and calls.  Callers (hover, completions, goto,
/// diagnostics) consume this via the accessors below.
pub struct Analysis {
  defs: Vec<SymbolDef>,
  refs: Vec<SymbolRef>,
  pub unresolved_refs: Vec<SymbolRef>,
  pub function_calls: Vec<FunctionCallInfo>,
  /// Type errors.  The diagnostics module merges these with its own checks.
  pub diagnostics: Vec<AnalysisDiagnostic>,
}

impl Analysis {
  pub fn all_defs(&self) -> &[SymbolDef] {
    &self.defs
  }

  pub fn definition(&self, id: DefinitionId) -> &SymbolDef {
    &self.defs[id.0]
  }

  pub fn all_refs(&self) -> &[SymbolRef] {
    &self.refs
  }

  /// Definitions in scope at a given source position: those whose enclosing block/closure
  /// contains the position, and which were declared before it (bindings are sequential).
  ///
  /// Shadowed names collapse to the innermost definition.
  pub fn definitions_visible_at(
    &self,
    ctx: &EvalCtx,
    target_line: u32,
    target_col: u32,
  ) -> Vec<&SymbolDef> {
    let mut by_name: FxHashMap<Sym, &SymbolDef> = FxHashMap::default();
    for def in &self.defs {
      // Top-level bindings (including the prelude's and the ambient block's) are always in
      // scope.  Anything nested needs a resolved range around the cursor — an unresolved one
      // means the scope lives in the prelude, where the cursor can't be.
      if def.scope_depth > 0
        && !def
          .scope_range
          .is_some_and(|r| r.contains(target_line, target_col))
      {
        continue;
      }
      // A location of (0, 0) means "no user position" (prelude/ambient) — always in scope.
      let (line, col) = ctx.resolve_loc(def.loc);
      if (line, col) != (0, 0) && (line, col) > (target_line, target_col) {
        continue;
      }
      // The innermost scope wins; later definitions in that scope replace earlier ones.
      match by_name.entry(def.name) {
        Entry::Occupied(mut e) => {
          if def.scope_depth >= e.get().scope_depth {
            e.insert(def);
          }
        }
        Entry::Vacant(e) => {
          e.insert(def);
        }
      }
    }
    by_name.into_values().collect()
  }

  pub fn build(ctx: &EvalCtx, program: &Program) -> Self {
    let recording = record::run(ctx, false, || {
      infer_program(ctx, &mut TypeEnv::new(ctx), program)
    });
    let mut walker = AnalysisWalker::new(ctx, &recording);
    walker.walk_program(program);
    for error in &recording.errors {
      walker.push_type_error(error);
    }

    Analysis {
      defs: walker.defs,
      refs: walker.refs,
      unresolved_refs: walker.unresolved_refs,
      function_calls: walker.function_calls,
      diagnostics: walker.diagnostics,
    }
  }
}

struct ScopeFrame {
  bindings: FxHashMap<Sym, Option<DefinitionId>>,
  depth: u32,
  /// Source extent of the block/closure that opened this frame; `None` for the top level.
  range: Option<SourceRange>,
}

struct AnalysisWalker<'a> {
  ctx: &'a EvalCtx,
  recording: &'a Recording,
  scope_stack: Vec<ScopeFrame>,
  defs: Vec<SymbolDef>,
  refs: Vec<SymbolRef>,
  unresolved_refs: Vec<SymbolRef>,
  function_calls: Vec<FunctionCallInfo>,
  diagnostics: Vec<AnalysisDiagnostic>,
  builtin_syms: FxHashSet<Sym>,
  /// Set just before walking a `name = |..| { .. }` binding's RHS so the closure can make its
  /// own name visible inside its body for recursive calls, mirroring the resolver's self-name
  /// handling.
  pending_recursive_binding: Option<(Sym, DefinitionId)>,
}

impl<'a> AnalysisWalker<'a> {
  fn new(ctx: &'a EvalCtx, recording: &'a Recording) -> Self {
    // `@`-prefixed variants are interned alongside the plain names: the `@` global sigil
    // is kept in the symbol, so refs like `@sin` must match here to avoid undefined-var
    // false positives.
    let mut builtin_syms = FxHashSet::default();
    for (name, _) in fn_sigs().entries() {
      builtin_syms.insert(ctx.interned_symbols.intern(name));
      builtin_syms.insert(ctx.interned_symbols.intern(&format!("@{name}")));
    }
    for (alias, _) in FUNCTION_ALIASES.entries() {
      builtin_syms.insert(ctx.interned_symbols.intern(alias));
      builtin_syms.insert(ctx.interned_symbols.intern(&format!("@{alias}")));
    }

    let mut globals = FxHashMap::default();
    for (name, _) in geoscript::get_default_globals() {
      for name in [name.to_owned(), format!("@{name}")] {
        globals.insert(ctx.interned_symbols.intern(&name), None);
      }
    }

    AnalysisWalker {
      ctx,
      recording,
      scope_stack: vec![ScopeFrame {
        bindings: globals,
        depth: 0,
        range: None,
      }],
      defs: Vec::new(),
      refs: Vec::new(),
      unresolved_refs: Vec::new(),
      function_calls: Vec::new(),
      diagnostics: Vec::new(),
      builtin_syms,
      pending_recursive_binding: None,
    }
  }

  fn ty(&self, expr: &Expr) -> AbstractType {
    let types = &self.recording.types;
    types
      .get(&(expr as *const Expr as usize))
      .cloned()
      .unwrap_or(AbstractType::Unknown)
  }

  fn current_depth(&self) -> u32 {
    self.scope_stack.last().map(|f| f.depth).unwrap_or(0)
  }

  fn push_scope(&mut self, start: SourceLoc, end: SourceLoc) {
    let depth = self.current_depth() + 1;
    self.scope_stack.push(ScopeFrame {
      bindings: FxHashMap::default(),
      depth,
      range: self.resolve_range(start, end),
    });
  }

  /// Resolve a scope's bounds to user-source coordinates.  `None` when either end is unknown —
  /// synthesized nodes and anything in the prelude/ambient region, none of which a cursor in the
  /// user's source can sit inside.
  fn resolve_range(&self, start: SourceLoc, end: SourceLoc) -> Option<SourceRange> {
    let (start_line, start_col) = self.ctx.resolve_loc(start);
    let (end_line, end_col) = self.ctx.resolve_loc(end);
    if (start_line, start_col) == (0, 0) || (end_line, end_col) == (0, 0) {
      return None;
    }
    Some(SourceRange {
      start_line,
      start_col,
      end_line,
      end_col,
    })
  }

  fn pop_scope(&mut self) {
    self.scope_stack.pop();
  }

  fn record_definition(
    &mut self,
    name: Sym,
    loc: SourceLoc,
    kind: SymbolKind,
  ) -> Option<DefinitionId> {
    if self.ctx.interned_symbols.is_synthetic(name) {
      return None;
    }
    let id = DefinitionId(self.defs.len());
    self.defs.push(SymbolDef {
      id,
      name,
      loc,
      ty: AbstractType::Unknown,
      kind,
      callback: None,
      scope_depth: self.current_depth(),
      scope_range: self.scope_stack.last().and_then(|f| f.range),
    });
    Some(id)
  }

  /// A closure typed per call is shown as its calls used it: parameter and return types
  /// merged over the calls that were inferred.
  fn as_used(&self, ty: AbstractType) -> AbstractType {
    let AbstractType::Closure(scheme) = &ty else {
      return ty;
    };
    let params = scheme.shape.params.iter().zip(scheme.params.iter());
    AbstractType::Callable(CallableType {
      params: params
        .map(|(shape, param)| CallableParam {
          ty: self.param_ty(param),
          ..shape.clone()
        })
        .collect(),
      return_type: Box::new(
        scheme
          .memo
          .borrow()
          .iter()
          .map(|(.., ret)| ret.clone())
          .reduce(|acc, ret| merge_types(&acc, &ret))
          .unwrap_or(AbstractType::Unknown),
      ),
    })
  }

  fn param_ty(&self, param: &ClosureArg) -> AbstractType {
    let key = param as *const ClosureArg as usize;
    match (&param.ident, self.recording.params.get(&key)) {
      (DestructurePattern::Ident(..), Some(ty)) => ty.clone(),
      _ => AbstractType::Unknown,
    }
  }

  fn bind_symbol(&mut self, name: Sym, definition: Option<DefinitionId>, ty: AbstractType) {
    if let Some(id) = definition {
      self.defs[id.0].ty = self.as_used(ty);
    }
    let frame = self.scope_stack.last_mut().unwrap();
    frame.bindings.insert(name, definition);
  }

  fn define_symbol(&mut self, name: Sym, loc: SourceLoc, kind: SymbolKind, ty: AbstractType) {
    let definition = self.record_definition(name, loc, kind);
    self.bind_symbol(name, definition, ty);
  }

  fn lookup_binding(&self, name: Sym) -> Option<Option<DefinitionId>> {
    self
      .scope_stack
      .iter()
      .rev()
      .find_map(|frame| frame.bindings.get(&name).copied())
  }

  fn is_defined(&self, name: Sym) -> bool {
    self.lookup_binding(name).is_some()
  }

  fn reference_symbol(&mut self, name: Sym, loc: SourceLoc) {
    let binding = self.lookup_binding(name);
    let sym_ref = SymbolRef {
      name,
      loc,
      resolved_def: binding.flatten(),
    };

    self.refs.push(sym_ref.clone());

    if binding.is_none() && !self.builtin_syms.contains(&name) {
      self.unresolved_refs.push(sym_ref);
    }
  }

  fn walk_program(&mut self, program: &Program) {
    for stmt in &program.statements {
      self.walk_top_level_statement(stmt);
    }
  }

  /// Reserve the definition before walking its value, but only enter it in scope afterward.
  /// A closure can refer to its own reserved definition while its body is being analyzed.
  fn walk_binding(&mut self, name: Sym, loc: SourceLoc, expr: &Expr, type_hint: Option<&TypeHint>) {
    let definition = self.record_definition(name, loc, SymbolKind::Variable);
    if matches!(expr, Expr::Closure { .. }) {
      self.pending_recursive_binding = definition.map(|id| (name, id));
    }
    self.walk_expr(expr);
    self.bind_symbol(name, definition, hinted(type_hint, self.ty(expr)));
  }

  fn walk_top_level_statement(&mut self, stmt: &TopLevelStatement) {
    match stmt {
      TopLevelStatement::Statement(inner) => self.walk_statement(inner),
      TopLevelStatement::Export {
        name,
        name_loc,
        expr,
        type_hint,
        ..
      } => {
        self.walk_binding(*name, *name_loc, expr, type_hint.as_ref());
      }
      TopLevelStatement::Import { bindings, .. } => {
        self.define_destructure_pattern(bindings, SymbolKind::Import, AbstractType::Unknown);
      }
    }
  }

  fn walk_statement(&mut self, stmt: &Statement) {
    match stmt {
      Statement::Assignment {
        name,
        name_loc,
        expr,
        type_hint,
        ..
      } => {
        self.walk_binding(*name, *name_loc, expr, type_hint.as_ref());
      }
      Statement::DestructureAssignment { lhs, rhs, .. } => {
        self.walk_expr(rhs);
        self.define_destructure_pattern(lhs, SymbolKind::Variable, AbstractType::Unknown);
      }
      Statement::Expr(expr) => self.walk_expr(expr),
      Statement::Return { value, .. } | Statement::Break { value, .. } => {
        if let Some(expr) = value {
          self.walk_expr(expr)
        }
      }
    }
  }

  fn define_destructure_pattern(
    &mut self,
    pattern: &DestructurePattern,
    kind: SymbolKind,
    ty: AbstractType,
  ) {
    pattern.visit_ident_locs(&mut |sym, loc| {
      self.define_symbol(sym, loc, kind, ty.clone());
    });
  }

  fn walk_expr(&mut self, expr: &Expr) {
    match expr {
      Expr::Literal { .. } => {}
      Expr::Ident { name, loc, .. } => self.reference_symbol(*name, *loc),
      Expr::Call { call, loc } => self.walk_call(call, *loc, None),
      Expr::BinOp {
        op: BinOp::Pipeline,
        lhs,
        rhs,
        ..
      } => {
        self.walk_expr(lhs);
        match &**rhs {
          Expr::Call { call, loc } => self.walk_call(call, *loc, Some(lhs)),
          rhs => self.walk_expr(rhs),
        }
      }
      Expr::BinOp { lhs, rhs, .. } => {
        self.walk_expr(lhs);
        self.walk_expr(rhs);
      }
      Expr::PrefixOp { expr: inner, .. } => self.walk_expr(inner),
      Expr::Range { start, end, .. } => {
        self.walk_expr(start);
        if let Some(end) = end {
          self.walk_expr(end);
        }
      }
      Expr::StaticFieldAccess {
        lhs,
        field,
        field_loc,
        ..
      } => {
        self.walk_expr(lhs);
        if let Some(lhs_c) = self.ty(lhs).as_single_arg_type() {
          let known = infer_static_field_access_ty(lhs_c, field).is_some();
          if !known && !matches!(lhs_c, ArgType::Map | ArgType::Any) {
            let message = format!("no field `{field}` on type `{}`", lhs_c.as_str());
            self.push_error(*field_loc, field.len() as u32, message);
          }
        }
      }
      Expr::FieldAccess {
        lhs, field, field2, ..
      } => {
        self.walk_expr(lhs);
        self.walk_expr(field);
        if let Some(field2) = field2 {
          self.walk_expr(field2);
        }
        if let Some(message) = invalid_index(&self.ty(lhs), field, field2.is_some()) {
          self.push_error(field.loc(), 1, message);
        }
      }
      Expr::Closure {
        params,
        body,
        loc,
        end_loc,
        ..
      } => {
        let recursive_binding = self.pending_recursive_binding.take();
        // Defaults resolve against captures, before any parameter bindings exist.
        for param in params.iter() {
          if let Some(default) = &param.default_val {
            self.walk_expr(default);
          }
        }
        self.push_scope(*loc, *end_loc);
        for param in params.iter() {
          let ty = self.param_ty(param);
          let first = self.defs.len();
          self.define_destructure_pattern(&param.ident, SymbolKind::ClosureParam, ty);
          let key = param as *const ClosureArg as usize;
          let place = self.recording.callback_params.get(&key);
          if let (Some((builtin, arg, ix)), DestructurePattern::Ident(..)) = (place, &param.ident) {
            let described = arg.callback_params().into_iter().nth(*ix);
            if let (Some((name, _, description)), Some(def)) = (described, self.defs.get_mut(first))
            {
              def.callback = Some(CallbackParam {
                builtin,
                arg: arg.name,
                name,
                description,
              });
            }
          }
        }
        if let Some((bind_name, definition)) = recursive_binding {
          let frame = self.scope_stack.last_mut().unwrap();
          frame.bindings.entry(bind_name).or_insert(Some(definition));
        }
        for stmt in &body.0 {
          self.walk_statement(stmt);
        }
        self.pop_scope();
      }
      Expr::ArrayLiteral { elements, .. } => {
        for el in elements {
          self.walk_expr(&el.expr);
        }
      }
      Expr::MapLiteral { entries, .. } => {
        for entry in entries {
          match entry {
            MapLiteralEntry::KeyValue { value, .. } => self.walk_expr(value),
            MapLiteralEntry::Computed { key, value } => {
              self.walk_expr(key);
              self.walk_expr(value);
            }
            MapLiteralEntry::Splat { expr } => self.walk_expr(expr),
          }
        }
      }
      Expr::Conditional {
        cond,
        then,
        else_if_exprs,
        else_expr,
        ..
      } => {
        self.walk_expr(cond);
        self.walk_expr(then);
        for (cond, branch) in else_if_exprs {
          self.walk_expr(cond);
          self.walk_expr(branch);
        }
        if let Some(else_expr) = else_expr {
          self.walk_expr(else_expr);
        }
      }
      Expr::Block {
        statements,
        loc,
        end_loc,
      } => {
        self.push_scope(*loc, *end_loc);
        for stmt in statements {
          self.walk_statement(stmt);
        }
        self.pop_scope();
      }
    }
  }

  fn push_error(&mut self, loc: SourceLoc, width: u32, message: String) {
    let (line, col) = self.ctx.resolve_loc(loc);
    if (line, col) != (0, 0) {
      self.diagnostics.push(AnalysisDiagnostic {
        start_line: line,
        start_col: col,
        end_line: line,
        end_col: col + width.max(1),
        severity: DiagnosticSeverity::Error,
        message,
      });
    }
  }

  /// A doubtful fit is a warning: only an error for some of the types the value may have.
  fn push_type_error(&mut self, error: &TypeError) {
    let (start_line, start_col) = self.ctx.resolve_loc(error.start);
    if (start_line, start_col) == (0, 0) {
      return;
    }
    let (end_line, end_col) = match error.end.map(|end| self.ctx.resolve_loc(end)) {
      Some(end) if end < (start_line, start_col) => return,
      Some((line, col)) => (line, col + 1),
      None => (start_line, start_col + error.width.max(1)),
    };
    let context = error.context.as_ref().and_then(|(site, types)| {
      let (line, col) = self.ctx.resolve_loc(*site);
      ((line, col) != (0, 0)).then(|| format!(" (in the call at {line}:{col}, with ({types}))"))
    });
    self.diagnostics.push(AnalysisDiagnostic {
      start_line,
      start_col,
      end_line,
      end_col,
      severity: if error.strict {
        DiagnosticSeverity::Warning
      } else {
        DiagnosticSeverity::Error
      },
      message: format!("{}{}", error.message, context.unwrap_or_default()),
    });
  }

  /// `piped` is the left side when this call is the direct RHS of a `|`.
  fn walk_call(&mut self, call: &FunctionCall, loc: SourceLoc, piped: Option<&Expr>) {
    for arg in &call.args {
      self.walk_expr(arg);
    }
    for arg in call.kwargs.values() {
      self.walk_expr(arg);
    }
    let FunctionCallTarget::Name(name) = &call.target else {
      return;
    };
    self.reference_symbol(*name, loc);
    let key = call as *const FunctionCall as usize;
    self.function_calls.push(FunctionCallInfo {
      name: *name,
      loc,
      arg_count: call.args.len(),
      kwarg_count: call.kwargs.len(),
      kwarg_names: call.kwargs.keys().copied().collect(),
      is_shadowed: self.is_defined(*name),
      matched_sig_ix: self.recording.calls.get(&key).copied().flatten(),
      arg_types: call.args.iter().map(|arg| self.ty(arg)).collect(),
      kwarg_types: call
        .kwargs
        .iter()
        .map(|(name, arg)| (*name, self.ty(arg)))
        .collect(),
      arg_is_ident: call
        .args
        .iter()
        .map(|arg| matches!(arg, Expr::Ident { .. }))
        .collect(),
      pipeline: piped.map(|lhs| PipelineInput {
        ty: self.ty(lhs),
        label: match lhs {
          Expr::Ident { name, .. } => self
            .ctx
            .interned_symbols
            .with_resolved(*name, str::to_owned)
            .unwrap_or_else(|| "expression".to_owned()),
          Expr::Literal {
            value: Value::Int(value),
            ..
          } => value.to_string(),
          Expr::Literal {
            value: Value::Float(value),
            ..
          } => value.to_string(),
          _ => "expression".to_owned(),
        },
      }),
    });
  }
}

fn show_ty(ty: &AbstractType) -> String {
  ty.display_str().unwrap_or_else(|| "?".to_owned())
}

/// Mirrors the failure cases of `EvalCtx::eval_field_access` that are decidable from types.
fn invalid_index(lhs_ty: &AbstractType, field: &Expr, comma: bool) -> Option<String> {
  const INDEXABLE: &[ArgType] = &[
    ArgType::Vec2,
    ArgType::Vec3,
    ArgType::Vec4,
    ArgType::Map,
    ArgType::Sequence,
    ArgType::Texture,
  ];
  let flags = lhs_ty.possible_type_flags();
  if INDEXABLE.iter().all(|t| flags & t.as_bitflags() == 0) {
    return Some(format!("type `{}` can't be indexed", show_ty(lhs_ty)));
  }
  if comma {
    return (flags & ArgType::Texture.as_bitflags() == 0).then(|| {
      format!(
        "comma indexing `[a, b]` is only supported for textures; found `{}`",
        show_ty(lhs_ty)
      )
    });
  }
  let lhs_c = lhs_ty.as_single_arg_type()?;
  let arity = match lhs_c {
    ArgType::Vec2 => 2,
    ArgType::Vec3 => 3,
    ArgType::Vec4 => 4,
    ArgType::Texture => 0,
    _ => return None,
  };
  match field {
    Expr::Literal {
      value: Value::String(s),
      ..
    } if infer_static_field_access_ty(lhs_c, s).is_none() => {
      Some(format!("no field `{s}` on type `{}`", lhs_c.as_str()))
    }
    Expr::Literal {
      value: Value::Int(i),
      ..
    } if arity != 0 && !(0..arity).contains(i) => {
      Some(format!("index {i} out of bounds for `{}`", lhs_c.as_str()))
    }
    _ => None,
  }
}

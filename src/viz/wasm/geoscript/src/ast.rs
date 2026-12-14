use std::{
  borrow::Borrow,
  ptr::{addr_of, addr_of_mut},
  rc::Rc,
  str::FromStr,
};

use fxhash::FxHashMap;
use pest::iterators::Pair;

use crate::{
  builtins::{
    add_impl, and_impl, bit_and_impl, bit_or_impl, div_impl, eq_impl,
    fn_defs::{fn_sigs, get_builtin_fn_sig_entry_ix},
    map_impl, mod_impl, mul_impl, neg_impl, neq_impl, not_impl, numeric_bool_op_impl, or_impl,
    pos_impl, sub_impl, BoolOp,
  },
  get_binop_def_ix, get_unop_def_ix, match_signature_by_arg_types,
  ty::{AbstractType, TypeHint},
  type_expr::{TypeExpr, TypeParam},
  ArgType, Callable, ErrorStack, EvalCtx, IntRange, PreResolvedSignature, Rule, Sym, Value,
  EMPTY_KWARGS, PRATT_PARSER,
};

/// Source location index. Points into a SourceMap to retrieve (line, col).
/// A value of 0 indicates an unknown or non-existent location.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SourceLoc(pub u32);

#[derive(Debug)]
pub struct Program {
  pub statements: Vec<TopLevelStatement>,
  /// Resolver output for the top level, which executes as an implicit zero-param closure:
  /// slots for top-level bindings plus `DefScope` captures for free names, materialized from
  /// the base bindings (ambient/globals + builtin fallback) at program start.
  pub resolution: Option<ProgramResolution>,
}

#[derive(Debug)]
pub struct ProgramResolution {
  pub n_slots: u16,
  /// All `CaptureFrom::DefScope`.
  pub captures: Vec<(Sym, CaptureFrom)>,
  /// Program-level name → slot (a bijection), slot-ordered so boundary flushes see bindings
  /// in declaration order. Used to read own bindings back out of the frame after eval.
  pub name_slots: Vec<(Sym, u16)>,
}

/// Type names in scope while a program is parsed: aliases declared so far and the type
/// parameters of the closures being parsed, outermost first.  A parameter's position is its
/// variable number.
#[derive(Default)]
pub(crate) struct TypeScope {
  aliases: FxHashMap<String, (Vec<String>, TypeExpr)>,
  params: Vec<(String, Option<AbstractType>)>,
}

fn is_builtin_type_name(name: &str) -> bool {
  matches!(name, "any" | "_") || name.parse::<ArgType>().is_ok()
}

impl TypeScope {
  fn param(&self, name: &str) -> Option<usize> {
    self.params.iter().rposition(|(param, _)| param == name)
  }

  fn expand(&self, expr: &TypeExpr) -> Result<TypeExpr, String> {
    let all = |tys: &[TypeExpr]| -> Result<Vec<TypeExpr>, String> {
      tys.iter().map(|ty| self.expand(ty)).collect()
    };
    Ok(match expr {
      TypeExpr::Name { name, args } => {
        let args = all(args)?;
        match self.aliases.get(name) {
          Some((params, body)) if self.param(name).is_none() => {
            if params.len() != args.len() {
              return Err(format!(
                "type `{name}` takes {} type arguments, found {}",
                params.len(),
                args.len()
              ));
            }
            body.substitute(params, &args)
          }
          _ => TypeExpr::Name {
            name: name.clone(),
            args,
          },
        }
      }
      TypeExpr::Union(members) => TypeExpr::Union(all(members)?),
      TypeExpr::Fn { params, ret } => TypeExpr::Fn {
        params: params
          .iter()
          .map(|(label, ty)| Ok((label.clone(), self.expand(ty)?)))
          .collect::<Result<_, String>>()?,
        ret: Box::new(self.expand(ret)?),
      },
      TypeExpr::Bounded { .. } => return Err(format!("invalid type `{expr}`")),
    })
  }

  fn hint_of(&self, expr: &TypeExpr) -> Result<TypeHint, String> {
    let expr = self.expand(expr)?;
    let mut bounds = Vec::new();
    let ty = expr.lower(&mut |named| match named {
      TypeExpr::Name { name, args } if args.is_empty() => {
        let ix = self
          .param(name)
          .ok_or_else(|| format!("Unknown type name: {name}"))?;
        if let (Some(bound), false) = (
          &self.params[ix].1,
          bounds.iter().any(|(var, _)| *var == ix as u8),
        ) {
          bounds.push((ix as u8, bound.clone()));
        }
        Ok(AbstractType::Var(ix as u8))
      }
      _ => Err(format!("invalid type `{named}`")),
    })?;
    Ok(TypeHint::new(expr, ty, bounds))
  }

  fn hint(&self, src: &str) -> Result<TypeHint, String> {
    self.hint_of(&crate::type_expr::parse(src)?)
  }

  fn push_params(&mut self, params: Vec<TypeParam>) -> Result<(), String> {
    for TypeParam { name, bound } in params {
      if is_builtin_type_name(&name) {
        return Err(format!(
          "`{name}` is a built-in type and cannot name a type parameter"
        ));
      }
      if self.params.len() > u8::MAX as usize {
        return Err("too many nested type parameters".to_owned());
      }
      let bound = match bound {
        Some(bound) => Some(self.hint_of(&bound)?.ty.erased()),
        None => None,
      };
      self.params.push((name, bound));
    }
    Ok(())
  }

  /// `type Name<Params> = body`, as matched by the `type_alias` rule.
  fn declare(&mut self, src: &str) -> Result<(), String> {
    let invalid = || format!("invalid type alias `{}`", src.trim());
    let rest = src.trim_start().strip_prefix("type").ok_or_else(invalid)?;
    let (head, body) = rest.split_once('=').ok_or_else(invalid)?;
    let head = head.trim();
    let (name, params) = match head.find('<') {
      Some(ix) => {
        let (params, end) =
          crate::type_expr::parse_type_params_prefix(head, ix).ok_or_else(invalid)?;
        if end != head.len() {
          return Err(invalid());
        }
        (head[..ix].trim_end(), params)
      }
      None => (head, Vec::new()),
    };
    if is_builtin_type_name(name) {
      return Err(format!(
        "`{name}` is a built-in type and cannot be redefined"
      ));
    }
    if params.iter().any(|param| param.bound.is_some()) {
      return Err("type alias parameters take no bounds".to_owned());
    }
    let body = crate::type_expr::parse(body.trim().trim_end_matches(';').trim_end())?;
    let outer = self.params.len();
    self.push_params(params)?;
    let checked = self.hint_of(&body);
    let params = self
      .params
      .split_off(outer)
      .into_iter()
      .map(|(name, _)| name)
      .collect();
    self
      .aliases
      .insert(name.to_owned(), (params, checked?.expr.clone()));
    Ok(())
  }
}

fn parse_type_hint(ctx: &EvalCtx, hint: Pair<Rule>) -> Result<TypeHint, String> {
  ctx.type_scope.borrow().hint(&hint.as_str()[1..])
}

impl FromStr for ArgType {
  type Err = String;

  fn from_str(s: &str) -> Result<Self, Self::Err> {
    match s {
      "mesh" => Ok(ArgType::Mesh),
      "int" => Ok(ArgType::Int),
      "float" => Ok(ArgType::Float),
      "num" => Ok(ArgType::Numeric),
      "vec2" | "v2" => Ok(ArgType::Vec2),
      "vec3" | "v3" => Ok(ArgType::Vec3),
      "vec4" | "v4" => Ok(ArgType::Vec4),
      "bool" => Ok(ArgType::Bool),
      "str" | "string" => Ok(ArgType::String),
      "map" => Ok(ArgType::Map),
      "seq" | "sequence" => Ok(ArgType::Sequence),
      "fn" | "callable" => Ok(ArgType::Callable),
      "nil" => Ok(ArgType::Nil),
      "mat" | "material" => Ok(ArgType::Material),
      "mat4" => Ok(ArgType::Mat4),
      "texture" | "tex" => Ok(ArgType::Texture),
      "light" => Ok(ArgType::Light),
      "path" => Ok(ArgType::Path),
      "sampler" => Ok(ArgType::Sampler),
      "sdf2d" | "sdf2" => Ok(ArgType::Sdf2d),
      _ => Err(format!("Unknown type name: {s}")),
    }
  }
}

impl ArgType {
  pub fn validate_val(&self, val: &Value) -> Result<(), ErrorStack> {
    match (self, val) {
      (ArgType::Any, _) => Ok(()),
      (ArgType::Mesh, Value::Mesh(_)) => Ok(()),
      (ArgType::Int, Value::Int(_)) => Ok(()),
      (ArgType::Float, Value::Float(_)) => Ok(()),
      (ArgType::Numeric, Value::Int(_) | Value::Float(_)) => Ok(()),
      (ArgType::Vec2, Value::Vec2(_)) => Ok(()),
      (ArgType::Vec3, Value::Vec3(_)) => Ok(()),
      (ArgType::Vec4, Value::Vec4(_)) => Ok(()),
      (ArgType::Bool, Value::Bool(_)) => Ok(()),
      (ArgType::Sequence, Value::Sequence(_)) => Ok(()),
      (ArgType::Callable, Value::Callable(_)) => Ok(()),
      (ArgType::Map, Value::Map(_)) => Ok(()),
      (ArgType::String, Value::String(_)) => Ok(()),
      (ArgType::Nil, Value::Nil) => Ok(()),
      (ArgType::Material, Value::Material(_)) => Ok(()),
      (ArgType::Mat4, Value::Mat4(_)) => Ok(()),
      (ArgType::Texture, Value::Texture(_)) => Ok(()),
      (ArgType::Light, Value::Light(_)) => Ok(()),
      (ArgType::Path, Value::Path(_)) => Ok(()),
      (ArgType::Sampler, Value::Sampler(_)) => Ok(()),
      (ArgType::Sdf2d, Value::Sdf2d(_)) => Ok(()),
      (ArgType::Callable, Value::Path(_) | Value::Sdf2d(_)) => Ok(()),
      _ => Err(ErrorStack::new(format!(
        "Value {val:?} does not match type {self:?}"
      ))),
    }
  }
}

#[derive(Clone, Debug)]
pub enum DestructurePattern {
  /// Identifier and its original source location; locations do not affect execution or hashing.
  Ident(Sym, SourceLoc),
  Array(Vec<DestructurePattern>),
  /// Source order, which the resolver's slot assignment follows.
  Map(Vec<(Sym, DestructurePattern)>),
}

impl DestructurePattern {
  #[cold]
  pub fn debug(&self, ctx: &EvalCtx) -> String {
    match self {
      DestructurePattern::Ident(id, _) => ctx.with_resolved_sym(*id, |name| name.to_string()),
      DestructurePattern::Array(items) => {
        let item_strs: Vec<String> = items.iter().map(|item| item.debug(ctx)).collect();
        format!("[{}]", item_strs.join(", "))
      }
      DestructurePattern::Map(hm) => {
        let item_strs: Vec<String> = hm
          .iter()
          .map(|(k, v)| ctx.with_resolved_sym(*k, |key| format!("{key}: {}", v.debug(ctx))))
          .collect();
        format!("{{{}}}", item_strs.join(", "))
      }
    }
  }

  pub fn iter_idents<'a>(&'a self) -> Box<dyn Iterator<Item = Sym> + 'a> {
    match self {
      DestructurePattern::Ident(id, _) => Box::new(std::iter::once(*id)),
      DestructurePattern::Array(items) => {
        Box::new(items.iter().flat_map(DestructurePattern::iter_idents))
      }
      DestructurePattern::Map(hm) => Box::new(hm.iter().flat_map(|(_, pat)| pat.iter_idents())),
    }
  }

  pub fn visit_idents(&self, cb: &mut impl FnMut(Sym)) {
    self.visit_ident_locs(&mut |sym, _| cb(sym));
  }

  pub fn visit_ident_locs(&self, cb: &mut impl FnMut(Sym, SourceLoc)) {
    match self {
      DestructurePattern::Ident(ident, loc) => {
        cb(*ident, *loc);
      }
      DestructurePattern::Array(destructure_patterns) => {
        for pat in destructure_patterns {
          pat.visit_ident_locs(cb);
        }
      }
      DestructurePattern::Map(pat) => {
        for (_, v) in pat {
          v.visit_ident_locs(cb);
        }
      }
    }
  }

  /// Invariant: calls `cb` exactly once per pattern ident (missing values become `Nil`), in
  /// the same order as `visit_idents` — slot resolution indexes off that alignment.
  pub fn visit_assignments(
    &self,
    ctx: &EvalCtx,
    rhs: Value,
    cb: &mut impl FnMut(Sym, Value) -> Result<(), ErrorStack>,
  ) -> Result<(), ErrorStack> {
    match self {
      DestructurePattern::Ident(ident, _) => {
        cb(*ident, rhs)?;
        Ok(())
      }
      DestructurePattern::Array(destructure_patterns) => {
        let Value::Sequence(seq) = rhs else {
          return Err(ErrorStack::new(format!(
            "Cannot destructure non-sequence value {rhs:?} with array pattern {:?}",
            self.debug(ctx)
          )));
        };

        let mut seq = seq.consume(ctx);
        for pat in destructure_patterns {
          let val = match seq.next() {
            Some(res) => res?,
            None => Value::Nil,
          };
          pat.visit_assignments(ctx, val, cb)?;
        }
        Ok(())
      }
      DestructurePattern::Map(pat) => {
        let Value::Map(map) = rhs else {
          return Err(ErrorStack::new(format!(
            "Cannot destructure non-map value {rhs:?} with map pattern {:?}",
            self.debug(ctx)
          )));
        };

        for (k, v) in pat {
          let rhs = ctx.with_resolved_sym(*k, |k_resolved| {
            map.get(k_resolved).cloned().unwrap_or(Value::Nil)
          });
          v.visit_assignments(ctx, rhs, cb)?;
        }
        Ok(())
      }
    }
  }
}

#[derive(Clone, Debug)]
pub enum Statement {
  Assignment {
    name: Sym,
    name_loc: SourceLoc,
    expr: Expr,
    type_hint: Option<TypeHint>,
    /// Frame slot when this assignment sits inside a resolved closure body.
    slot: Option<u16>,
  },
  DestructureAssignment {
    lhs: DestructurePattern,
    rhs: Expr,
    /// Frame slot per pattern ident (in `visit_idents` order) when this statement sits inside
    /// a resolved closure body.
    slots: Option<Rc<[u16]>>,
  },
  Expr(Expr),
  Return {
    value: Option<Expr>,
    loc: SourceLoc,
  },
  Break {
    value: Option<Expr>,
    loc: SourceLoc,
  },
}

/// A statement that can appear at the top level of a program or module.
/// Includes everything from `Statement` plus `Export` and `Import` which are
/// only valid at the top level.
#[derive(Clone, Debug)]
pub enum TopLevelStatement {
  Statement(Statement),
  Export {
    name: Sym,
    name_loc: SourceLoc,
    expr: Expr,
    type_hint: Option<TypeHint>,
    /// Program-level frame slot; filled by the resolver like `Statement::Assignment::slot`.
    slot: Option<u16>,
  },
  Import {
    bindings: DestructurePattern,
    module_name: String,
    /// Program-level frame slots for the bound names, in `visit_idents` order.
    slots: Option<Rc<[u16]>>,
  },
}

impl TopLevelStatement {
  pub fn as_statement(&self) -> Option<&Statement> {
    match self {
      TopLevelStatement::Statement(stmt) => Some(stmt),
      _ => None,
    }
  }

  pub fn traverse_exprs(&self, cb: &mut impl FnMut(&Expr)) {
    match self {
      TopLevelStatement::Statement(stmt) => stmt.traverse_exprs(cb),
      TopLevelStatement::Export { expr, .. } => expr.traverse(cb),
      TopLevelStatement::Import { .. } => {}
    }
  }

  pub fn traverse_exprs_mut(&mut self, cb: &mut impl FnMut(&mut Expr)) {
    match self {
      TopLevelStatement::Statement(stmt) => stmt.traverse_exprs_mut(cb),
      TopLevelStatement::Export { expr, .. } => expr.traverse_mut(cb),
      TopLevelStatement::Import { .. } => {}
    }
  }
}

impl Statement {
  /// Iterates over all expressions directly contained in this statement (not recursively).
  pub fn exprs(&self) -> impl Iterator<Item = &Expr> {
    let (first, second) = match self {
      Statement::Assignment { expr, .. } => (Some(expr), None),
      Statement::DestructureAssignment { lhs: _, rhs, .. } => (Some(rhs), None),
      Statement::Expr(expr) => (Some(expr), None),
      Statement::Return { value, .. } => (value.as_ref(), None),
      Statement::Break { value, .. } => (value.as_ref(), None),
    };
    first.into_iter().chain(second)
  }

  /// Iterates over all expressions directly contained in this statement (not recursively), mutably.
  pub fn exprs_mut(&mut self) -> impl Iterator<Item = &mut Expr> {
    let (first, second) = match self {
      Statement::Assignment { expr, .. } => (Some(expr), None),
      Statement::DestructureAssignment { lhs: _, rhs, .. } => (Some(rhs), None),
      Statement::Expr(expr) => (Some(expr), None),
      Statement::Return { value, .. } => (value.as_mut(), None),
      Statement::Break { value, .. } => (value.as_mut(), None),
    };
    first.into_iter().chain(second)
  }

  /// Traverses all expressions in this statement recursively, calling `cb` on each.
  pub fn traverse_exprs(&self, cb: &mut impl FnMut(&Expr)) {
    for expr in self.exprs() {
      expr.traverse(cb);
    }
  }

  /// Traverses all expressions in this statement recursively and mutably, calling `cb` on each.
  pub fn traverse_exprs_mut(&mut self, cb: &mut impl FnMut(&mut Expr)) {
    for expr in self.exprs_mut() {
      expr.traverse_mut(cb);
    }
  }
}

#[derive(Clone, Debug)]
pub struct ClosureArg {
  pub ident: DestructurePattern,
  pub type_hint: Option<TypeHint>,
  pub default_val: Option<Expr>,
}

#[derive(Clone, Debug)]
pub struct ArrayLiteralElem {
  pub expr: Expr,
  pub splat: bool,
}

#[derive(Clone, Debug)]
pub enum MapLiteralEntry {
  KeyValue { key: String, value: Expr },
  Computed { key: Expr, value: Expr },
  Splat { expr: Expr },
}

impl MapLiteralEntry {
  pub(crate) fn exprs(&self) -> impl Iterator<Item = &Expr> {
    let (first, second) = match self {
      MapLiteralEntry::KeyValue { key: _, value } => (value, None),
      MapLiteralEntry::Computed { key, value } => (key, Some(value)),
      MapLiteralEntry::Splat { expr } => (expr, None),
    };
    std::iter::once(first).chain(second)
  }

  pub fn is_literal(&self) -> bool {
    match self {
      MapLiteralEntry::KeyValue { key: _, value } => value.is_literal(),
      MapLiteralEntry::Computed { key, value } => key.is_literal() && value.is_literal(),
      MapLiteralEntry::Splat { expr } => expr.is_literal(),
    }
  }
}

#[derive(Clone, Debug)]
pub enum Expr {
  BinOp {
    op: BinOp,
    lhs: Box<Expr>,
    rhs: Box<Expr>,
    pre_resolved_def_ix: Option<usize>,
    loc: SourceLoc,
  },
  PrefixOp {
    op: PrefixOp,
    expr: Box<Expr>,
    loc: SourceLoc,
  },
  Range {
    start: Box<Expr>,
    end: Option<Box<Expr>>,
    inclusive: bool,
    loc: SourceLoc,
  },
  StaticFieldAccess {
    lhs: Box<Expr>,
    field: String,
    loc: SourceLoc,
    field_loc: SourceLoc,
  },
  FieldAccess {
    lhs: Box<Expr>,
    field: Box<Expr>,
    /// Second index of the comma form `t[rows, cols]`; textures only.
    field2: Option<Box<Expr>>,
    loc: SourceLoc,
  },
  Call {
    call: FunctionCall,
    loc: SourceLoc,
  },
  Closure {
    params: Rc<Vec<ClosureArg>>,
    body: Rc<ClosureBody>,
    return_type_hint: Option<TypeHint>,
    resolved: Option<Rc<ResolvedBody>>,
    loc: SourceLoc,
    /// Position just past the closure's last token; with `loc` this bounds the scope it opens.
    end_loc: SourceLoc,
  },
  Ident {
    name: Sym,
    res: VarRes,
    loc: SourceLoc,
  },
  ArrayLiteral {
    elements: Vec<ArrayLiteralElem>,
    loc: SourceLoc,
  },
  MapLiteral {
    entries: Vec<MapLiteralEntry>,
    loc: SourceLoc,
  },
  Literal {
    value: Value,
    loc: SourceLoc,
  },
  Conditional {
    cond: Box<Expr>,
    then: Box<Expr>,
    /// (cond, expr)
    else_if_exprs: Vec<(Expr, Expr)>,
    else_expr: Option<Box<Expr>>,
    loc: SourceLoc,
  },
  Block {
    statements: Vec<Statement>,
    loc: SourceLoc,
    /// Position just past the block's closing brace; with `loc` this bounds the scope it opens.
    end_loc: SourceLoc,
  },
}

impl Expr {
  pub fn loc(&self) -> SourceLoc {
    match self {
      Expr::BinOp { loc, .. }
      | Expr::PrefixOp { loc, .. }
      | Expr::Range { loc, .. }
      | Expr::StaticFieldAccess { loc, .. }
      | Expr::FieldAccess { loc, .. }
      | Expr::Call { loc, .. }
      | Expr::Closure { loc, .. }
      | Expr::Ident { loc, .. }
      | Expr::ArrayLiteral { loc, .. }
      | Expr::MapLiteral { loc, .. }
      | Expr::Literal { loc, .. }
      | Expr::Conditional { loc, .. }
      | Expr::Block { loc, .. } => *loc,
    }
  }
}

impl Expr {
  pub fn as_literal(&self) -> Option<&Value> {
    match self {
      Expr::Literal { value, .. } => Some(value),
      _ => None,
    }
  }

  pub fn is_literal(&self) -> bool {
    matches!(self, Expr::Literal { .. })
  }

  pub fn traverse(&self, cb: &mut impl FnMut(&Self)) {
    match self {
      Expr::BinOp { lhs, rhs, .. } => {
        cb(self);
        lhs.traverse(cb);
        rhs.traverse(cb);
      }
      Expr::PrefixOp { expr, .. } => {
        cb(self);
        expr.traverse(cb);
      }
      Expr::Range { start, end, .. } => {
        cb(self);
        start.traverse(cb);
        if let Some(end) = end {
          end.traverse(cb);
        }
      }
      Expr::StaticFieldAccess { lhs, .. } => {
        cb(self);
        lhs.traverse(cb);
      }
      Expr::FieldAccess {
        lhs, field, field2, ..
      } => {
        cb(self);
        lhs.traverse(cb);
        field.traverse(cb);
        if let Some(f2) = field2 {
          f2.traverse(cb);
        }
      }
      Expr::Call { call, .. } => {
        cb(self);
        call.args.iter().for_each(|arg| arg.traverse(cb));
        call.kwargs.values().for_each(|kwarg| kwarg.traverse(cb));
      }
      Expr::Closure { body, .. } => {
        cb(self);
        body.0.iter().for_each(|stmt| stmt.traverse_exprs(cb));
      }
      Expr::Ident { .. } | Expr::Literal { .. } => {
        cb(self);
      }
      Expr::ArrayLiteral { elements, .. } => {
        cb(self);
        for elem in elements {
          elem.expr.traverse(cb);
        }
      }
      Expr::MapLiteral { entries, .. } => {
        cb(self);
        for entry in entries {
          match entry {
            MapLiteralEntry::KeyValue { key: _, value } => value.traverse(cb),
            MapLiteralEntry::Computed { key, value } => {
              key.traverse(cb);
              value.traverse(cb);
            }
            MapLiteralEntry::Splat { expr } => expr.traverse(cb),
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
        cb(self);
        cond.traverse(cb);
        then.traverse(cb);
        for (cond, expr) in else_if_exprs {
          cond.traverse(cb);
          expr.traverse(cb);
        }
        if let Some(else_expr) = else_expr {
          else_expr.traverse(cb);
        }
      }
      Expr::Block { statements, .. } => {
        cb(self);
        for stmt in statements {
          stmt.traverse_exprs(cb);
        }
      }
    }
  }

  pub(crate) fn traverse_mut(&mut self, cb: &mut impl FnMut(&mut Self)) {
    match self {
      Expr::BinOp { .. } => {
        cb(self);
        let Expr::BinOp { lhs, rhs, .. } = self else {
          return;
        };
        lhs.traverse_mut(cb);
        rhs.traverse_mut(cb);
      }
      Expr::PrefixOp { .. } => {
        cb(self);
        let Expr::PrefixOp { expr, .. } = self else {
          return;
        };
        expr.traverse_mut(cb);
      }
      Expr::Range { .. } => {
        cb(self);
        let Expr::Range { start, end, .. } = self else {
          return;
        };
        start.traverse_mut(cb);
        if let Some(end) = end {
          end.traverse_mut(cb);
        }
      }
      Expr::StaticFieldAccess { .. } => {
        cb(self);
        let Expr::StaticFieldAccess { lhs, .. } = self else {
          return;
        };
        lhs.traverse_mut(cb);
      }
      Expr::FieldAccess { .. } => {
        cb(self);
        let Expr::FieldAccess {
          lhs, field, field2, ..
        } = self
        else {
          return;
        };
        lhs.traverse_mut(cb);
        field.traverse_mut(cb);
        if let Some(f2) = field2 {
          f2.traverse_mut(cb);
        }
      }
      Expr::Call { .. } => {
        cb(self);
        let Expr::Call { call, .. } = self else {
          return;
        };
        call.args.iter_mut().for_each(|arg| arg.traverse_mut(cb));
        call
          .kwargs
          .values_mut()
          .for_each(|kwarg| kwarg.traverse_mut(cb));
      }
      Expr::Closure { .. } => {
        cb(self);
        let Expr::Closure { body, .. } = self else {
          return;
        };
        Rc::make_mut(body)
          .0
          .iter_mut()
          .for_each(|stmt| stmt.traverse_exprs_mut(cb));
      }
      Expr::Ident { .. } | Expr::Literal { .. } => {
        cb(self);
      }
      Expr::ArrayLiteral { .. } => {
        cb(self);
        let Expr::ArrayLiteral {
          elements: elems, ..
        } = self
        else {
          return;
        };
        for elem in elems.iter_mut() {
          elem.expr.traverse_mut(cb);
        }
      }
      Expr::MapLiteral { .. } => {
        cb(self);
        let Expr::MapLiteral { entries, .. } = self else {
          return;
        };
        for entry in entries {
          match entry {
            MapLiteralEntry::KeyValue { key: _, value } => value.traverse_mut(cb),
            MapLiteralEntry::Computed { key, value } => {
              key.traverse_mut(cb);
              value.traverse_mut(cb);
            }
            MapLiteralEntry::Splat { expr } => expr.traverse_mut(cb),
          }
        }
      }
      Expr::Conditional { .. } => {
        cb(self);
        let Expr::Conditional {
          cond,
          then,
          else_if_exprs,
          else_expr,
          ..
        } = self
        else {
          return;
        };
        cond.traverse_mut(cb);
        then.traverse_mut(cb);
        for (cond, expr) in else_if_exprs {
          cond.traverse_mut(cb);
          expr.traverse_mut(cb);
        }
        if let Some(else_expr) = else_expr {
          else_expr.traverse_mut(cb);
        }
      }
      Expr::Block { .. } => {
        cb(self);
        let Expr::Block { statements, .. } = self else {
          return;
        };
        for stmt in statements {
          stmt.traverse_exprs_mut(cb);
        }
      }
    }
  }
}

#[derive(Clone, Debug)]
pub struct ClosureBody(pub Vec<Statement>);

/// Static resolution of an identifier inside a resolved closure body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VarRes {
  Unresolved,
  /// Slot in the invocation frame (params + locals).
  Local(u16),
  /// `Local` at its last use on this path: evaluation takes the value out of the slot.
  Move(u16),
  /// Index into the closure's capture array.
  Capture(u16),
  /// The closure itself (recursive reference via its binding name).
  SelfRef,
}

/// Where a capture entry's value comes from when the closure is created.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureFrom {
  /// Enclosing frame slot (creation inside another resolved closure).
  Local(u16),
  /// Enclosing closure's capture array.
  Capture(u16),
  /// The enclosing closure itself.
  SelfRef,
  /// Name lookup in the defining `Scope` chain (+ builtin fallback) at creation time; only
  /// present on closures created at top level (nested DefScopes are hoisted through parents).
  DefScope(Sym),
}

/// Resolver output for one closure definition: frame layout + capture spec. Attached to the
/// `Expr::Closure` node and copied into `Closure` values created from it.
#[derive(Debug)]
pub struct ResolvedBody {
  /// Monotonic never-reused identity; keys the vectorizer's plan cache (ABA-safe by
  /// construction, unlike pointer comparison).
  pub id: u64,
  pub n_slots: u16,
  pub captures: Vec<(Sym, CaptureFrom)>,
  /// Starting frame slot per param; pattern params occupy a contiguous run of slots in
  /// `visit_idents` order.
  pub param_slots: Vec<u16>,
  /// Every param is a plain identifier, so positional args bind one slot each.
  pub ident_params: bool,
  /// What a closure synthesized from a user's closure is, for diagnostics reported at the user's
  /// closure; `None` for closures the user wrote.
  pub role: Option<&'static str>,
}

pub(crate) fn next_resolved_body_id() -> u64 {
  use std::sync::atomic::{AtomicU64, Ordering};
  static NEXT: AtomicU64 = AtomicU64::new(1);
  NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug)]
pub enum FunctionCallTarget {
  Name(Sym),
  Literal(Rc<Callable>),
}

#[derive(Clone, Debug)]
pub struct FunctionCall {
  pub target: FunctionCallTarget,
  /// Static resolution of a `Name` target inside a resolved closure body.
  pub target_res: VarRes,
  pub args: Vec<Expr>,
  pub kwargs: FxHashMap<Sym, Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
  Add,
  Sub,
  Mul,
  Div,
  Mod,
  Gt,
  Lt,
  Gte,
  Lte,
  Eq,
  Neq,
  And,
  Or,
  BitAnd,
  Pipeline,
  Map,
  Nullish,
}

pub(crate) fn eval_range(
  start: &Value,
  end: Option<&Value>,
  inclusive: bool,
) -> Result<Value, ErrorStack> {
  let Value::Int(start) = start else {
    return Err(ErrorStack::new(format!(
      "Range start must be an integer, found: {start:?}",
    )));
  };
  let end = match end {
    Some(end) => {
      let Value::Int(mut end) = end else {
        return Err(ErrorStack::new(format!(
          "Range end must be an integer, found: {end:?}",
        )));
      };
      if inclusive {
        end += 1;
      }
      Some(end)
    }
    None => None,
  };

  Ok(Value::Sequence(Rc::new(IntRange { start: *start, end })))
}

// it would be great if these could somehow be made const rather than static
static mut OP_DEF_SHORTHANDS_INITIALIZED: bool = false;

static mut BINOP_DEF_IX_TABLE: [(usize, bool); 17] = [(usize::MAX, false); 17];
static mut UNOP_DEF_IX_TABLE: [usize; 3] = [usize::MAX; 3];

// Per-(op, lhs type bit, rhs type bit) resolved signature index (+1; 0 = no match), so the
// hot path skips the per-call overload scan. Resolution is purely type-driven, so this is
// exact, not a heuristic cache.
const N_TY: usize = crate::TYPE_FLAG_COUNT;
static mut BINOP_RESOLVED_DEF_TABLE: [[[u8; N_TY]; N_TY]; 17] = [[[0; N_TY]; N_TY]; 17];
static mut UNOP_RESOLVED_DEF_TABLE: [[u8; N_TY]; 3] = [[0; N_TY]; 3];

pub(crate) fn maybe_init_op_def_shorthands() {
  unsafe {
    if OP_DEF_SHORTHANDS_INITIALIZED {
      return;
    }

    BINOP_DEF_IX_TABLE = [
      (get_builtin_fn_sig_entry_ix("add").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("sub").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("mul").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("div").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("mod").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("gt").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("lt").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("gte").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("lte").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("eq").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("neq").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("and").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("or").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("bit_and").unwrap(), false),
      (get_builtin_fn_sig_entry_ix("bit_or").unwrap(), false), // Pipeline
      (get_builtin_fn_sig_entry_ix("map").unwrap(), true),
      (0, false), // Nullish
    ];

    UNOP_DEF_IX_TABLE = [
      get_builtin_fn_sig_entry_ix("neg").unwrap(),
      get_builtin_fn_sig_entry_ix("pos").unwrap(),
      get_builtin_fn_sig_entry_ix("not").unwrap(),
    ];

    for op_ix in 0..BinOp::Nullish as usize {
      let (fn_entry_ix, _) = (addr_of!(BINOP_DEF_IX_TABLE) as *const (usize, bool))
        .add(op_ix)
        .read();
      for l in 0..N_TY {
        for r in 0..N_TY {
          if let Some(def_ix) = crate::resolve_def_ix_for_flag_pair(fn_entry_ix, 1 << l, 1 << r) {
            debug_assert!(def_ix < 255);
            (addr_of_mut!(BINOP_RESOLVED_DEF_TABLE) as *mut u8)
              .add(op_ix * N_TY * N_TY + l * N_TY + r)
              .write(def_ix as u8 + 1);
          }
        }
      }
    }
    for op_ix in 0..3usize {
      let fn_entry_ix = (addr_of!(UNOP_DEF_IX_TABLE) as *const usize)
        .add(op_ix)
        .read();
      for f in 0..N_TY {
        if let Some(def_ix) = crate::resolve_def_ix_for_flag(fn_entry_ix, 1 << f) {
          debug_assert!(def_ix < 255);
          (addr_of_mut!(UNOP_RESOLVED_DEF_TABLE) as *mut u8)
            .add(op_ix * N_TY + f)
            .write(def_ix as u8 + 1);
        }
      }
    }
  }
}

impl BinOp {
  /// Takes operands by value so texture arms can reuse uniquely-owned buffers in place;
  /// callers that retain their values clone (an `Rc` bump), which correctly disables the
  /// in-place path.
  pub fn apply(
    &self,
    ctx: &EvalCtx,
    lhs: Value,
    rhs: Value,
    pre_resolved_def_ix: Option<usize>,
  ) -> Result<Value, ErrorStack> {
    match *self {
      BinOp::Pipeline => {
        // eval as a pipeline operator if the rhs is a callable
        // `t | path` and `p | field` are calls; path | path and field | field stay unions
        let callee = match (&lhs, &rhs) {
          (_, Value::Callable(callable)) => Some(callable),
          (Value::Int(_) | Value::Float(_), Value::Path(path)) => Some(path.as_callable()),
          (Value::Vec2(_), Value::Sdf2d(sdf)) => Some(sdf.as_callable()),
          _ => None,
        };
        if let Some(callable) = callee {
          return ctx
            .invoke_callable_owned(callable, &mut [lhs], EMPTY_KWARGS)
            .map_err(|err| err.wrap("Error invoking callable in pipeline"));
        }
      }
      BinOp::Nullish => return Ok(if matches!(lhs, Value::Nil) { rhs } else { lhs }),
      _ => (),
    }

    {
      let def_ix = match pre_resolved_def_ix {
        Some(pre_resolved_def_ix) => pre_resolved_def_ix,
        None => self.resolve_def_ix(ctx, &lhs, &rhs)?,
      };

      match self {
        BinOp::Add => add_impl(def_ix, lhs, rhs),
        BinOp::Sub => sub_impl(ctx, def_ix, lhs, rhs),
        BinOp::Mul => mul_impl(def_ix, lhs, rhs),
        BinOp::Div => div_impl(def_ix, lhs, rhs),
        BinOp::Mod => mod_impl(def_ix, lhs, rhs),
        BinOp::Gt => numeric_bool_op_impl::<{ BoolOp::Gt }>(def_ix, &lhs, &rhs),
        BinOp::Lt => numeric_bool_op_impl::<{ BoolOp::Lt }>(def_ix, &lhs, &rhs),
        BinOp::Gte => numeric_bool_op_impl::<{ BoolOp::Gte }>(def_ix, &lhs, &rhs),
        BinOp::Lte => numeric_bool_op_impl::<{ BoolOp::Lte }>(def_ix, &lhs, &rhs),
        BinOp::Eq => eq_impl(def_ix, &lhs, &rhs),
        BinOp::Neq => neq_impl(def_ix, &lhs, &rhs),
        BinOp::And => and_impl(def_ix, &lhs, &rhs),
        BinOp::Or => or_impl(def_ix, &lhs, &rhs),
        BinOp::BitAnd => bit_and_impl(ctx, def_ix, &lhs, &rhs),
        BinOp::Map => {
          // this operator acts the same as `lhs | map(rhs)`
          map_impl(ctx, def_ix, &rhs, &lhs)
        }
        // treating as bit-or
        BinOp::Pipeline => bit_or_impl(ctx, def_ix, &lhs, &rhs),
        BinOp::Nullish => {
          unreachable!("previously special-cased")
        }
      }
    }
  }

  /// Def resolution exactly as the interpreter performs it (flip table + resolved-def cache
  /// + first-match signature scan); the vectorizer uses this with phantom typed values so it
  /// accepts and rejects precisely what the scalar path does.
  pub(crate) fn resolve_def_ix(
    &self,
    ctx: &EvalCtx,
    lhs: &Value,
    rhs: &Value,
  ) -> Result<usize, ErrorStack> {
    unsafe {
      let (fn_sig_entry_ix, args_flipped) = (addr_of!(BINOP_DEF_IX_TABLE) as *const (usize, bool))
        .add(*self as usize)
        .read();
      let (arg1, arg2) = if args_flipped { (rhs, lhs) } else { (lhs, rhs) };
      let resolved = (addr_of!(BINOP_RESOLVED_DEF_TABLE) as *const u8)
        .add((*self as usize) * N_TY * N_TY + arg1.type_flag_ix() * N_TY + arg2.type_flag_ix())
        .read();
      if resolved != 0 {
        Ok((resolved - 1) as usize)
      } else {
        get_binop_def_ix(ctx, fn_sig_entry_ix, arg1, arg2)
      }
    }
  }

  pub fn get_builtin_fn_name(&self) -> Option<&'static str> {
    let name = match self {
      BinOp::Add => "add",
      BinOp::Sub => "sub",
      BinOp::Mul => "mul",
      BinOp::Div => "div",
      BinOp::Mod => "mod",
      BinOp::Gt => "gt",
      BinOp::Lt => "lt",
      BinOp::Gte => "gte",
      BinOp::Lte => "lte",
      BinOp::Eq => "eq",
      BinOp::Neq => "neq",
      BinOp::And => "and",
      BinOp::Or => "or",
      BinOp::BitAnd => "bit_and",
      BinOp::Pipeline | BinOp::Nullish => {
        return None;
      }
      BinOp::Map => "map",
    };
    Some(name)
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrefixOp {
  Neg,
  Pos,
  Not,
}

impl PrefixOp {
  pub fn get_builtin_fn_name(&self) -> &'static str {
    match self {
      PrefixOp::Neg => "neg",
      PrefixOp::Pos => "pos",
      PrefixOp::Not => "not",
    }
  }

  pub fn apply(&self, ctx: &EvalCtx, val: Value) -> Result<Value, ErrorStack> {
    let def_ix = unsafe {
      let resolved = (addr_of!(UNOP_RESOLVED_DEF_TABLE) as *const u8)
        .add((*self as usize) * N_TY + val.type_flag_ix())
        .read();
      if resolved != 0 {
        (resolved - 1) as usize
      } else {
        let fn_sig_entry_ix = (addr_of!(UNOP_DEF_IX_TABLE) as *const usize)
          .add(*self as usize)
          .read();
        get_unop_def_ix(ctx, fn_sig_entry_ix, &val)?
      }
    };

    match self {
      PrefixOp::Neg => neg_impl(def_ix, val),
      PrefixOp::Pos => pos_impl(def_ix, &val),
      PrefixOp::Not => not_impl(def_ix, &val),
    }
  }
}

fn parse_fn_call(ctx: &EvalCtx, func_call: Pair<Rule>) -> Result<Expr, ErrorStack> {
  let (line, col) = func_call.line_col();
  let loc = ctx.add_source_loc(line, col);

  if func_call.as_rule() != Rule::func_call {
    return Err(
      ErrorStack::new(format!(
        "`parse_func_call` can only handle `func_call` rules, found: {:?}",
        func_call.as_rule()
      ))
      .with_loc(line as u32, col as u32),
    );
  }

  let mut inner = func_call.into_inner();
  // this contains `fn_name(`
  let name = inner.next().unwrap().as_str();
  // trim to just `fn_name`
  let name = &name[..name.len() - 1];
  let name = ctx.interned_symbols.intern(name);

  let mut args: Vec<Expr> = Vec::new();
  let mut kwargs: FxHashMap<Sym, Expr> = FxHashMap::default();
  for arg in inner {
    let arg = arg.into_inner().next().unwrap();
    match arg.as_rule() {
      Rule::keyword_arg => {
        let mut inner = arg.into_inner();
        let id = ctx.interned_symbols.intern(inner.next().unwrap().as_str());
        let value = inner.next().unwrap();
        let value_expr = parse_node(ctx, value)?;
        kwargs.insert(id, value_expr);
      }
      Rule::expr => {
        let expr = parse_expr(ctx, arg)?;
        args.push(expr);
      }
      _ => unreachable!(
        "Unexpected argument rule in function call: {:?}",
        arg.as_rule()
      ),
    }
  }

  Ok(Expr::Call {
    call: FunctionCall {
      target_res: VarRes::Unresolved,
      target: FunctionCallTarget::Name(name),
      args,
      kwargs,
    },
    loc,
  })
}

/// Location just past a rule's last token, used to bound the scope a block or closure opens.
fn end_source_loc(ctx: &EvalCtx, pair: &Pair<Rule>) -> SourceLoc {
  let (line, col) = pair.as_span().end_pos().line_col();
  ctx.add_source_loc(line, col)
}

fn parse_node(ctx: &EvalCtx, expr: Pair<Rule>) -> Result<Expr, ErrorStack> {
  let (line, col) = expr.line_col();
  let loc = ctx.add_source_loc(line, col);

  match expr.as_rule() {
    Rule::int => {
      let int_str = expr.as_str();
      let normalized = int_str.replace('_', "");
      normalized
        .parse::<i64>()
        .map(|i| Expr::Literal {
          value: Value::Int(i),
          loc,
        })
        .map_err(|_| {
          ErrorStack::new(format!("Invalid integer: {int_str}")).with_loc(line as u32, col as u32)
        })
    }
    Rule::hex_int => {
      let hex_str = expr.as_str();
      let normalized = hex_str.replace('_', "");
      i64::from_str_radix(&normalized[2..], 16)
        .map(|i| Expr::Literal {
          value: Value::Int(i),
          loc,
        })
        .map_err(|_| {
          ErrorStack::new(format!("Invalid hex integer: {hex_str}"))
            .with_loc(line as u32, col as u32)
        })
    }
    Rule::float => {
      let float_str = expr.as_str();
      let normalized = float_str.replace('_', "");
      normalized
        .parse::<f32>()
        .map(|i| Expr::Literal {
          value: Value::Float(i),
          loc,
        })
        .map_err(|_| {
          ErrorStack::new(format!("Invalid float: {float_str}")).with_loc(line as u32, col as u32)
        })
    }
    Rule::ident | Rule::global_ident => Ok(Expr::Ident {
      res: VarRes::Unresolved,
      name: ctx.interned_symbols.intern(expr.as_str()),
      loc,
    }),
    Rule::term => {
      // Delegate to inner; the inner will have its own location
      let inner = expr.into_inner().next().unwrap();
      parse_node(ctx, inner)
    }
    Rule::func_call => parse_fn_call(ctx, expr),
    Rule::expr => parse_expr(ctx, expr),
    Rule::closure => {
      let end_loc = end_source_loc(ctx, &expr);
      let mut inner = expr.into_inner();
      let mut args_list = inner.next().unwrap();
      let outer_type_params = ctx.type_scope.borrow().params.len();
      if args_list.as_rule() == Rule::type_params {
        let declared = crate::type_expr::parse_type_params_prefix(args_list.as_str(), 0)
          .ok_or_else(|| "invalid type parameters".to_owned())
          .and_then(|(params, _)| ctx.type_scope.borrow_mut().push_params(params));
        declared.map_err(|err| ErrorStack::new(err).with_loc(line as u32, col as u32))?;
        args_list = inner.next().unwrap();
      }
      let mut param_defaults = Vec::new();
      let params = args_list
        .into_inner()
        .map(|p| {
          let mut inner = p.into_inner();
          let arg = inner.next().unwrap();
          let ident = parse_destructure_pattern(ctx, arg, &mut param_defaults)?;
          let (type_hint, default_val) = if let Some(next) = inner.next() {
            let mut type_hint = None;
            let mut default_val = None;
            if next.as_rule() == Rule::atom_type_hint {
              type_hint = Some(parse_type_hint(ctx, next).map_err(|err| {
                ErrorStack::new(err)
                  .wrap(format!(
                    "Invalid type hint for closure arg {:?}",
                    ident.debug(ctx)
                  ))
                  .with_loc(line as u32, col as u32)
              })?);
              if let Some(next) = inner.next() {
                if next.as_rule() == Rule::fn_arg_default_val {
                  default_val = Some(parse_node(ctx, next.into_inner().next().unwrap())?);
                } else {
                  unreachable!()
                }
              }
            } else if next.as_rule() == Rule::fn_arg_default_val {
              default_val = Some(parse_node(ctx, next.into_inner().next().unwrap())?);
            } else {
              unreachable!()
            }

            (type_hint, default_val)
          } else {
            (None, None)
          };
          Ok(ClosureArg {
            ident,
            type_hint,
            default_val,
          })
        })
        .collect::<Result<Vec<_>, ErrorStack>>()?;

      let mut next = inner.next().unwrap();
      let return_type_hint = if next.as_rule() == Rule::atom_type_hint {
        let return_type_hint = parse_type_hint(ctx, next).map_err(|err| {
          ErrorStack::new(err)
            .wrap("Invalid type hint for closure return type")
            .with_loc(line as u32, col as u32)
        })?;
        next = inner.next().unwrap();
        Some(return_type_hint)
      } else {
        None
      };

      let body = match next.as_rule() {
        Rule::bracketed_closure_body => {
          ClosureBody(parse_statements(ctx, next.into_inner(), param_defaults)?)
        }
        _ => unreachable!("Unexpected closure body rule"),
      };
      ctx
        .type_scope
        .borrow_mut()
        .params
        .truncate(outer_type_params);

      Ok(Expr::Closure {
        resolved: None,
        params: Rc::new(params),
        body: Rc::new(body),
        return_type_hint,
        loc,
        end_loc,
      })
    }
    Rule::array_literal => {
      let elems = expr
        .into_inner()
        .map(|e| match e.as_rule() {
          Rule::array_splat => parse_expr(ctx, e.into_inner().next().unwrap())
            .map(|expr| ArrayLiteralElem { expr, splat: true }),
          _ => parse_expr(ctx, e).map(|expr| ArrayLiteralElem { expr, splat: false }),
        })
        .collect::<Result<Vec<_>, ErrorStack>>()?;
      Ok(Expr::ArrayLiteral {
        elements: elems,
        loc,
      })
    }
    Rule::bool_literal => {
      let bool_str = expr.as_str();
      match bool_str {
        "true" => Ok(Expr::Literal {
          value: Value::Bool(true),
          loc,
        }),
        "false" => Ok(Expr::Literal {
          value: Value::Bool(false),
          loc,
        }),
        _ => unreachable!("Unexpected boolean literal: {bool_str}, expected 'true' or 'false'"),
      }
    }
    Rule::nil_literal => Ok(Expr::Literal {
      value: Value::Nil,
      loc,
    }),
    Rule::if_expression => {
      let mut inner = expr.into_inner();
      let cond = parse_expr(ctx, inner.next().unwrap())?;
      let then = parse_expr(ctx, inner.next().unwrap())?;
      let (else_if_exprs, else_expr): (Vec<(Expr, Expr)>, Option<_>) = 'others: {
        let Some(next) = inner.next() else {
          break 'others (Vec::new(), None);
        };
        let mut else_if_exprs = Vec::new();

        match next.as_rule() {
          Rule::else_if_expr => {
            let mut else_if_inner = next.into_inner();
            let cond = parse_expr(ctx, else_if_inner.next().unwrap())?;
            let then = parse_expr(ctx, else_if_inner.next().unwrap())?;
            else_if_exprs.push((cond, then));
          }
          Rule::else_expr => {
            let else_expr = parse_expr(ctx, next.into_inner().next().unwrap())?;
            break 'others (else_if_exprs, Some(Box::new(else_expr)));
          }
          _ => unreachable!("Unexpected rule in if expression: {:?}", next.as_rule()),
        }

        loop {
          let Some(next) = inner.next() else {
            break 'others (else_if_exprs, None);
          };
          match next.as_rule() {
            Rule::else_if_expr => {
              let mut else_if_inner = next.into_inner();
              let cond = parse_expr(ctx, else_if_inner.next().unwrap())?;
              let then = parse_expr(ctx, else_if_inner.next().unwrap())?;
              else_if_exprs.push((cond, then));
            }
            Rule::else_expr => {
              let else_expr = parse_expr(ctx, next.into_inner().next().unwrap())?;
              return Ok(Expr::Conditional {
                cond: Box::new(cond),
                then: Box::new(then),
                else_if_exprs,
                else_expr: Some(Box::new(else_expr)),
                loc,
              });
            }
            _ => unreachable!("Unexpected rule in if expression: {:?}", next.as_rule()),
          }
        }
      };

      Ok(Expr::Conditional {
        cond: Box::new(cond),
        then: Box::new(then),
        else_if_exprs,
        else_expr,
        loc,
      })
    }
    Rule::double_quote_string_literal => {
      let inner = expr.into_inner().next().unwrap();
      if inner.as_rule() != Rule::double_quote_string_inner {
        unreachable!();
      }
      let s = parse_double_quote_string_inner(inner)?;
      Ok(Expr::Literal {
        value: Value::String(s),
        loc,
      })
    }
    Rule::single_quote_string_literal => {
      let inner = expr.into_inner().next().unwrap();
      if inner.as_rule() != Rule::single_quote_string_inner {
        unreachable!();
      }
      let s = parse_single_quote_string_inner(inner)?;
      Ok(Expr::Literal {
        value: Value::String(s),
        loc,
      })
    }
    Rule::map_literal => {
      let entries = expr.into_inner();
      let mut out_entries = Vec::with_capacity(entries.len());
      for entry in entries {
        match entry.as_rule() {
          Rule::map_kv => {
            let mut inner = entry.into_inner();
            let key = inner.next().unwrap();
            if key.as_rule() == Rule::map_computed_key {
              let key_expr = parse_expr(ctx, key.into_inner().next().unwrap())?;
              let value_expr = parse_expr(ctx, inner.next().unwrap())?;
              out_entries.push(MapLiteralEntry::Computed {
                key: key_expr,
                value: value_expr,
              });
              continue;
            }
            let key = match key.as_rule() {
              Rule::double_quote_string_literal => {
                parse_double_quote_string_inner(key.into_inner().next().unwrap())?
              }
              Rule::single_quote_string_literal => {
                parse_single_quote_string_inner(key.into_inner().next().unwrap())?
              }
              Rule::ident => key.as_str().to_owned(),
              _ => unreachable!("Unexpected key rule in map literal: {:?}", key.as_rule()),
            };
            let value = inner.next().unwrap();
            let value_expr = parse_expr(ctx, value)?;
            out_entries.push(MapLiteralEntry::KeyValue {
              key,
              value: value_expr,
            });
          }
          Rule::map_splat => {
            let inner = entry.into_inner().next().unwrap();
            let expr = parse_expr(ctx, inner)?;
            out_entries.push(MapLiteralEntry::Splat { expr });
          }
          _ => panic!("Unexpected rule inside map literal: {:?}", entry.as_rule()),
        }
      }

      Ok(Expr::MapLiteral {
        entries: out_entries,
        loc,
      })
    }
    Rule::block_expr => parse_block_expr(ctx, expr),
    _ => unimplemented!(
      "unimplemented node type for parse_node: {:?}",
      expr.as_rule()
    ),
  }
}

fn parse_double_quote_string_inner(pair: Pair<Rule>) -> Result<String, ErrorStack> {
  let (line, col) = pair.line_col();
  if pair.as_rule() != Rule::double_quote_string_inner {
    return Err(
      ErrorStack::new(format!(
        "`parse_double_quote_string_inner` can only handle `double_quote_string_inner` rules, \
         found: {:?}",
        pair.as_rule()
      ))
      .with_loc(line as u32, col as u32),
    );
  }

  let mut acc = String::new();
  for inner in pair.into_inner() {
    match inner.as_rule() {
      Rule::unescaped_quote_str_content => {
        acc.push_str(inner.as_str());
      }
      Rule::escaped_double_quote => acc.push('"'),
      Rule::escaped_backslash => acc.push('\\'),
      Rule::escaped_newline => acc.push('\n'),
      Rule::escaped_tab => acc.push('\t'),
      Rule::double_quote_string_inner => {
        acc.push_str(parse_double_quote_string_inner(inner)?.as_str());
      }
      _ => unreachable!(
        "Unexpected rule in double quote string inner: {:?}",
        inner.as_rule()
      ),
    }
  }

  Ok(acc)
}

fn parse_single_quote_string_inner(pair: Pair<Rule>) -> Result<String, ErrorStack> {
  let (line, col) = pair.line_col();
  if pair.as_rule() != Rule::single_quote_string_inner {
    return Err(
      ErrorStack::new(format!(
        "`parse_single_quote_string_inner` can only handle `single_quote_string_inner` rules, \
         found: {:?}",
        pair.as_rule()
      ))
      .with_loc(line as u32, col as u32),
    );
  }

  let mut acc = String::new();
  for inner in pair.into_inner() {
    match inner.as_rule() {
      Rule::unescaped_apos_str_content => {
        acc.push_str(inner.as_str());
      }
      Rule::escaped_single_quote => acc.push('\''),
      Rule::escaped_backslash => acc.push('\\'),
      Rule::escaped_newline => acc.push('\n'),
      Rule::escaped_tab => acc.push('\t'),
      Rule::single_quote_string_inner => {
        acc.push_str(parse_single_quote_string_inner(inner)?.as_str());
      }
      _ => unreachable!(
        "Unexpected rule in single quote string inner: {:?}",
        inner.as_rule()
      ),
    }
  }

  Ok(acc)
}

fn parse_block_expr(ctx: &EvalCtx, expr: Pair<Rule>) -> Result<Expr, ErrorStack> {
  let (line, col) = expr.line_col();
  let loc = ctx.add_source_loc(line, col);
  let end_loc = end_source_loc(ctx, &expr);

  if expr.as_rule() != Rule::block_expr {
    return Err(
      ErrorStack::new(format!(
        "`parse_block_expr` can only handle `block_expr` rules, found: {:?}",
        expr.as_rule()
      ))
      .with_loc(line as u32, col as u32),
    );
  }

  let statements = parse_statements(ctx, expr.into_inner(), Vec::new())?;

  Ok(Expr::Block {
    statements,
    loc,
    end_loc,
  })
}

pub fn parse_expr(ctx: &EvalCtx, expr: Pair<Rule>) -> Result<Expr, ErrorStack> {
  if expr.as_rule() == Rule::block_expr {
    return parse_block_expr(ctx, expr);
  }

  if expr.as_rule() != Rule::expr {
    panic!(
      "`parse_expr` can only handle `expr` rules, found: {:?}",
      expr.as_rule()
    );
  }

  PRATT_PARSER
    .map_primary(|primary| -> Result<Expr, ErrorStack> {
      match primary.as_rule() {
        Rule::chained_term => parse_chained_term(ctx, primary),
        _ => unimplemented!("Unexpected primary rule: {:?}", primary.as_rule()),
      }
    })
    .map_prefix(|op, expr| {
      let (line, col) = op.line_col();
      let loc = ctx.add_source_loc(line, col);
      match op.as_rule() {
        Rule::neg_op => Ok(Expr::PrefixOp {
          op: PrefixOp::Neg,
          expr: Box::new(expr?),
          loc,
        }),
        Rule::pos_op => Ok(Expr::PrefixOp {
          op: PrefixOp::Pos,
          expr: Box::new(expr?),
          loc,
        }),
        Rule::negate_op => Ok(Expr::PrefixOp {
          op: PrefixOp::Not,
          expr: Box::new(expr?),
          loc,
        }),
        _ => unreachable!("Unexpected prefix operator rule: {:?}", op.as_rule()),
      }
    })
    .map_postfix(|start, _open_range_op| {
      let start = start?;
      Ok(Expr::Range {
        loc: start.loc(),
        start: Box::new(start),
        end: None,
        inclusive: false,
      })
    })
    .map_infix(|lhs, op, rhs| {
      let bin_op = match op.as_rule() {
        Rule::add_op => BinOp::Add,
        Rule::sub_op => BinOp::Sub,
        Rule::mul_op => BinOp::Mul,
        Rule::div_op => BinOp::Div,
        Rule::pipeline_op => BinOp::Pipeline,
        Rule::range_op | Rule::range_inclusive_op => {
          let start = lhs?;
          return Ok(Expr::Range {
            loc: start.loc(),
            start: Box::new(start),
            end: Some(Box::new(rhs?)),
            inclusive: op.as_rule() == Rule::range_inclusive_op,
          });
        }
        Rule::par_map_op => {
          let seq = lhs?;
          let name = "par_map";
          return Ok(Expr::Call {
            loc: seq.loc(),
            call: FunctionCall {
              target: FunctionCallTarget::Literal(Rc::new(Callable::Builtin {
                fn_entry_ix: get_builtin_fn_sig_entry_ix(name).unwrap(),
                fn_impl: crate::builtins::resolve_builtin_impl(name),
                pre_resolved_signature: None,
                sig_cache: Default::default(),
              })),
              target_res: VarRes::Unresolved,
              args: vec![rhs?, seq],
              kwargs: FxHashMap::default(),
            },
          });
        }
        Rule::gte_op => BinOp::Gte,
        Rule::lte_op => BinOp::Lte,
        Rule::gt_op => BinOp::Gt,
        Rule::lt_op => BinOp::Lt,
        Rule::eq_op => BinOp::Eq,
        Rule::neq_op => BinOp::Neq,
        Rule::mod_op => BinOp::Mod,
        Rule::and_op => BinOp::And,
        Rule::bit_and_op => BinOp::BitAnd,
        Rule::or_op => BinOp::Or,
        Rule::map_op => BinOp::Map,
        Rule::nullish_op => BinOp::Nullish,
        _ => {
          let (line, col) = op.line_col();
          return Err(
            ErrorStack::new(format!("Unhandled operator rule: {:?}", op.as_rule()))
              .with_loc(line as u32, col as u32),
          );
        }
      };
      let lhs = lhs?;
      let loc = lhs.loc();
      Ok(Expr::BinOp {
        op: bin_op,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs?),
        pre_resolved_def_ix: None,
        loc,
      })
    })
    .parse(expr.into_inner())
}

fn parse_chained_term(ctx: &EvalCtx, chained: Pair<Rule>) -> Result<Expr, ErrorStack> {
  if chained.as_rule() != Rule::chained_term {
    unreachable!(
      "`parse_chained_term` can only handle `chained_term` rules, found: {:?}",
      chained.as_rule()
    );
  }

  let mut inner = chained.into_inner();
  let term = inner.next().expect("chained_term must contain a term");
  let mut prev_end = term.as_span().end();
  let mut expr = parse_node(ctx, term)?;

  for postfix in inner {
    if postfix.as_rule() != Rule::chained_postfix {
      unreachable!(
        "expected chained_postfix in chained_term, found: {:?}",
        postfix.as_rule()
      );
    }
    let access = postfix
      .into_inner()
      .next()
      .expect("chained_postfix must contain a field access");
    let access_span = access.as_span();
    let access_start = access_span.start();
    let access_rule = access.as_rule();
    let loc = expr.loc();
    match access_rule {
      Rule::static_field_access => {
        let field = access.into_inner().next().unwrap();
        let (line, col) = field.line_col();
        expr = Expr::StaticFieldAccess {
          lhs: Box::new(expr),
          field: field.as_str().to_owned(),
          loc,
          field_loc: ctx.add_source_loc(line, col),
        };
      }
      Rule::field_access => {
        // Tight `[` rule, enforced post-parse — see notes in `geoscript.pest`.
        if access_start != prev_end {
          let (line, col) = access.line_col();
          return Err(
            ErrorStack::new(
              "dynamic field access `[...]` must directly follow the preceding expression with no \
               whitespace before `[`",
            )
            .with_loc(line as u32, col as u32),
          );
        }
        let mut inner = access.into_inner();
        let index_expr = parse_expr(ctx, inner.next().unwrap())?;
        let field2 = match inner.next() {
          Some(p) => {
            if inner.next().is_some() {
              let (line, col) = p.line_col();
              return Err(
                ErrorStack::new(
                  "at most two comma-separated indices are supported in `[...]` (rows, cols)",
                )
                .with_loc(line as u32, col as u32),
              );
            }
            Some(Box::new(parse_expr(ctx, p)?))
          }
          None => None,
        };
        expr = Expr::FieldAccess {
          lhs: Box::new(expr),
          field: Box::new(index_expr),
          field2,
          loc,
        };
      }
      other => unreachable!("Unexpected chained_postfix inner rule: {other:?}"),
    }
    prev_end = access_span.end();
  }

  Ok(expr)
}

fn parse_assignment(ctx: &EvalCtx, assignment: Pair<Rule>) -> Result<Statement, ErrorStack> {
  let (line, col) = assignment.line_col();
  if assignment.as_rule() != Rule::assignment {
    return Err(
      ErrorStack::new(format!(
        "`parse_assignment` can only handle `assignment` rules, found: {:?}",
        assignment.as_rule()
      ))
      .with_loc(line as u32, col as u32),
    );
  }

  let mut inner = assignment.into_inner();
  let name = ctx.interned_symbols.intern(inner.next().unwrap().as_str());

  let mut next = inner.next().unwrap();
  let type_hint = if next.as_rule() == Rule::type_hint {
    let type_hint = parse_type_hint(ctx, next)
      .map_err(|err| ErrorStack::new(err).with_loc(line as u32, col as u32))?;
    next = inner.next().unwrap();
    Some(type_hint)
  } else {
    None
  };

  let expr = parse_expr(ctx, next)?;

  let name_loc = ctx.add_source_loc(line, col);
  Ok(Statement::Assignment {
    slot: None,
    name,
    name_loc,
    expr,
    type_hint,
  })
}

/// `name = name ?? default` per defaulted pattern leaf, in source order.
type DestructureDefaults = Vec<Statement>;

fn parse_destructure_default(
  ctx: &EvalCtx,
  pair: Pair<Rule>,
  defaults: &mut DestructureDefaults,
) -> Result<(Sym, DestructurePattern), ErrorStack> {
  let mut inner = pair.into_inner();
  let ident = inner.next().unwrap();
  let (line, col) = ident.line_col();
  let (name, loc) = (
    ctx.interned_symbols.intern(ident.as_str()),
    ctx.add_source_loc(line, col),
  );
  let default = parse_expr(ctx, inner.next().unwrap())?;
  defaults.push(Statement::Assignment {
    name,
    name_loc: loc,
    expr: Expr::BinOp {
      op: BinOp::Nullish,
      lhs: Box::new(Expr::Ident {
        res: VarRes::Unresolved,
        name,
        loc,
      }),
      rhs: Box::new(default),
      pre_resolved_def_ix: None,
      loc,
    },
    type_hint: None,
    slot: None,
  });
  Ok((name, DestructurePattern::Ident(name, loc)))
}

fn parse_destructure_pattern(
  ctx: &EvalCtx,
  pair: Pair<Rule>,
  defaults: &mut DestructureDefaults,
) -> Result<DestructurePattern, ErrorStack> {
  let (line, col) = pair.line_col();
  match pair.as_rule() {
    Rule::ident => Ok(DestructurePattern::Ident(
      ctx.interned_symbols.intern(pair.as_str()),
      ctx.add_source_loc(line, col),
    )),
    Rule::destructure_default => parse_destructure_default(ctx, pair, defaults).map(|(_, pat)| pat),
    Rule::array_destructure => parse_array_destructure(ctx, pair, defaults),
    Rule::map_destructure => parse_map_destructure(ctx, pair, defaults),
    _ => Err(
      ErrorStack::new(format!(
        "Unexpected inner destructure pattern rule: {:?}",
        pair.as_rule()
      ))
      .with_loc(line as u32, col as u32),
    ),
  }
}

fn parse_array_destructure(
  ctx: &EvalCtx,
  lhs: Pair<Rule>,
  defaults: &mut DestructureDefaults,
) -> Result<DestructurePattern, ErrorStack> {
  let elements = lhs
    .into_inner()
    .map(|pat| parse_destructure_pattern(ctx, pat, defaults))
    .collect::<Result<Vec<_>, _>>()?;
  Ok(DestructurePattern::Array(elements))
}

fn parse_map_destructure(
  ctx: &EvalCtx,
  lhs: Pair<Rule>,
  defaults: &mut DestructureDefaults,
) -> Result<DestructurePattern, ErrorStack> {
  let pat = lhs
    .into_inner()
    .map(|pair| {
      if pair.as_rule() != Rule::map_destructure_elem {
        unreachable!();
      }
      let inner = pair.into_inner().next().unwrap();
      match inner.as_rule() {
        Rule::ident => {
          let key = ctx.interned_symbols.intern(inner.as_str());
          let (line, col) = inner.line_col();
          let pat = DestructurePattern::Ident(key, ctx.add_source_loc(line, col));
          Ok((key, pat))
        }
        Rule::destructure_default => parse_destructure_default(ctx, inner, defaults),
        Rule::map_destructure_kv => {
          let mut inner = inner.into_inner();
          let lhs = inner.next().unwrap();
          let rhs = parse_destructure_pattern(ctx, inner.next().unwrap(), defaults)?;
          Ok((ctx.interned_symbols.intern(lhs.as_str()), rhs))
        }
        _ => unreachable!(
          "Unexpected map destructure pattern rule: {:?}",
          inner.as_rule()
        ),
      }
    })
    .collect::<Result<Vec<_>, _>>()?;
  Ok(DestructurePattern::Map(pat))
}

fn parse_destructure_assignment(
  ctx: &EvalCtx,
  assignment: Pair<Rule>,
  out: &mut Vec<Statement>,
) -> Result<(), ErrorStack> {
  let (line, col) = assignment.line_col();
  if assignment.as_rule() != Rule::destructure_assignment {
    return Err(
      ErrorStack::new(format!(
        "`parse_destructure_assignment` can only handle `destructure_assignment` rules, found: \
         {:?}",
        assignment.as_rule()
      ))
      .with_loc(line as u32, col as u32),
    );
  }

  let mut inner = assignment.into_inner();
  let mut defaults = Vec::new();
  let lhs = parse_destructure_pattern(ctx, inner.next().unwrap(), &mut defaults)?;
  let rhs = parse_expr(ctx, inner.next().unwrap())?;

  out.push(Statement::DestructureAssignment {
    lhs,
    rhs,
    slots: None,
  });
  out.extend(defaults);
  Ok(())
}

fn parse_return_statement(ctx: &EvalCtx, return_stmt: Pair<Rule>) -> Result<Statement, ErrorStack> {
  let (line, col) = return_stmt.line_col();
  if return_stmt.as_rule() != Rule::return_statement {
    return Err(
      ErrorStack::new(format!(
        "`parse_return_statement` can only handle `return_statement` rules, found: {:?}",
        return_stmt.as_rule()
      ))
      .with_loc(line as u32, col as u32),
    );
  }

  let mut inner = return_stmt.into_inner();
  let value = if let Some(expr) = inner.next() {
    Some(parse_expr(ctx, expr)?)
  } else {
    None
  };

  Ok(Statement::Return {
    value,
    loc: ctx.add_source_loc(line, col),
  })
}

fn parse_break_statement(ctx: &EvalCtx, return_stmt: Pair<Rule>) -> Result<Statement, ErrorStack> {
  let (line, col) = return_stmt.line_col();
  if return_stmt.as_rule() != Rule::break_statement {
    return Err(
      ErrorStack::new(format!(
        "`parse_break_statement` can only handle `break_statement` rules, found: {:?}",
        return_stmt.as_rule()
      ))
      .with_loc(line as u32, col as u32),
    );
  }

  let mut inner = return_stmt.into_inner();
  let value = if let Some(expr) = inner.next() {
    Some(parse_expr(ctx, expr)?)
  } else {
    None
  };

  Ok(Statement::Break {
    value,
    loc: ctx.add_source_loc(line, col),
  })
}

fn parse_export_statement(
  ctx: &EvalCtx,
  stmt: Pair<Rule>,
) -> Result<TopLevelStatement, ErrorStack> {
  let (line, col) = stmt.line_col();
  let mut inner = stmt.into_inner();
  let name = ctx.interned_symbols.intern(inner.next().unwrap().as_str());

  let mut next = inner.next().unwrap();
  let type_hint = if next.as_rule() == Rule::type_hint {
    let type_hint = parse_type_hint(ctx, next)
      .map_err(|err| ErrorStack::new(err).with_loc(line as u32, col as u32))?;
    next = inner.next().unwrap();
    Some(type_hint)
  } else {
    None
  };

  let expr = parse_expr(ctx, next)?;

  let name_loc = ctx.add_source_loc(line, col);
  Ok(TopLevelStatement::Export {
    name,
    name_loc,
    expr,
    type_hint,
    slot: None,
  })
}

pub fn parse_string_literal(pair: Pair<Rule>) -> String {
  match pair.as_rule() {
    Rule::double_quote_string_literal => {
      parse_double_quote_string_inner(pair.into_inner().next().unwrap()).unwrap()
    }
    Rule::single_quote_string_literal => {
      parse_single_quote_string_inner(pair.into_inner().next().unwrap()).unwrap()
    }
    _ => unreachable!("Unexpected rule for string literal in import statement: {pair:?}",),
  }
}

fn parse_import_statement(
  ctx: &EvalCtx,
  stmt: Pair<Rule>,
) -> Result<TopLevelStatement, ErrorStack> {
  let mut inner = stmt.into_inner();
  let map_destructure_pair = inner.next().unwrap();
  let (line, col) = map_destructure_pair.line_col();
  let mut defaults = Vec::new();
  let bindings = parse_map_destructure(ctx, map_destructure_pair, &mut defaults)?;
  if !defaults.is_empty() {
    return Err(
      ErrorStack::new("default values are not supported in `import` bindings")
        .with_loc(line as u32, col as u32),
    );
  }

  let string_pair = inner.next().unwrap();
  let module_name = parse_string_literal(string_pair);

  Ok(TopLevelStatement::Import {
    bindings,
    module_name,
    slots: None,
  })
}

/// Appends to `out`: a destructure with defaults lowers to several statements.
fn parse_statement(
  ctx: &EvalCtx,
  stmt: Pair<Rule>,
  out: &mut Vec<Statement>,
) -> Result<(), ErrorStack> {
  out.push(match stmt.as_rule() {
    Rule::assignment => parse_assignment(ctx, stmt)?,
    Rule::destructure_assignment => return parse_destructure_assignment(ctx, stmt, out),
    Rule::expr => Statement::Expr(parse_expr(ctx, stmt)?),
    Rule::return_statement => parse_return_statement(ctx, stmt)?,
    Rule::break_statement => parse_break_statement(ctx, stmt)?,
    Rule::EOI => return Ok(()),
    _ => unreachable!("Unexpected statement rule: {:?}", stmt.as_rule()),
  });
  Ok(())
}

fn parse_statements<'a>(
  ctx: &EvalCtx,
  stmts: impl Iterator<Item = Pair<'a, Rule>>,
  mut out: Vec<Statement>,
) -> Result<Vec<Statement>, ErrorStack> {
  for stmt in stmts {
    parse_statement(ctx, stmt, &mut out)?;
  }
  Ok(out)
}

pub(crate) fn parse_top_level_statement(
  ctx: &EvalCtx,
  stmt: Pair<Rule>,
  out: &mut Vec<TopLevelStatement>,
) -> Result<(), ErrorStack> {
  match stmt.as_rule() {
    Rule::export_statement => out.push(parse_export_statement(ctx, stmt)?),
    Rule::import_statement => out.push(parse_import_statement(ctx, stmt)?),
    Rule::type_alias => {
      let (line, col) = stmt.line_col();
      let declared = ctx.type_scope.borrow_mut().declare(stmt.as_str());
      declared.map_err(|err| ErrorStack::new(err).with_loc(line as u32, col as u32))?;
    }
    _ => {
      let mut stmts = Vec::new();
      parse_statement(ctx, stmt, &mut stmts)?;
      out.extend(stmts.into_iter().map(TopLevelStatement::Statement));
    }
  }
  Ok(())
}

#[derive(Clone, Debug)]
pub(crate) enum TrackedValue {
  /// Value is const-available and has already been evaluated
  Const(Value),
  /// Value isn't available during const eval (closure arg, or derived from a non-const binding).
  /// Type information (if known) lives in the enclosing [`ScopeTracker::types`] side-table.
  Dyn,
}

impl TrackedValue {
  pub fn as_ref<'a>(&'a self) -> TrackedValueRef<'a> {
    match self {
      TrackedValue::Const(val) => TrackedValueRef::Const(val),
      TrackedValue::Dyn => TrackedValueRef::Dyn,
    }
  }
}

#[derive(Debug)]
pub(crate) enum TrackedValueRef<'a> {
  Const(&'a Value),
  Dyn,
}

#[derive(Default, Debug)]
pub(crate) struct ScopeTracker<'a> {
  pub vars: FxHashMap<Sym, TrackedValue>,
  /// Side-table of known types for bindings in this scope frame.  Entries are populated when
  /// a binding is added with `set_with_type`; scopes walked via the parent chain contribute
  /// their own entries in [`build_type_env`].
  pub types: FxHashMap<Sym, crate::ty::AbstractType>,
  pub parent: Option<&'a ScopeTracker<'a>>,
}

impl<'a> ScopeTracker<'a> {
  pub fn wrap(parent: &'a ScopeTracker<'a>) -> Self {
    ScopeTracker {
      vars: FxHashMap::default(),
      types: FxHashMap::default(),
      parent: Some(parent),
    }
  }

  pub fn has<'b>(&'b self, name: Sym) -> bool {
    if self.vars.contains_key(name.borrow()) {
      return true;
    }
    if let Some(parent) = self.parent {
      return parent.has(name);
    }
    false
  }

  pub fn get<'b>(&'b self, name: Sym) -> Option<TrackedValueRef<'b>> {
    if let Some(val) = self.vars.get(name.borrow()) {
      return Some(val.as_ref());
    }
    if let Some(parent) = self.parent {
      return parent.get(name);
    }
    None
  }

  pub fn set(&mut self, name: Sym, value: TrackedValue) {
    self.vars.insert(name, value);
    self.types.remove(&name);
  }

  /// Insert a binding whose type is already known.  Writes the tracked value and records
  /// `ty` in the scope's side-table so that [`build_type_env`] can surface it without having
  /// to inspect the stored value.
  pub fn set_with_type(&mut self, name: Sym, value: TrackedValue, ty: crate::ty::AbstractType) {
    self.vars.insert(name, value);
    self.types.insert(name, ty);
  }

  /// A [`TypeEnv`] that resolves through this scope chain lazily; see
  /// [`crate::type_infer::TypeEnv`].
  pub fn build_type_env<'b>(&'b self, ctx: &'b EvalCtx) -> crate::type_infer::TypeEnv<'b> {
    crate::type_infer::TypeEnv::with_base(ctx, self)
  }
}

fn valid_swizzle(field: &str, arity: u8) -> bool {
  (1..=4).contains(&field.len())
    && field
      .chars()
      .all(|c| crate::swizzle_ix(c).is_some_and(|ix| ix < arity || ix >= crate::SWIZZLE_ZERO))
}

fn swizzle_result_ty(field: &str, arity: u8) -> Option<ArgType> {
  valid_swizzle(field, arity).then(|| match field.len() {
    1 => ArgType::Float,
    2 => ArgType::Vec2,
    3 => ArgType::Vec3,
    _ => ArgType::Vec4,
  })
}

/// Type-level static field access (e.g. `v.x`, `v.xyz`).  Mirrors
/// `EvalCtx::eval_static_field_access` but operates purely on types.
pub fn infer_static_field_access_ty(lhs_ty: ArgType, field: &str) -> Option<ArgType> {
  match lhs_ty {
    ArgType::Int | ArgType::Float => swizzle_result_ty(field, 1),
    ArgType::Vec2 => swizzle_result_ty(field, 2),
    ArgType::Vec3 => swizzle_result_ty(field, 3),
    ArgType::Vec4 => swizzle_result_ty(field, 4),
    // Channel count isn't in the type system; char-vs-channel validation is runtime-only.
    ArgType::Texture => valid_swizzle(field, 4).then_some(ArgType::Texture),
    _ => None,
  }
}

/// Any of the value types a texture pixel access can produce (by channel count).
fn tex_pixel_union() -> Vec<ArgType> {
  vec![ArgType::Float, ArgType::Vec2, ArgType::Vec3, ArgType::Vec4]
}

/// Type-level dynamic field access (`v[i]`, `v[s]`, `t[a, b]`).  Handles:
/// - integer index into Vec2/Vec3/Vec4 → Float
/// - string-literal field is equivalent to static field access
/// - texture indexing (int / range / comma forms)
pub fn infer_dynamic_field_access_ty(
  lhs_ty: ArgType,
  field_expr: &Expr,
  field_ty: ArgType,
  field2_ty: Option<ArgType>,
) -> Option<AbstractType> {
  if let Some(f2) = field2_ty {
    if !matches!(lhs_ty, ArgType::Texture) {
      return None;
    }
    return Some(match (field_ty, f2) {
      (ArgType::Int, ArgType::Int) => AbstractType::from_return_type(&tex_pixel_union()),
      _ => AbstractType::of(ArgType::Texture),
    });
  }
  if let Expr::Literal {
    value: Value::String(s),
    ..
  } = field_expr
  {
    return infer_static_field_access_ty(lhs_ty, s).map(AbstractType::of);
  }
  match (lhs_ty, field_ty) {
    (ArgType::Vec2 | ArgType::Vec3 | ArgType::Vec4, ArgType::Int) => {
      Some(AbstractType::of(ArgType::Float))
    }
    // `t[int]` is a row view when height > 1, else the pixel value.
    (ArgType::Texture, ArgType::Int) => {
      let mut u = tex_pixel_union();
      u.push(ArgType::Texture);
      Some(AbstractType::from_return_type(&u))
    }
    (ArgType::Texture, ArgType::Sequence) => Some(AbstractType::of(ArgType::Texture)),
    _ => None,
  }
}

pub(crate) fn maybe_pre_resolve_builtin_call_signature(
  ctx: &EvalCtx,
  scope_tracker: &ScopeTracker,
  fn_entry_ix: usize,
  args: &[Expr],
  kwargs: &FxHashMap<Sym, Expr>,
) -> Result<Option<PreResolvedSignature>, ErrorStack> {
  use crate::type_infer::infer_expr;

  let mut env = scope_tracker.build_type_env(ctx);
  let mut arg_tys: Vec<ArgType> = Vec::with_capacity(args.len());
  for arg in args {
    let Some(ty) = infer_expr(ctx, &mut env, arg).as_single_arg_type() else {
      return Ok(None);
    };
    arg_tys.push(ty);
  }

  let mut kwarg_tys: Vec<(Sym, ArgType)> = Vec::with_capacity(kwargs.len());
  for (name, expr) in kwargs {
    let Some(ty) = infer_expr(ctx, &mut env, expr).as_single_arg_type() else {
      return Ok(None);
    };
    kwarg_tys.push((*name, ty));
  }

  let def = &fn_sigs().entries[fn_entry_ix].1;
  let sigs = def.signatures;

  match match_signature_by_arg_types(sigs, &arg_tys, &kwarg_tys) {
    Some(sig_match) => Ok(Some(PreResolvedSignature {
      def_ix: sig_match.def_ix,
      arg_refs: sig_match.arg_refs.into_iter().collect(),
    })),
    None => Ok(None),
  }
}

/// Bind a closure's declared parameters into `scope` as [`TrackedValue::Dyn`] entries,
/// attaching any declared parameter type as an `AbstractType` side-table entry so that
/// later type inference inside the closure body sees the parameter's type.
pub(crate) fn bind_closure_params_into_scope(scope: &mut ScopeTracker, params: &[ClosureArg]) {
  for param in params {
    for ident in param.ident.iter_idents() {
      let ty_hint = match param.ident {
        DestructurePattern::Ident(_, _) => param.type_hint.as_ref(),
        DestructurePattern::Map(_) | DestructurePattern::Array(_) => None,
      };
      match ty_hint.map(TypeHint::trusted) {
        None | Some(AbstractType::Unknown) => scope.set(ident, TrackedValue::Dyn),
        Some(ty) => scope.set_with_type(ident, TrackedValue::Dyn, ty),
      }
    }
  }
}

/// Record the result of a non-const binding (an `Assignment` / `Export` / closure-local whose
/// RHS did not fold to a literal) into `scope`.
///
/// Honors an explicit `type_hint` or runs shared forward inference to recover the RHS type.  The
/// full [`AbstractType`] produced by inference is preserved — it is *not* flattened through
/// `.as_single_arg_type()` — so richer variants (`PartiallyApplied`, `Union`, etc.) stay available
/// to downstream type queries.
pub(crate) fn record_non_const_binding(
  ctx: &EvalCtx,
  scope: &mut ScopeTracker,
  name: Sym,
  expr: &Expr,
  type_hint: Option<&TypeHint>,
) {
  let ty = match type_hint {
    Some(hint) => hint.trusted(),
    None => {
      let mut env = scope.build_type_env(ctx);
      crate::type_infer::infer_expr(ctx, &mut env, expr)
    }
  };
  if matches!(ty, AbstractType::Unknown) {
    scope.set(name, TrackedValue::Dyn);
  } else {
    scope.set_with_type(name, TrackedValue::Dyn, ty);
  }
}

/// This doesn't disambiguate between builtin fn calls and calling user-defined functions.
pub fn traverse_fn_calls(program: &Program, mut cb: impl FnMut(Sym)) {
  let mut cb = move |expr: &Expr| {
    if let Expr::Call {
      call: FunctionCall {
        target: FunctionCallTarget::Name(name),
        ..
      },
      ..
    } = expr
    {
      cb(*name)
    }
  };

  for stmt in &program.statements {
    stmt.traverse_exprs(&mut cb);
  }
}

#[test]
fn test_space_between_fn_call_parens_not_allowed() {
  let code = "x = add (1, 2)";

  let ctx = EvalCtx::default();
  crate::parse_program_src(&ctx, code).unwrap_err();
}

#[test]
fn test_if_with_parens_condition() {
  let code = r#"
x = if (1 == 1) {
  1
} else {
  0
}"#;

  let ctx = super::parse_and_eval_program(code).unwrap();
  let x = ctx.get_global("x").unwrap().as_int().unwrap();
  assert_eq!(x, 1);
}

#[test]
fn test_numeric_separators_in_int_literals() {
  let code = r#"
a = 100_000
b = 0xFF_FF
"#;

  let ctx = super::parse_and_eval_program(code).unwrap();
  let a = ctx.get_global("a").unwrap().as_int().unwrap();
  let b = ctx.get_global("b").unwrap().as_int().unwrap();
  assert_eq!(a, 100000);
  assert_eq!(b, 0xFFFF);
}

#[test]
fn test_numeric_separators_in_float_literals() {
  let code = r#"
x = 1_234.5_6
y = 10_0.
"#;

  let ctx = super::parse_and_eval_program(code).unwrap();
  let x = ctx.get_global("x").unwrap().as_float().unwrap();
  let y = ctx.get_global("y").unwrap().as_float().unwrap();
  assert_eq!(x, 1234.56_f32);
  assert_eq!(y, 100.0_f32);
}

#[test]
fn test_single_line_closure_chaining() {
  let code = r#"
x = [1,2,3]
  -> |x| x * 2
  -> |x| x + 1
  | reduce(add)
"#;

  let ctx = super::parse_and_eval_program(code).unwrap();
  let x = ctx.get_global("x").unwrap().as_int().unwrap();
  assert_eq!(x, 1 * 2 + 1 + 2 * 2 + 1 + 3 * 2 + 1);
}

#[test]
fn test_single_line_closure_chaining_2() {
  let code = r#"
x = |x: int| {
  0..=2
    -> |i: int| add(i, x)
    -> |v: int| v * 2
}

x = x(3) | reduce(add)
"#;

  let ctx = super::parse_and_eval_program(code).unwrap();
  let x = ctx.get_global("x").unwrap().as_int().unwrap();
  assert_eq!(x, (0 + 3) * 2 + (1 + 3) * 2 + (2 + 3) * 2);
}

#[test]
fn test_single_line_closure_chaining_3() {
  let code = r#"
chip = |a: num, b: num, x_rad: num, y_rad: num, n_contours: int, resolution: int|: mesh {
  shape = |t: num|: vec3 {
    x = x_rad * cos(2 * pi * t)
    y = y_rad * sin(2 * pi * t)
    z = ((x*x) / (a*a)) - ((y*y) / (b*b))
    v3(x, y, z*0.03)
  }

  0..=n_contours
    -> |contour_ix: int| {
      0..resolution
        -> |i: int| shape(i / resolution)
        -> |v: vec3| v * (contour_ix / n_contours)
    }
    | stitch_contours
    | extrude(up=v3(0,0,0.1))
    | rot(-pi/2, 0, 0)
}
x = chip(1, 1, 1, 1, 10, 10)
"#;

  let ctx = super::parse_and_eval_program(code).unwrap();
  let _x = ctx.get_global("x").unwrap().as_mesh().unwrap();
}

#[test]
fn test_parenthesized_expr_fn_call_disambiguation() {
  let code = r#"
x = box(1)
foo = box(2)
(x + foo) | render
"#;

  let ctx = super::parse_and_eval_program(code).unwrap();
  let _rendered = ctx.rendered_meshes.into_inner().into_iter().next().unwrap();
}

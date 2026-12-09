use std::{
  cell::{Cell, RefCell},
  fmt,
  rc::Rc,
};

use crate::{
  ast::{ClosureArg, ClosureBody, SourceLoc},
  type_expr::TypeExpr,
  ArgType, ErrorStack, Sym, Value,
};

/// A type written in the source, with aliases expanded.  `ty` is everything it says; the
/// runtime checks only the tags in `mask`, so type variables and structure are static.
#[derive(Debug)]
pub struct HintData {
  pub expr: TypeExpr,
  pub ty: AbstractType,
  pub mask: u32,
  /// The one runtime tag the hint stands for, if it is not a union of several.
  pub single: Option<ArgType>,
  /// Bounds of the type variables `ty` mentions.
  pub bounds: Vec<(u8, AbstractType)>,
  /// Element type to check when the value is a sequence, unless it admits anything.
  pub elem: Option<TypeHint>,
  /// Shape to hold a callable value to.
  pub func: Option<Rc<FnHint>>,
}

#[derive(Debug)]
pub struct FnHint {
  pub params: Vec<TypeHint>,
  pub ret: TypeHint,
}

#[derive(Clone, Debug)]
pub struct TypeHint(Rc<HintData>);

impl std::ops::Deref for TypeHint {
  type Target = HintData;

  fn deref(&self) -> &HintData {
    &self.0
  }
}

impl PartialEq for TypeHint {
  fn eq(&self, other: &Self) -> bool {
    self.expr == other.expr
  }
}

impl std::hash::Hash for TypeHint {
  fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
    self.expr.hash(state)
  }
}

impl From<ArgType> for TypeHint {
  fn from(ty: ArgType) -> Self {
    Self::new(
      TypeExpr::name(ty.as_str()),
      AbstractType::of(ty),
      Vec::new(),
    )
  }
}

impl TypeHint {
  pub fn new(expr: TypeExpr, ty: AbstractType, bounds: Vec<(u8, AbstractType)>) -> Self {
    let mask = ty.possible_type_flags();
    let single = [ArgType::Any, ArgType::Numeric, ArgType::Sequence]
      .into_iter()
      .chain(PRIMS)
      .find(|tag| tag.as_bitflags() == mask);
    let exprs = match &expr {
      TypeExpr::Union(members) => members.as_slice(),
      single => std::slice::from_ref(single),
    };
    let tys = match &ty {
      AbstractType::Union(members) => members.as_slice(),
      single => std::slice::from_ref(single),
    };
    let sub = |expr: &TypeExpr, ty: &AbstractType| Self::new(expr.clone(), ty.clone(), Vec::new());
    let elem = tys.iter().find_map(AbstractType::elem).and_then(|elem_ty| {
      let mut elems = exprs.iter().filter_map(|expr| match expr {
        TypeExpr::Name { name, args } if name == "seq" => args.first().cloned(),
        _ => None,
      });
      let first = elems.next()?;
      let rest: Vec<_> = elems.collect();
      let expr = if rest.is_empty() {
        first
      } else {
        TypeExpr::Union(std::iter::once(first).chain(rest).collect())
      };
      let elem = sub(&expr, elem_ty);
      (elem.mask != ArgType::Any.as_bitflags() || elem.is_deep()).then_some(elem)
    });
    let func = tys.iter().find_map(|ty| {
      let AbstractType::Callable(callable) = ty else {
        return None;
      };
      let (params, ret) = exprs.iter().find_map(|expr| match expr {
        TypeExpr::Fn { params, ret } => Some((params, ret)),
        _ => None,
      })?;
      Some(Rc::new(FnHint {
        params: params
          .iter()
          .zip(&callable.params)
          .map(|((_, expr), param)| sub(expr, &param.ty))
          .collect(),
        ret: sub(ret, &callable.return_type),
      }))
    });
    Self(Rc::new(HintData {
      expr,
      ty,
      mask,
      single,
      bounds,
      elem,
      func,
    }))
  }

  /// What inference may assume of a value held under this hint: everything the runtime
  /// checks, which leaves out type variables.
  pub fn trusted(&self) -> AbstractType {
    self.ty.erased()
  }

  pub fn is_deep(&self) -> bool {
    self.elem.is_some() || self.func.is_some()
  }

  pub fn ptr_eq(&self, other: &Self) -> bool {
    Rc::ptr_eq(&self.0, &other.0)
  }

  pub fn validate_val(&self, val: &Value) -> Result<(), ErrorStack> {
    match self.single {
      Some(ty) => ty.validate_val(val),
      None if crate::as_fn_flags(val.as_bitflags()) & self.mask != 0 => Ok(()),
      None => Err(ErrorStack::new(format!(
        "Value {val:?} does not match type {}",
        self.expr
      ))),
    }
  }
}

impl TypeExpr {
  /// The type this expression denotes.  `name` resolves whatever is not built in: type
  /// variables, and the inline bounds of builtin signatures.
  pub fn lower(
    &self,
    name: &mut impl FnMut(&TypeExpr) -> Result<AbstractType, String>,
  ) -> Result<AbstractType, String> {
    Ok(match self {
      TypeExpr::Name { name: prim, args } => match (prim.as_str(), args.as_slice()) {
        ("any" | "_", []) => AbstractType::Unknown,
        ("seq", [elem]) => AbstractType::seq(elem.lower(name)?),
        (prim, []) if prim.parse::<ArgType>().is_ok() => AbstractType::of(prim.parse().unwrap()),
        _ => name(self)?,
      },
      TypeExpr::Union(members) => {
        let mut ty = AbstractType::NEVER;
        for member in members {
          ty = merge_types(&ty, &member.lower(name)?);
        }
        ty
      }
      TypeExpr::Fn { params, ret } => AbstractType::Callable(CallableType {
        params: params
          .iter()
          .map(|(label, ty)| {
            Ok(CallableParam {
              name: label.clone(),
              symbol: None,
              has_default: false,
              ty: ty.lower(name)?,
            })
          })
          .collect::<Result<_, String>>()?,
        return_type: Box::new(ret.lower(name)?),
      }),
      TypeExpr::Bounded { .. } => name(self)?,
    })
  }
}

/// A callable with captured arguments. Reapplication appends positional arguments and replaces
/// captured keyword arguments by name, matching runtime partial application.
#[derive(Clone, Debug)]
pub struct PartialApplication {
  pub target: Box<AbstractType>,
  pub bound_args: Vec<AbstractType>,
  pub bound_kwargs: Vec<(Sym, AbstractType)>,
}

/// One parameter of a user-defined callable (typically a closure).  Captures the declared
/// (or inferred) type of the param plus an optional display name for hover rendering.
#[derive(Clone, Debug)]
pub struct CallableParam {
  pub name: Option<String>,
  pub symbol: Option<Sym>,
  pub has_default: bool,
  pub ty: AbstractType,
}

/// Parameter shape and available return information for a user-defined closure.
#[derive(Clone, Debug)]
pub struct CallableType {
  pub params: Vec<CallableParam>,
  pub return_type: Box<AbstractType>,
}

/// A closure with unhinted parameters.  Its body has no type of its own: each call infers it
/// with the argument types of that call, memoized here.
pub struct ClosureScheme {
  pub params: Rc<Vec<ClosureArg>>,
  pub body: Rc<ClosureBody>,
  pub return_type_hint: Option<TypeHint>,
  /// Where the closure is written, if it is in the source.
  pub loc: SourceLoc,
  /// Types of the outer bindings the body can see, taken where the closure was created.
  pub captured: Vec<(Sym, AbstractType)>,
  /// Type variables of enclosing closures, as bound where this one was created.
  pub type_vars: Vec<Option<AbstractType>>,
  /// Hinted parameter types with their type variables erased, `Unknown` for the rest.
  pub shape: CallableType,
  pub memo: RefCell<Vec<(Vec<AbstractType>, Vec<Option<AbstractType>>, AbstractType)>>,
  /// Set while a body inference is running, so a recursive call doesn't re-enter it.
  pub active: Cell<bool>,
}

impl fmt::Debug for ClosureScheme {
  fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
    write!(f, "ClosureScheme({:?})", self.shape)
  }
}

/// A type-level representation of a geoscript value, used during abstract interpretation.
#[derive(Clone, Debug)]
pub enum AbstractType {
  /// The gradual type: fits everywhere and is never an error by itself.
  Unknown,
  /// A set of primitive runtime tags.  Never holds the sequence tag.  The callable tag here
  /// means a callable of unknown shape.  The empty set is the type of no value at all, which
  /// is what `[]` has for elements.
  Prim(u32),
  Seq(Rc<AbstractType>),
  /// A builtin reference retaining its canonical name and overloads.
  Builtin(String),
  /// A partial application — calling/piping into it appends new args
  /// to the bound set and re-resolves against the underlying signatures.
  PartiallyApplied(PartialApplication),
  /// A callable with known param and return types.
  Callable(CallableType),
  Closure(Rc<ClosureScheme>),
  /// A host callable with a return contract but no statically described parameter list.
  OpaqueCallable(Box<AbstractType>),
  /// A type variable of the signature being matched.  Never the type of an expression.
  Var(u8),
  /// Two or more of the above, flattened: at most one `Prim`, one `Seq`, one callable.
  Union(Vec<AbstractType>),
}

/// Set on a `Prim` whose members are not alternatives the program must handle: which one
/// it is depends on something inference cannot see (the overload picked at runtime, a
/// texture's channel count).  Strict checks pass such a type as they pass an unknown one.
pub const LOOSE: u32 = 1 << 31;

const NUMERIC: u32 = ArgType::Numeric.as_bitflags();
const SEQUENCE: u32 = ArgType::Sequence.as_bitflags();
const CALLABLE: u32 = ArgType::Callable.as_bitflags();

const PRIMS: [ArgType; 18] = [
  ArgType::Int,
  ArgType::Float,
  ArgType::Vec2,
  ArgType::Vec3,
  ArgType::Vec4,
  ArgType::Mesh,
  ArgType::Path,
  ArgType::Sdf2d,
  ArgType::Texture,
  ArgType::Light,
  ArgType::Material,
  ArgType::Sampler,
  ArgType::Mat4,
  ArgType::Map,
  ArgType::Bool,
  ArgType::String,
  ArgType::Callable,
  ArgType::Nil,
];

impl AbstractType {
  pub const NEVER: Self = Self::Prim(0);

  pub fn of(ty: ArgType) -> Self {
    Self::from_flags(ty.as_bitflags())
  }

  pub fn from_flags(flags: u32) -> Self {
    if flags == ArgType::Any.as_bitflags() {
      return Self::Unknown;
    }
    let prims = Self::Prim(flags & !SEQUENCE);
    if flags & SEQUENCE == 0 {
      prims
    } else {
      merge_types(&prims, &Self::seq(Self::Unknown))
    }
  }

  fn prim(flags: u32) -> Self {
    if (flags & !LOOSE).count_ones() < 2 {
      Self::Prim(flags & !LOOSE)
    } else {
      Self::Prim(flags)
    }
  }

  pub fn is_loose(&self) -> bool {
    matches!(self, Self::Prim(flags) if flags & LOOSE != 0)
  }

  /// This type as one of several candidates rather than a union to be handled in full.
  pub fn loose(self) -> Self {
    match self {
      Self::Prim(flags) => Self::prim(flags | LOOSE),
      other => other,
    }
  }

  pub fn seq(elem: Self) -> Self {
    Self::Seq(Rc::new(elem))
  }

  pub fn is(&self, ty: ArgType) -> bool {
    matches!(self, Self::Prim(flags) if *flags == ty.as_bitflags())
  }

  pub fn is_callable(&self) -> bool {
    matches!(
      self,
      Self::Callable(_)
        | Self::Closure(_)
        | Self::PartiallyApplied(_)
        | Self::Builtin(_)
        | Self::OpaqueCallable(_)
    )
  }

  /// Runtime type possibilities, including aggregate tags such as `num`. This is a set of
  /// candidates, not proof that any particular overload applies.
  pub fn possible_type_flags(&self) -> u32 {
    match self {
      Self::Prim(flags) => flags & !LOOSE,
      Self::Seq(_) => SEQUENCE,
      Self::Union(members) => members
        .iter()
        .fold(0, |flags, ty| flags | ty.possible_type_flags()),
      Self::Callable(_)
      | Self::Closure(_)
      | Self::PartiallyApplied(_)
      | Self::Builtin(_)
      | Self::OpaqueCallable(_) => CALLABLE,
      Self::Unknown | Self::Var(_) => ArgType::Any.as_bitflags(),
    }
  }

  pub fn from_return_type(rt: &[ArgType]) -> Self {
    if rt.is_empty() {
      return Self::Unknown;
    }
    rt.iter()
      .fold(Self::NEVER, |acc, ty| merge_types(&acc, &Self::of(*ty)))
  }

  /// Extract a single runtime tag, or None for a union or unknown.  `int | float` is the single
  /// tag `num`.  Callable values report as `ArgType::Callable` so they satisfy callable-typed
  /// param slots.
  pub fn as_single_arg_type(&self) -> Option<ArgType> {
    match self {
      Self::Prim(flags) if flags & !LOOSE == NUMERIC => Some(ArgType::Numeric),
      Self::Prim(flags) => PRIMS.into_iter().find(|ty| ty.as_bitflags() == *flags),
      Self::Seq(_) => Some(ArgType::Sequence),
      _ if self.is_callable() => Some(ArgType::Callable),
      _ => None,
    }
  }

  pub fn elem(&self) -> Option<&Self> {
    match self {
      Self::Seq(elem) => Some(elem),
      _ => None,
    }
  }

  pub fn without_prims(&self, flags: u32) -> Self {
    match self {
      Self::Prim(own) => Self::prim(own & !flags),
      Self::Union(members) => members.iter().fold(Self::NEVER, |acc, member| {
        merge_types(&acc, &member.without_prims(flags))
      }),
      other => other.clone(),
    }
  }

  /// The part of `value` that a slot of this type does not take, if any.  Unknown parts pass,
  /// and a path or field passes for a function as it does at runtime.
  pub fn rejects(&self, value: &Self) -> Option<Self> {
    fn members(ty: &AbstractType) -> &[AbstractType] {
      match ty {
        AbstractType::Union(members) => members,
        single => std::slice::from_ref(single),
      }
    }
    let slot = self.possible_type_flags();
    if slot == ArgType::Any.as_bitflags() {
      return None;
    }
    match value {
      Self::Unknown | Self::Var(_) => None,
      Self::Union(parts) => parts.iter().find_map(|part| self.rejects(part)),
      Self::Prim(flags) if flags & LOOSE != 0 => None,
      Self::Prim(flags) => {
        let mut left = flags & !slot;
        if slot & CALLABLE != 0 {
          left &= !(ArgType::Path.as_bitflags() | ArgType::Sdf2d.as_bitflags());
        }
        (left != 0).then_some(Self::Prim(left))
      }
      Self::Seq(elem) => match members(self).iter().find_map(Self::elem) {
        Some(want) => want.rejects(elem).map(|_| value.clone()),
        None => Some(value.clone()),
      },
      _ if slot & CALLABLE == 0 => Some(value.clone()),
      Self::Callable(got) => members(self).iter().find_map(|member| match member {
        Self::Callable(want) => want
          .return_type
          .rejects(&got.return_type)
          .map(|_| value.clone()),
        _ => None,
      }),
      _ => None,
    }
  }

  /// Variables replaced by the gradual type: what holds of a value whatever they stand for.
  pub fn erased(&self) -> Self {
    self.subst(&[], &|_| Self::Unknown)
  }

  /// One past the highest type variable mentioned.
  pub fn var_end(&self) -> usize {
    match self {
      Self::Var(var) => *var as usize + 1,
      Self::Seq(elem) => elem.var_end(),
      Self::Union(members) => members.iter().map(Self::var_end).max().unwrap_or(0),
      Self::Callable(callable) => callable
        .params
        .iter()
        .map(|param| param.ty.var_end())
        .fold(callable.return_type.var_end(), usize::max),
      _ => 0,
    }
  }

  pub fn has_vars(&self) -> bool {
    self.var_end() > 0
  }

  /// Replaces solved variables; an unsolved one becomes `unsolved(var)`.
  pub fn subst(&self, vars: &[Option<Self>], unsolved: &impl Fn(u8) -> Self) -> Self {
    match self {
      Self::Var(var) => match vars.get(*var as usize) {
        Some(Some(solved)) => solved.clone(),
        _ => unsolved(*var),
      },
      Self::Seq(elem) if elem.has_vars() => Self::seq(elem.subst(vars, unsolved)),
      Self::Union(members) if self.has_vars() => members.iter().fold(Self::NEVER, |acc, ty| {
        merge_types(&acc, &ty.subst(vars, unsolved))
      }),
      Self::Callable(callable) if self.has_vars() => Self::Callable(CallableType {
        params: callable
          .params
          .iter()
          .map(|param| CallableParam {
            ty: param.ty.subst(vars, unsolved),
            ..param.clone()
          })
          .collect(),
        return_type: Box::new(callable.return_type.subst(vars, unsolved)),
      }),
      _ => self.clone(),
    }
  }

  fn display_atom(&self) -> String {
    let Some(shown) = self.display_str() else {
      return "?".to_owned();
    };
    match self {
      Self::Union(_) | Self::Callable(_) | Self::Closure(_) | Self::OpaqueCallable(_) => {
        format!("<{shown}>")
      }
      Self::Prim(flags) if (flags & !LOOSE).count_ones() > 1 && flags & !LOOSE != NUMERIC => {
        format!("<{shown}>")
      }
      _ => shown,
    }
  }

  /// Format for display in hover info.  Returns a compact one-line string; rich rendering
  /// for partial applications (with remaining-param info) is done by the hover module.
  pub fn display_str(&self) -> Option<String> {
    let or_unknown = |ty: &Self| ty.display_str().unwrap_or_else(|| "?".to_owned());
    match self {
      Self::Unknown => None,
      Self::Prim(0) => Some("never".to_owned()),
      // too many candidates to be worth reading
      Self::Prim(flags) if flags & LOOSE != 0 && flags.count_ones() > 5 => None,
      Self::Prim(flags) => {
        let mut parts = Vec::new();
        if flags & NUMERIC == NUMERIC {
          parts.push("num");
        }
        for ty in PRIMS {
          let flag = ty.as_bitflags();
          if flags & flag != 0 && (flags & NUMERIC != NUMERIC || flag & NUMERIC == 0) {
            parts.push(ty.as_str());
          }
        }
        Some(parts.join(" | "))
      }
      Self::Seq(elem) => Some(match elem.display_str() {
        Some(elem) => format!("seq<{elem}>"),
        None => "seq".to_owned(),
      }),
      Self::Var(var) => Some(format!("T{var}")),
      Self::Union(members) => Some(
        members
          .iter()
          .map(|member| match member {
            Self::Prim(_) | Self::Seq(_) | Self::Var(_) => or_unknown(member),
            callable => callable.display_atom(),
          })
          .collect::<Vec<_>>()
          .join(" | "),
      ),
      Self::Builtin(name) => Some(format!("builtin {name}")),
      Self::OpaqueCallable(return_ty) => Some(format!("|…|: {}", return_ty.display_atom())),
      Self::PartiallyApplied(paf) => {
        let bound = paf
          .bound_args
          .iter()
          .map(or_unknown)
          .collect::<Vec<_>>()
          .join(", ");
        Some(format!(
          "partial {}({bound})",
          paf
            .target
            .display_str()
            .unwrap_or_else(|| "callable".to_owned())
        ))
      }
      Self::Closure(scheme) => Self::Callable(scheme.shape.clone()).display_str(),
      Self::Callable(ct) => {
        let params: Vec<String> = ct
          .params
          .iter()
          .map(|p| {
            let optional = if p.has_default { "?" } else { "" };
            match (&p.name, &p.ty) {
              (Some(n), Self::Unknown) => format!("{n}{optional}"),
              (Some(n), ty) => format!("{n}{optional}: {}", ty.display_atom()),
              (None, ty) => ty.display_atom(),
            }
          })
          .collect();
        Some(format!(
          "|{}|: {}",
          params.join(", "),
          ct.return_type.display_atom()
        ))
      }
    }
  }
}

impl PartialEq for AbstractType {
  fn eq(&self, other: &Self) -> bool {
    match (self, other) {
      (Self::Unknown, Self::Unknown) => true,
      (Self::Prim(a), Self::Prim(b)) => a == b,
      (Self::Var(a), Self::Var(b)) => a == b,
      (Self::Seq(a), Self::Seq(b)) => a == b,
      (Self::Builtin(a), Self::Builtin(b)) => a == b,
      (Self::Closure(a), Self::Closure(b)) => Rc::ptr_eq(a, b),
      (Self::OpaqueCallable(a), Self::OpaqueCallable(b)) => a == b,
      (Self::Union(a), Self::Union(b)) => a == b,
      (Self::Callable(a), Self::Callable(b)) => {
        a.return_type == b.return_type
          && a.params.len() == b.params.len()
          && a
            .params
            .iter()
            .zip(&b.params)
            .all(|(a, b)| a.ty == b.ty && a.symbol == b.symbol && a.has_default == b.has_default)
      }
      (Self::PartiallyApplied(a), Self::PartiallyApplied(b)) => {
        a.target == b.target && a.bound_args == b.bound_args && a.bound_kwargs == b.bound_kwargs
      }
      _ => false,
    }
  }
}

/// The union of two types.  Used for combining branch types from conditionals, exit types from
/// closure bodies and element types of sequences.
///
/// - `Unknown` absorbs everything.
/// - Element types of two sequences merge into one sequence type.
/// - Two different callables lose their signatures, keeping only the callable tag.
pub fn merge_types(a: &AbstractType, b: &AbstractType) -> AbstractType {
  use AbstractType::*;

  if matches!(a, Unknown) || matches!(b, Unknown) {
    return Unknown;
  }
  if matches!(b, Prim(0)) {
    return a.clone();
  }
  if matches!(a, Prim(0)) {
    return b.clone();
  }

  let mut prims = 0;
  let mut seq: Option<AbstractType> = None;
  let mut callable: Option<&AbstractType> = None;
  let mut vars: Vec<u8> = Vec::new();
  fn members(ty: &AbstractType) -> &[AbstractType] {
    match ty {
      Union(members) => members,
      single => std::slice::from_ref(single),
    }
  }
  for ty in members(a).iter().chain(members(b)) {
    match ty {
      Prim(flags) => prims |= flags,
      Seq(elem) => {
        seq = Some(match &seq {
          Some(prev) => merge_types(prev, elem),
          None => (**elem).clone(),
        })
      }
      Var(var) => {
        if !vars.contains(var) {
          vars.push(*var);
        }
      }
      Unknown => return Unknown,
      Union(_) => unreachable!("unions are flat"),
      _ if prims & CALLABLE != 0 => {}
      _ => match callable {
        Some(prev) if prev != ty => {
          prims |= CALLABLE;
          callable = None;
        }
        _ => callable = Some(ty),
      },
    }
  }
  if prims & CALLABLE != 0 {
    callable = None;
  }

  let mut out: Vec<AbstractType> = Vec::new();
  if prims != 0 {
    out.push(AbstractType::prim(prims));
  }
  out.extend(seq.map(AbstractType::seq));
  out.extend(callable.cloned());
  out.extend(vars.into_iter().map(Var));
  if out.len() == 1 {
    out.pop().unwrap()
  } else {
    Union(out)
  }
}

//! Byte codec for moving `Value`s between isolated interpreter instances of the same binary.
//!
//! `Rc`-held values are written once and referred back to by id, so sharing survives the trip.
//! Derived state (Manifold handles, BVHs, inline caches) is dropped and rebuilt on demand, and
//! meshes come out in canonical dense form, so `decode(encode(v))` is the normal form to compare
//! results in regardless of which instance produced them. Closures travel as their resolved,
//! post-optimizer AST. Input to `decode` is trusted.

use std::{any::Any, collections::BTreeMap, rc::Rc};

use fxhash::FxHashMap;
use mesh::{
  transfer::{Reader, Writer},
  LinkedMesh,
};

use crate::{
  ast::{
    ArrayLiteralElem, BinOp, CaptureFrom, ClosureArg, ClosureBody, DestructurePattern, Expr,
    FunctionCall, FunctionCallTarget, MapLiteralEntry, PrefixOp, ResolvedBody, SourceLoc,
    Statement, VarRes,
  },
  builtins::{fn_defs::fn_sigs, resolve_builtin_impl},
  materials::{Material, Sampler},
  path::Path,
  sdf2d::Sdf2d,
  seq::{EagerSeq, IntRange},
  ty::{AbstractType, CallableParam, CallableType, FnHint, TypeHint},
  type_expr::TypeExpr,
  ArgRef, Callable, Closure, ComposedFn, EvalCtx, Mat4, MeshHandle, PartiallyAppliedFn, Plane,
  PreResolvedSignature, Sequence, Sym, TexStorage, TextureFilter, TextureFormat, TextureHandle,
  TextureWrap, Value, ValueMap, Vec2, Vec4,
};

#[derive(Debug)]
pub struct NotTransferable(pub String);

pub(crate) type Res<T = ()> = Result<T, NotTransferable>;

pub(crate) fn no<T>(what: impl Into<String>) -> Res<T> {
  Err(NotTransferable(what.into()))
}

pub(crate) fn lazy_seq() -> Res {
  no("lazy sequence; `collect` it first")
}

pub(crate) fn bad(tag: u8) -> ! {
  unreachable!("transfer tag {tag}")
}

const BINOPS: [BinOp; 17] = [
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
  BinOp::And,
  BinOp::Or,
  BinOp::BitAnd,
  BinOp::Pipeline,
  BinOp::Map,
  BinOp::Nullish,
];
const PREFIX_OPS: [PrefixOp; 3] = [PrefixOp::Neg, PrefixOp::Pos, PrefixOp::Not];
const WRAPS: [TextureWrap; 3] = [TextureWrap::Repeat, TextureWrap::Clamp, TextureWrap::Mirror];
const FILTERS: [TextureFilter; 6] = [
  TextureFilter::Nearest,
  TextureFilter::Linear,
  TextureFilter::NearestMipmapNearest,
  TextureFilter::NearestMipmapLinear,
  TextureFilter::LinearMipmapNearest,
  TextureFilter::LinearMipmapLinear,
];
const FORMATS: [TextureFormat; 6] = [
  TextureFormat::Rgba8,
  TextureFormat::R8,
  TextureFormat::Rg8,
  TextureFormat::R32F,
  TextureFormat::Rg32F,
  TextureFormat::Rgba32F,
];

pub fn encode(ctx: &EvalCtx, val: &Value) -> Res<Vec<u8>> {
  let mut enc = Enc::new(ctx);
  enc.value(val)?;
  Ok(enc.w.0)
}

pub fn decode(ctx: &EvalCtx, bytes: &[u8]) -> Value {
  Dec::new(ctx, bytes).value()
}

pub struct Enc<'a> {
  ctx: &'a EvalCtx,
  pub w: Writer,
  syms: FxHashMap<Sym, u32>,
  shared: FxHashMap<*const u8, u32>,
  /// Temporaries registered in `shared`, held so their addresses can't be reused mid-encode.
  keep: Vec<Rc<Plane>>,
  /// `certain_dep_bits` of every builtin written or named so far.
  pub deps: u32,
}

pub struct Dec<'a> {
  ctx: &'a EvalCtx,
  pub r: Reader<'a>,
  syms: Vec<Sym>,
  shared: Vec<Box<dyn Any>>,
  locs: FxHashMap<[u32; 2], SourceLoc>,
}

impl<'a> Enc<'a> {
  pub fn new(ctx: &'a EvalCtx) -> Self {
    Enc {
      ctx,
      w: Writer::default(),
      syms: FxHashMap::default(),
      shared: FxHashMap::default(),
      keep: Vec::new(),
      deps: 0,
    }
  }

  pub(crate) fn shared<T: ?Sized>(
    &mut self,
    rc: &Rc<T>,
    body: impl FnOnce(&mut Self, &T) -> Res,
  ) -> Res {
    let next = self.shared.len() as u32;
    let id = *self.shared.entry(Rc::as_ptr(rc).cast()).or_insert(next);
    self.w.pod(id);
    if id == next {
      body(self, rc)?;
    }
    Ok(())
  }

  pub(crate) fn opt<T>(&mut self, v: Option<T>, body: impl FnOnce(&mut Self, T) -> Res) -> Res {
    self.w.bool(v.is_some());
    v.map_or(Ok(()), |v| body(self, v))
  }

  pub(crate) fn list<T>(
    &mut self,
    items: impl ExactSizeIterator<Item = T>,
    mut body: impl FnMut(&mut Self, T) -> Res,
  ) -> Res {
    self.w.count(items.len());
    items.into_iter().try_for_each(|item| body(self, item))
  }

  fn sym(&mut self, sym: Sym) {
    let next = self.syms.len() as u32;
    let id = *self.syms.entry(sym).or_insert(next);
    self.w.pod(id);
    if id == next {
      self.w.bool(self.ctx.interned_symbols.is_synthetic(sym));
      self.ctx.with_resolved_sym(sym, |name| self.w.str(name));
    }
  }

  /// A name that may be a builtin's: a shadowed one only preloads something unused.
  fn named(&mut self, name: Sym) {
    self.deps |= self.ctx.with_resolved_sym(name, crate::certain_dep_bits);
  }

  /// Resolved here: location ids index the sender's source map.
  fn loc(&mut self, loc: SourceLoc) {
    let (line, col) = self.ctx.resolve_loc(loc);
    self.w.pod([line, col]);
  }

  pub fn value(&mut self, val: &Value) -> Res {
    let w = &mut self.w;
    match val {
      Value::Nil => w.pod(0u8),
      Value::Int(i) => {
        w.pod(1u8);
        w.pod(*i);
      }
      Value::Float(f) => {
        w.pod(2u8);
        w.pod(*f);
      }
      Value::Vec2(v) => {
        w.pod(3u8);
        w.pod([v.x, v.y]);
      }
      Value::Vec3(v) => {
        w.pod(4u8);
        w.pod(*v);
      }
      Value::Bool(b) => {
        w.pod(5u8);
        w.bool(*b);
      }
      Value::String(s) => {
        w.pod(6u8);
        w.str(s);
      }
      Value::Vec4(v) => {
        w.pod(7u8);
        w.pod([v.x, v.y, v.z, v.w]);
      }
      Value::Mat4(m) => {
        w.pod(8u8);
        w.slice(m.as_slice());
      }
      Value::Map(map) => {
        w.pod(9u8);
        self.shared(map, |e, map| {
          e.list(map.iter().collect::<Vec<_>>().into_iter(), |e, (k, v)| {
            e.w.str(k);
            e.value(v)
          })
        })?;
      }
      Value::Sequence(seq) => {
        w.pod(10u8);
        self.shared(seq, |e, seq| seq.encode(e))?;
      }
      Value::Mesh(mesh) => {
        w.pod(11u8);
        self.shared(mesh, |e, mesh| {
          e.shared(&mesh.mesh, |e, m| {
            m.encode(&mut e.w);
            Ok(())
          })?;
          e.w.slice(mesh.transform.as_slice());
          e.opt(mesh.material.as_ref(), Self::material)
        })?;
      }
      Value::Material(mat) => {
        w.pod(12u8);
        self.material(mat)?;
      }
      Value::Sampler(sampler) => {
        w.pod(13u8);
        match &**sampler {
          Sampler::Output { tab, name, stack } => {
            w.pod(0u8);
            w.str(tab);
            w.str(name);
            w.bool(*stack);
          }
          Sampler::Library(id) => {
            w.pod(1u8);
            w.pod(*id);
          }
        }
      }
      Value::Callable(callable) => {
        w.pod(14u8);
        self.callable(callable)?;
      }
      Value::Light(_) => return no("light"),
      Value::Texture(tex) => {
        w.pod(16u8);
        self.shared(tex, |e, tex| e.texture(tex))?;
      }
      Value::Path(path) => {
        w.pod(15u8);
        self.path(path)?;
      }
      Value::Sdf2d(sdf) => {
        w.pod(17u8);
        self.shared(sdf, |e, sdf| sdf.encode(e))?;
      }
    }
    Ok(())
  }

  pub(crate) fn path(&mut self, path: &Rc<Path>) -> Res {
    self.shared(path, |e, path| path.encode(e))
  }

  /// Views are materialized, so a texture always arrives as dense planes.
  fn texture(&mut self, tex: &TextureHandle) -> Res {
    self
      .w
      .slice(&[tex.width as u32, tex.height as u32, tex.channels as u32]);
    let tags = [
      tex.wrap as u8,
      tex.min_filter.map_or(u8::MAX, |f| f as u8),
      tex.mag_filter.map_or(u8::MAX, |f| f as u8),
      tex.format.map_or(u8::MAX, |f| f as u8),
    ];
    self.w.pod(tags);
    self.w.slice(tex.transform.as_slice());
    let planes = tex.as_planes();
    self.list(planes.iter(), |e, plane| {
      e.shared(plane, |e, plane| {
        e.w.slice(plane);
        Ok(())
      })
    })?;
    self.keep.extend(planes);
    Ok(())
  }

  pub(crate) fn material(&mut self, mat: &Rc<Material>) -> Res {
    self.shared(mat, |e, mat| {
      e.opt(mat.base.as_ref(), |e, base| {
        e.w.str(base);
        Ok(())
      })?;
      e.list(mat.overrides.iter(), |e, (k, v)| {
        e.w.str(k);
        e.w.str(v);
        Ok(())
      })
    })
  }

  pub(crate) fn callable(&mut self, callable: &Rc<Callable>) -> Res {
    self.shared(callable, |e, callable| match callable {
      Callable::Builtin {
        fn_entry_ix,
        pre_resolved_signature,
        ..
      } => {
        e.w.pod(0u8);
        e.w.count(*fn_entry_ix);
        e.deps |= crate::certain_dep_bits(fn_sigs().entries[*fn_entry_ix].0);
        e.opt(pre_resolved_signature.as_ref(), |e, sig| {
          e.w.count(sig.def_ix);
          e.list(sig.arg_refs.iter(), |e, arg| match arg {
            ArgRef::Positional(ix) => {
              e.w.pod(0u8);
              e.w.count(*ix);
              Ok(())
            }
            ArgRef::Keyword(sym) => {
              e.w.pod(1u8);
              e.sym(*sym);
              Ok(())
            }
            ArgRef::Default(val) => {
              e.w.pod(2u8);
              e.value(val)
            }
          })
        })
      }
      Callable::PartiallyAppliedFn(paf) => {
        e.w.pod(1u8);
        e.callable(&paf.inner)?;
        e.list(paf.args.iter(), Self::value)?;
        e.list(paf.kwargs.iter(), |e, (k, v)| {
          e.sym(*k);
          e.value(v)
        })
      }
      Callable::Closure(closure) => {
        e.w.pod(2u8);
        e.shared(&closure.params, |e, params| e.params(params))?;
        e.shared(&closure.body, |e, body| e.list(body.0.iter(), Self::stmt))?;
        e.opt(closure.return_type_hint.as_ref(), Self::hint)?;
        e.opt(closure.stamp.as_deref(), |e, stamp| {
          e.list(stamp.params.iter(), Self::hint)?;
          e.hint(&stamp.ret)
        })?;
        e.resolved(&closure.resolved)?;
        e.list(closure.captures.iter(), Self::value)
      }
      Callable::ComposedFn(composed) => {
        e.w.pod(3u8);
        e.list(composed.inner.iter(), Self::callable)
      }
      Callable::Dynamic { name, .. } => no(format!("callable `{name}`")),
    })
  }

  fn params(&mut self, params: &[ClosureArg]) -> Res {
    self.list(params.iter(), |e, param| {
      e.pattern(&param.ident);
      e.opt(param.type_hint.as_ref(), Self::hint)?;
      e.opt(param.default_val.as_ref(), Self::expr)
    })
  }

  fn resolved(&mut self, resolved: &Rc<ResolvedBody>) -> Res {
    self.shared(resolved, |e, r| {
      e.w.pod(r.n_slots as u32);
      e.w.bool(r.ident_params);
      e.w
        .slice(&r.param_slots.iter().map(|&s| s as u32).collect::<Vec<_>>());
      e.list(r.captures.iter(), |e, (sym, from)| {
        e.sym(*sym);
        let (tag, n) = match *from {
          CaptureFrom::Local(s) => (0u8, s),
          CaptureFrom::Capture(c) => (1, c),
          CaptureFrom::SelfRef => (2, 0),
          CaptureFrom::DefScope(sym) => {
            e.w.pod(3u8);
            e.sym(sym);
            return Ok(());
          }
        };
        e.w.pod(tag);
        e.w.pod(n as u32);
        Ok(())
      })
    })
  }

  fn pattern(&mut self, pat: &DestructurePattern) {
    match pat {
      DestructurePattern::Ident(sym, loc) => {
        self.w.pod(0u8);
        self.sym(*sym);
        self.loc(*loc);
      }
      DestructurePattern::Array(items) => {
        self.w.pod(1u8);
        self.w.count(items.len());
        items.iter().for_each(|item| self.pattern(item));
      }
      DestructurePattern::Map(entries) => {
        self.w.pod(2u8);
        self.w.count(entries.len());
        for (key, pat) in entries {
          self.sym(*key);
          self.pattern(pat);
        }
      }
    }
  }

  fn slots(&mut self, slots: Option<&[u16]>) {
    self.w.bool(slots.is_some());
    if let Some(slots) = slots {
      self
        .w
        .slice(&slots.iter().map(|&s| s as u32).collect::<Vec<_>>());
    }
  }

  fn var_res(&mut self, res: VarRes) {
    let (tag, n) = match res {
      VarRes::Unresolved => (0u8, 0),
      VarRes::Local(s) => (1, s),
      VarRes::Move(s) => (2, s),
      VarRes::Capture(c) => (3, c),
      VarRes::SelfRef => (4, 0),
    };
    self.w.pod(tag);
    self.w.pod(n as u32);
  }

  fn stmt(&mut self, stmt: &Statement) -> Res {
    match stmt {
      Statement::Assignment {
        name,
        name_loc,
        expr,
        type_hint,
        slot,
      } => {
        self.w.pod(0u8);
        self.sym(*name);
        self.loc(*name_loc);
        self.expr(expr)?;
        self.opt(type_hint.as_ref(), Self::hint)?;
        self.slots(slot.as_ref().map(std::slice::from_ref));
      }
      Statement::DestructureAssignment { lhs, rhs, slots } => {
        self.w.pod(1u8);
        self.pattern(lhs);
        self.expr(rhs)?;
        self.slots(slots.as_deref());
      }
      Statement::Expr(expr) => {
        self.w.pod(2u8);
        self.expr(expr)?;
      }
      Statement::Return { value, loc } | Statement::Break { value, loc } => {
        self.w.pod(if matches!(stmt, Statement::Return { .. }) {
          3u8
        } else {
          4
        });
        self.opt(value.as_ref(), Self::expr)?;
        self.loc(*loc);
      }
    }
    Ok(())
  }

  fn expr(&mut self, expr: &Expr) -> Res {
    match expr {
      Expr::BinOp {
        op,
        lhs,
        rhs,
        pre_resolved_def_ix,
        loc,
      } => {
        self.w.pod(0u8);
        self.w.pod(*op as u8);
        self.expr(lhs)?;
        self.expr(rhs)?;
        self
          .w
          .pod(pre_resolved_def_ix.map_or(u32::MAX, |ix| ix as u32));
        self.loc(*loc);
      }
      Expr::PrefixOp { op, expr, loc } => {
        self.w.pod(1u8);
        self.w.pod(*op as u8);
        self.expr(expr)?;
        self.loc(*loc);
      }
      Expr::Range {
        start,
        end,
        inclusive,
        loc,
      } => {
        self.w.pod(2u8);
        self.expr(start)?;
        self.opt(end.as_deref(), Self::expr)?;
        self.w.bool(*inclusive);
        self.loc(*loc);
      }
      Expr::StaticFieldAccess {
        lhs,
        field,
        loc,
        field_loc,
      } => {
        self.w.pod(3u8);
        self.expr(lhs)?;
        self.w.str(field);
        self.loc(*loc);
        self.loc(*field_loc);
      }
      Expr::FieldAccess {
        lhs,
        field,
        field2,
        loc,
      } => {
        self.w.pod(4u8);
        self.expr(lhs)?;
        self.expr(field)?;
        self.opt(field2.as_deref(), Self::expr)?;
        self.loc(*loc);
      }
      Expr::Call { call, loc } => {
        self.w.pod(5u8);
        match &call.target {
          FunctionCallTarget::Name(sym) => {
            self.w.pod(0u8);
            self.named(*sym);
            self.sym(*sym);
          }
          FunctionCallTarget::Literal(callable) => {
            self.w.pod(1u8);
            self.callable(callable)?;
          }
        }
        self.var_res(call.target_res);
        self.list(call.args.iter(), Self::expr)?;
        self.list(call.kwargs.iter(), |e, (k, v)| {
          e.sym(*k);
          e.expr(v)
        })?;
        self.loc(*loc);
      }
      Expr::Closure {
        params,
        body,
        return_type_hint,
        resolved,
        loc,
        end_loc,
      } => {
        self.w.pod(6u8);
        self.shared(params, |e, params| e.params(params))?;
        self.shared(body, |e, body| e.list(body.0.iter(), Self::stmt))?;
        self.opt(return_type_hint.as_ref(), Self::hint)?;
        self.opt(resolved.as_ref(), Self::resolved)?;
        self.loc(*loc);
        self.loc(*end_loc);
      }
      Expr::Ident { name, res, loc } => {
        self.w.pod(7u8);
        self.named(*name);
        self.sym(*name);
        self.var_res(*res);
        self.loc(*loc);
      }
      Expr::ArrayLiteral { elements, loc } => {
        self.w.pod(8u8);
        self.list(elements.iter(), |e, elem| {
          e.w.bool(elem.splat);
          e.expr(&elem.expr)
        })?;
        self.loc(*loc);
      }
      Expr::MapLiteral { entries, loc } => {
        self.w.pod(9u8);
        self.list(entries.iter(), |e, entry| match entry {
          MapLiteralEntry::KeyValue { key, value } => {
            e.w.pod(0u8);
            e.w.str(key);
            e.expr(value)
          }
          MapLiteralEntry::Computed { key, value } => {
            e.w.pod(1u8);
            e.expr(key)?;
            e.expr(value)
          }
          MapLiteralEntry::Splat { expr } => {
            e.w.pod(2u8);
            e.expr(expr)
          }
        })?;
        self.loc(*loc);
      }
      Expr::Literal { value, loc } => {
        self.w.pod(10u8);
        self.value(value)?;
        self.loc(*loc);
      }
      Expr::Conditional {
        cond,
        then,
        else_if_exprs,
        else_expr,
        loc,
      } => {
        self.w.pod(11u8);
        self.expr(cond)?;
        self.expr(then)?;
        self.list(else_if_exprs.iter(), |e, (cond, then)| {
          e.expr(cond)?;
          e.expr(then)
        })?;
        self.opt(else_expr.as_deref(), Self::expr)?;
        self.loc(*loc);
      }
      Expr::Block {
        statements,
        loc,
        end_loc,
      } => {
        self.w.pod(12u8);
        self.list(statements.iter(), Self::stmt)?;
        self.loc(*loc);
        self.loc(*end_loc);
      }
    }
    Ok(())
  }

  fn hint(&mut self, hint: &TypeHint) -> Res {
    self.type_expr(&hint.expr);
    self.abstract_type(&hint.ty)?;
    self.list(hint.bounds.iter(), |e, (var, bound)| {
      e.w.pod(*var);
      e.abstract_type(bound)
    })
  }

  fn type_expr(&mut self, expr: &TypeExpr) {
    match expr {
      TypeExpr::Name { name, args } => {
        self.w.pod(0u8);
        self.w.str(name);
        self.w.count(args.len());
        args.iter().for_each(|arg| self.type_expr(arg));
      }
      TypeExpr::Union(members) => {
        self.w.pod(1u8);
        self.w.count(members.len());
        members.iter().for_each(|member| self.type_expr(member));
      }
      TypeExpr::Fn { params, ret } => {
        self.w.pod(2u8);
        self.w.count(params.len());
        for (label, ty) in params {
          self.w.str(label.as_deref().unwrap_or(""));
          self.type_expr(ty);
        }
        self.type_expr(ret);
      }
      TypeExpr::Bounded { name, bound } => {
        self.w.pod(3u8);
        self.w.str(name);
        self.type_expr(bound);
      }
    }
  }

  fn abstract_type(&mut self, ty: &AbstractType) -> Res {
    match ty {
      AbstractType::Unknown => self.w.pod(0u8),
      AbstractType::Prim(flags) => {
        self.w.pod(1u8);
        self.w.pod(*flags);
      }
      AbstractType::Seq(elem) => {
        self.w.pod(2u8);
        self.abstract_type(elem)?;
      }
      AbstractType::Var(var) => {
        self.w.pod(3u8);
        self.w.pod(*var);
      }
      AbstractType::Union(members) => {
        self.w.pod(4u8);
        self.list(members.iter(), Self::abstract_type)?;
      }
      AbstractType::Callable(callable) => {
        self.w.pod(5u8);
        self.list(callable.params.iter(), |e, param| {
          e.w.str(param.name.as_deref().unwrap_or(""));
          e.opt(param.symbol, |e, sym| {
            e.sym(sym);
            Ok(())
          })?;
          e.w.bool(param.has_default);
          e.abstract_type(&param.ty)
        })?;
        self.abstract_type(&callable.return_type)?;
      }
      AbstractType::Builtin(_)
      | AbstractType::PartiallyApplied(_)
      | AbstractType::Closure(_)
      | AbstractType::OpaqueCallable(_) => return no(format!("type hint `{ty:?}`")),
    }
    Ok(())
  }
}

impl<'a> Dec<'a> {
  pub fn new(ctx: &'a EvalCtx, bytes: &'a [u8]) -> Self {
    Dec {
      ctx,
      r: Reader(bytes),
      syms: Vec::new(),
      shared: Vec::new(),
      locs: FxHashMap::default(),
    }
  }

  pub(crate) fn shared<H: Clone + 'static>(&mut self, body: impl FnOnce(&mut Self) -> H) -> H {
    let id = self.r.pod::<u32>() as usize;
    if let Some(known) = self.shared.get(id) {
      return known.downcast_ref::<H>().unwrap().clone();
    }
    self.shared.push(Box::new(()));
    let h = body(self);
    self.shared[id] = Box::new(h.clone());
    h
  }

  pub(crate) fn opt<T>(&mut self, body: impl FnOnce(&mut Self) -> T) -> Option<T> {
    self.r.bool().then(|| body(self))
  }

  pub(crate) fn list<T, C: FromIterator<T>>(&mut self, mut body: impl FnMut(&mut Self) -> T) -> C {
    (0..self.r.count()).map(|_| body(self)).collect()
  }

  pub(crate) fn tag(&mut self) -> u8 {
    self.r.pod()
  }

  fn u16(&mut self) -> u16 {
    self.r.pod::<u32>() as u16
  }

  fn u16s(&mut self) -> Vec<u16> {
    self.r.vec::<u32>().into_iter().map(|s| s as u16).collect()
  }

  fn opt_str(&mut self) -> Option<String> {
    Some(self.r.str()).filter(|s| !s.is_empty())
  }

  fn sym(&mut self) -> Sym {
    let id = self.r.pod::<u32>() as usize;
    if let Some(sym) = self.syms.get(id) {
      return *sym;
    }
    let synthetic = self.r.bool();
    let name = self.r.str();
    let interner = &self.ctx.interned_symbols;
    let sym = if synthetic {
      interner.intern_synthetic(&name)
    } else {
      interner.intern(&name)
    };
    self.syms.push(sym);
    sym
  }

  fn loc(&mut self) -> SourceLoc {
    let at: [u32; 2] = self.r.pod();
    let ctx = self.ctx;
    *self
      .locs
      .entry(at)
      .or_insert_with(|| ctx.source_map.borrow_mut().adopt(at))
  }

  pub fn value(&mut self) -> Value {
    match self.tag() {
      0 => Value::Nil,
      1 => Value::Int(self.r.pod()),
      2 => Value::Float(self.r.pod()),
      3 => {
        let [x, y] = self.r.pod::<[f32; 2]>();
        Value::Vec2(Vec2::new(x, y))
      }
      4 => Value::Vec3(self.r.pod()),
      5 => Value::Bool(self.r.bool()),
      6 => Value::String(self.r.str()),
      7 => {
        let [x, y, z, w] = self.r.pod::<[f32; 4]>();
        Value::Vec4(Rc::new(Vec4::new(x, y, z, w)))
      }
      8 => Value::Mat4(Rc::new(Mat4::from_column_slice(&self.r.vec::<f32>()))),
      9 => Value::Map(self.shared(|d| {
        let entries = d.list(|d| (d.r.str(), d.value()));
        Rc::new(ValueMap::from_unique_entries(entries))
      })),
      10 => Value::Sequence(self.shared(|d| -> Rc<dyn Sequence> {
        match d.tag() {
          0 => Rc::new(EagerSeq::new(d.list(Self::value))),
          1 => Rc::new(IntRange {
            start: d.r.pod(),
            end: d.opt(|d| d.r.pod()),
          }),
          tag => bad(tag),
        }
      })),
      11 => Value::Mesh(self.shared(|d| {
        let mesh = d.shared(|d| Rc::new(LinkedMesh::decode(&mut d.r)));
        let transform = Mat4::from_column_slice(&d.r.vec::<f32>());
        Rc::new(MeshHandle::new_with(mesh, transform, d.opt(Self::material)))
      })),
      12 => Value::Material(self.material()),
      13 => Value::Sampler(Rc::new(match self.tag() {
        0 => Sampler::Output {
          tab: self.r.str(),
          name: self.r.str(),
          stack: self.r.bool(),
        },
        1 => Sampler::Library(self.r.pod()),
        tag => bad(tag),
      })),
      14 => Value::Callable(self.callable()),
      15 => Value::Path(self.path()),
      16 => Value::Texture(self.shared(|d| Rc::new(d.texture()))),
      17 => Value::Sdf2d(self.shared(|d| Rc::new(Sdf2d::decode(d)))),
      tag => bad(tag),
    }
  }

  pub(crate) fn path(&mut self) -> Rc<Path> {
    self.shared(|d| Rc::new(Path::decode(d)))
  }

  fn texture(&mut self) -> TextureHandle {
    let [width, height, channels] = self.r.vec::<u32>()[..] else {
      unreachable!()
    };
    let [wrap, min, mag, format] = self.r.pod::<[u8; 4]>();
    let pick = |all: &[TextureFilter], tag: u8| all.get(tag as usize).copied();
    TextureHandle {
      width: width as usize,
      height: height as usize,
      channels: channels as usize,
      wrap: WRAPS[wrap as usize],
      min_filter: pick(&FILTERS, min),
      mag_filter: pick(&FILTERS, mag),
      format: FORMATS.get(format as usize).copied(),
      transform: Mat4::from_column_slice(&self.r.vec::<f32>()),
      storage: TexStorage::planes(self.list(|d| d.shared(|d| Rc::new(Plane::adopt(d.r.vec()))))),
      mips: Default::default(),
    }
  }

  pub(crate) fn material(&mut self) -> Rc<Material> {
    self.shared(|d| {
      Rc::new(Material {
        base: d.opt(|d| d.r.str()),
        overrides: d.list::<_, BTreeMap<_, _>>(|d| (d.r.str(), d.r.str())),
      })
    })
  }

  pub(crate) fn callable(&mut self) -> Rc<Callable> {
    self.shared(|d| {
      Rc::new(match d.tag() {
        0 => {
          let fn_entry_ix = d.r.count();
          Callable::Builtin {
            fn_entry_ix,
            fn_impl: resolve_builtin_impl(fn_sigs().entries[fn_entry_ix].0),
            pre_resolved_signature: d.opt(|d| PreResolvedSignature {
              def_ix: d.r.count(),
              arg_refs: d.list(|d| match d.tag() {
                0 => ArgRef::Positional(d.r.count()),
                1 => ArgRef::Keyword(d.sym()),
                2 => ArgRef::Default(d.value()),
                tag => bad(tag),
              }),
            }),
            sig_cache: Default::default(),
          }
        }
        1 => Callable::PartiallyAppliedFn(PartiallyAppliedFn {
          inner: d.callable(),
          args: d.list(Self::value),
          kwargs: d.list(|d| (d.sym(), d.value())),
        }),
        2 => Callable::Closure(Closure {
          params: d.shared(|d| Rc::new(d.params())),
          body: d.shared(|d| Rc::new(ClosureBody(d.list(Self::stmt)))),
          return_type_hint: d.opt(Self::hint),
          stamp: d.opt(|d| {
            Rc::new(FnHint {
              params: d.list(Self::hint),
              ret: d.hint(),
            })
          }),
          resolved: d.resolved(),
          captures: d.list(Self::value),
        }),
        3 => Callable::ComposedFn(ComposedFn {
          inner: d.list(Self::callable),
        }),
        tag => bad(tag),
      })
    })
  }

  fn params(&mut self) -> Vec<ClosureArg> {
    self.list(|d| ClosureArg {
      ident: d.pattern(),
      type_hint: d.opt(Self::hint),
      default_val: d.opt(Self::expr),
    })
  }

  fn resolved(&mut self) -> Rc<ResolvedBody> {
    self.shared(|d| {
      Rc::new(ResolvedBody {
        id: crate::ast::next_resolved_body_id(),
        n_slots: d.u16(),
        ident_params: d.r.bool(),
        role: None,
        param_slots: d.u16s(),
        captures: d.list(|d| {
          let sym = d.sym();
          let from = match d.tag() {
            0 => CaptureFrom::Local(d.u16()),
            1 => CaptureFrom::Capture(d.u16()),
            2 => {
              d.u16();
              CaptureFrom::SelfRef
            }
            3 => CaptureFrom::DefScope(d.sym()),
            tag => bad(tag),
          };
          (sym, from)
        }),
      })
    })
  }

  fn pattern(&mut self) -> DestructurePattern {
    match self.tag() {
      0 => DestructurePattern::Ident(self.sym(), self.loc()),
      1 => DestructurePattern::Array(self.list(Self::pattern)),
      2 => DestructurePattern::Map(self.list(|d| (d.sym(), d.pattern()))),
      tag => bad(tag),
    }
  }

  fn slots(&mut self) -> Option<Vec<u16>> {
    self.opt(Self::u16s)
  }

  fn var_res(&mut self) -> VarRes {
    let (tag, n) = (self.tag(), self.u16());
    match tag {
      0 => VarRes::Unresolved,
      1 => VarRes::Local(n),
      2 => VarRes::Move(n),
      3 => VarRes::Capture(n),
      4 => VarRes::SelfRef,
      tag => bad(tag),
    }
  }

  fn stmt(&mut self) -> Statement {
    match self.tag() {
      0 => Statement::Assignment {
        name: self.sym(),
        name_loc: self.loc(),
        expr: self.expr(),
        type_hint: self.opt(Self::hint),
        slot: self.slots().map(|s| s[0]),
      },
      1 => Statement::DestructureAssignment {
        lhs: self.pattern(),
        rhs: self.expr(),
        slots: self.slots().map(Rc::from),
      },
      2 => Statement::Expr(self.expr()),
      3 => Statement::Return {
        value: self.opt(Self::expr),
        loc: self.loc(),
      },
      4 => Statement::Break {
        value: self.opt(Self::expr),
        loc: self.loc(),
      },
      tag => bad(tag),
    }
  }

  fn boxed(&mut self) -> Box<Expr> {
    Box::new(self.expr())
  }

  fn expr(&mut self) -> Expr {
    match self.tag() {
      0 => Expr::BinOp {
        op: BINOPS[self.tag() as usize],
        lhs: self.boxed(),
        rhs: self.boxed(),
        pre_resolved_def_ix: Some(self.r.pod::<u32>())
          .filter(|&ix| ix != u32::MAX)
          .map(|ix| ix as usize),
        loc: self.loc(),
      },
      1 => Expr::PrefixOp {
        op: PREFIX_OPS[self.tag() as usize],
        expr: self.boxed(),
        loc: self.loc(),
      },
      2 => Expr::Range {
        start: self.boxed(),
        end: self.opt(Self::boxed),
        inclusive: self.r.bool(),
        loc: self.loc(),
      },
      3 => Expr::StaticFieldAccess {
        lhs: self.boxed(),
        field: self.r.str(),
        loc: self.loc(),
        field_loc: self.loc(),
      },
      4 => Expr::FieldAccess {
        lhs: self.boxed(),
        field: self.boxed(),
        field2: self.opt(Self::boxed),
        loc: self.loc(),
      },
      5 => {
        let target = match self.tag() {
          0 => FunctionCallTarget::Name(self.sym()),
          1 => FunctionCallTarget::Literal(self.callable()),
          tag => bad(tag),
        };
        let target_res = self.var_res();
        let args = self.list(Self::expr);
        let mut kwargs: FxHashMap<Sym, Expr> = self.list(|d| (d.sym(), d.expr()));
        // Liveness placed each `Move` at the last read in the sender's kwarg evaluation order,
        // which is its hash-map order over its own `Sym` ids; ours can differ.
        if kwargs.len() > 1 {
          for expr in kwargs.values_mut() {
            expr.traverse_mut(&mut |expr| match expr {
              Expr::Ident { res, .. }
              | Expr::Call {
                call: FunctionCall {
                  target_res: res, ..
                },
                ..
              } => {
                if let VarRes::Move(slot) = *res {
                  *res = VarRes::Local(slot);
                }
              }
              _ => {}
            });
          }
        }
        Expr::Call {
          call: FunctionCall {
            target,
            target_res,
            args,
            kwargs,
          },
          loc: self.loc(),
        }
      }
      6 => Expr::Closure {
        params: self.shared(|d| Rc::new(d.params())),
        body: self.shared(|d| Rc::new(ClosureBody(d.list(Self::stmt)))),
        return_type_hint: self.opt(Self::hint),
        resolved: self.opt(Self::resolved),
        loc: self.loc(),
        end_loc: self.loc(),
      },
      7 => Expr::Ident {
        name: self.sym(),
        res: self.var_res(),
        loc: self.loc(),
      },
      8 => Expr::ArrayLiteral {
        elements: self.list(|d| {
          let splat = d.r.bool();
          ArrayLiteralElem {
            expr: d.expr(),
            splat,
          }
        }),
        loc: self.loc(),
      },
      9 => Expr::MapLiteral {
        entries: self.list(|d| match d.tag() {
          0 => MapLiteralEntry::KeyValue {
            key: d.r.str(),
            value: d.expr(),
          },
          1 => MapLiteralEntry::Computed {
            key: d.expr(),
            value: d.expr(),
          },
          2 => MapLiteralEntry::Splat { expr: d.expr() },
          tag => bad(tag),
        }),
        loc: self.loc(),
      },
      10 => Expr::Literal {
        value: self.value(),
        loc: self.loc(),
      },
      11 => Expr::Conditional {
        cond: self.boxed(),
        then: self.boxed(),
        else_if_exprs: self.list(|d| (d.expr(), d.expr())),
        else_expr: self.opt(Self::boxed),
        loc: self.loc(),
      },
      12 => Expr::Block {
        statements: self.list(Self::stmt),
        loc: self.loc(),
        end_loc: self.loc(),
      },
      tag => bad(tag),
    }
  }

  fn hint(&mut self) -> TypeHint {
    TypeHint::new(
      self.type_expr(),
      self.abstract_type(),
      self.list(|d| (d.r.pod::<u8>(), d.abstract_type())),
    )
  }

  fn type_expr(&mut self) -> TypeExpr {
    match self.tag() {
      0 => TypeExpr::Name {
        name: self.r.str(),
        args: self.list(Self::type_expr),
      },
      1 => TypeExpr::Union(self.list(Self::type_expr)),
      2 => TypeExpr::Fn {
        params: self.list(|d| (d.opt_str(), d.type_expr())),
        ret: Box::new(self.type_expr()),
      },
      3 => TypeExpr::Bounded {
        name: self.r.str(),
        bound: Box::new(self.type_expr()),
      },
      tag => bad(tag),
    }
  }

  fn abstract_type(&mut self) -> AbstractType {
    match self.tag() {
      0 => AbstractType::Unknown,
      1 => AbstractType::Prim(self.r.pod()),
      2 => AbstractType::Seq(Rc::new(self.abstract_type())),
      3 => AbstractType::Var(self.r.pod()),
      4 => AbstractType::Union(self.list(Self::abstract_type)),
      5 => AbstractType::Callable(CallableType {
        params: self.list(|d| CallableParam {
          name: d.opt_str(),
          symbol: d.opt(Self::sym),
          has_default: d.r.bool(),
          ty: d.abstract_type(),
        }),
        return_type: Box::new(self.abstract_type()),
      }),
      tag => bad(tag),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::{parse_and_eval_program, EMPTY_KWARGS};

  /// A second instance whose symbol ids don't line up with the sender's.
  fn peer() -> EvalCtx {
    let ctx = EvalCtx::default();
    for i in 0..37 {
      ctx.interned_symbols.intern(&format!("shift{i}"));
    }
    ctx
  }

  #[test]
  fn data_and_meshes_round_trip_canonically() {
    let ctx = parse_and_eval_program(
      r#"
k = 2
m = box(1) | compute_uvs(type="planar") | extrude(v3(0, 0.5, 0))
tex = texture(8, 4, |uv| v3(uv.x, uv.y, uv.x * uv.y))
sd = smin(sdf(circle(v2(0), 2)), elongate(v2(1, 0), symmetrize(v2(1, 0), abs(sdf(rect(v2(1), 1))) - 0.1)), 0.3, "circular")
probe = |f| [f(v2(0.5, 0.25)), f(v2(3, 1))]
data = {
  n: nil, i: 3, f: 1.5, a: v2(1, 2), b: v3(1, 2, 3), s: "hi", t: true,
  seq: [1, [2, "x"], m, m | trans(1, 0, 0)],
  r: 0..5,
  paths: [circle(v2(0), 2), circle(v2(1), 3) | scale(1.5), path(|t| v2(t, t * t * k))],
  tex: [tex, tex | flip_x, tex],
  sd: sd,
  big: 0..40 -> (|i| [str(i), i * 2]) | collect,
}
"#,
    )
    .unwrap();
    let data = ctx.get_global("data").unwrap();
    let bytes = encode(&ctx, &data).unwrap();
    let peer = peer();
    let out = decode(&peer, &bytes);
    assert_eq!(encode(&peer, &out).unwrap(), bytes);

    let seq = |v: &Value, ctx: &EvalCtx| -> Vec<Value> {
      let seq = v
        .as_map()
        .unwrap()
        .get("seq")
        .unwrap()
        .as_sequence()
        .unwrap();
      seq.consume(ctx).collect::<Result<_, _>>().unwrap()
    };
    let (src, dst) = (seq(&data, &ctx), seq(&out, &peer));
    let (a, b) = (dst[2].as_mesh().unwrap(), dst[3].as_mesh().unwrap());
    assert!(Rc::ptr_eq(&a.mesh, &b.mesh));
    assert_ne!(a.transform, b.transform);
    let raw = |v: &Value| {
      let m = v.as_mesh().unwrap().mesh.to_raw_indexed(true, true, false);
      (m.vertices, m.indices, m.shading_normals)
    };
    assert_eq!(raw(&src[2]), raw(&dst[2]));
    assert!(a.mesh.vertex_channels.contains_key(mesh::attrs::UV));

    let texs = |v: &Value, ctx: &EvalCtx| -> Vec<Value> {
      let seq = v
        .as_map()
        .unwrap()
        .get("tex")
        .unwrap()
        .as_sequence()
        .unwrap();
      seq.consume(ctx).collect::<Result<_, _>>().unwrap()
    };
    let (src, dst) = (texs(&data, &ctx), texs(&out, &peer));
    let tex = |v: &Value| match v {
      Value::Texture(t) => Rc::clone(t),
      _ => panic!(),
    };
    for (a, b) in src.iter().zip(&dst) {
      let (a, b) = (tex(a).as_planes(), tex(b).as_planes());
      assert!(a.iter().zip(&b).all(|(a, b)| a[..] == b[..]));
    }
    assert!(tex(&dst[1]).is_dense());
    assert!(Rc::ptr_eq(&tex(&dst[0]), &tex(&dst[2])));

    let probe = |ctx: &EvalCtx, data: &Value, probe: Value| {
      let Value::Callable(probe) = probe else {
        panic!()
      };
      let sd = data.as_map().unwrap().get("sd").unwrap().clone();
      encode(
        ctx,
        &ctx.invoke_callable(&probe, &[sd], EMPTY_KWARGS).unwrap(),
      )
      .unwrap()
    };
    let f = ctx.get_global("probe").unwrap();
    let g = decode(&peer, &encode(&ctx, &f).unwrap());
    assert_eq!(probe(&ctx, &data, f), probe(&peer, &out, g));
  }

  #[test]
  fn closures_behave_the_same_on_another_instance() {
    let ctx = parse_and_eval_program(
      r#"
k = 3
add = |a, b = 2| a + b * k
bag = |{x, y: [p, q]}, scale = 1| (x + p * q) * scale
fact = |n| if n <= 1 { 1 } else { n * fact(n - 1) }
pipeline = |xs: seq| xs -> (|x| add(x, b = k)) | filter(|x| x % 2 == 0) | reduce(add)
both = |v| { w = v * 2; add(b = w, a = w) }
mk = |r: num|: mesh { box(r) | trans(r, 0, 0) | extrude(v3(0, r, 0)) }
paf = add(b = 10)
"#,
    )
    .unwrap();
    let peer = peer();
    let map = |entries: Vec<(&str, Value)>| {
      let entries = entries
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
      Value::Map(Rc::new(ValueMap::from_unique_entries(entries)))
    };
    let seq = |vals: Vec<Value>| Value::Sequence(Rc::new(EagerSeq::new(vals)));
    let cases: Vec<(&str, Vec<Value>)> = vec![
      ("add", vec![Value::Int(4)]),
      ("add", vec![Value::Float(1.5), Value::Int(7)]),
      (
        "bag",
        vec![
          map(vec![
            ("y", seq(vec![Value::Int(2), Value::Int(5)])),
            ("x", Value::Int(1)),
          ]),
          Value::Int(3),
        ],
      ),
      ("fact", vec![Value::Int(10)]),
      ("pipeline", vec![seq((0..9).map(Value::Int).collect())]),
      ("both", vec![Value::Int(5)]),
      ("mk", vec![Value::Float(1.5)]),
      ("paf", vec![Value::Int(1)]),
    ];
    for (name, args) in cases {
      let Value::Callable(f) = ctx.get_global(name).unwrap() else {
        panic!()
      };
      let g = decode(&peer, &encode(&ctx, &Value::Callable(f.clone())).unwrap());
      let Value::Callable(g) = g else { panic!() };
      let peer_args: Vec<Value> = args
        .iter()
        .map(|arg| decode(&peer, &encode(&ctx, arg).unwrap()))
        .collect();
      let here = ctx.invoke_callable(&f, &args, EMPTY_KWARGS).unwrap();
      let there = peer.invoke_callable(&g, &peer_args, EMPTY_KWARGS).unwrap();
      assert_eq!(
        encode(&ctx, &here).unwrap(),
        encode(&peer, &there).unwrap(),
        "{name}"
      );
    }
  }

  #[test]
  fn lazy_and_dynamic_values_are_refused() {
    let ctx = parse_and_eval_program("lazy = 0..5 -> |i| i * 2\n").unwrap();
    assert!(encode(&ctx, &ctx.get_global("lazy").unwrap()).is_err());
  }

  /// The motivating `par_map` body, minus its wasm-only steps.
  #[test]
  fn composition_item_matches_across_instances() {
    let ctx = parse_and_eval_program(
      r##"set_sharp_angle_threshold(20)

build = |o: num, c: num| {
  bounds = circle(v2(0), 25)
  p = contour_region(
    field=|uv| fbm(pos=v3(uv * 0.2 + v2(9, -8), o), octaves=2) | pow(exponent=1),
    bounds=bounds,
    tolerance=0.2,
    level=-0.3
  )
  s = sdf(p)
  embed = |uv| uv.x0y - v3(0, pow(dist(uv, v2(0)) * 0.25, 2) * c, 0)
  p
    | embed_path(
      embed=embed,
      thickness=|pos, uv| {
        h = 0.01
        h = h - s(uv) * 1.1
        h
      },
      tolerance=0.5
    )
}

item = |i| build(o=i * 0.1, c=(5-i)*0.08) | trans(0, i, 0)
"##,
    )
    .unwrap();
    let Value::Callable(f) = ctx.get_global("item").unwrap() else {
      panic!()
    };
    let peer = peer();
    let g = decode(&peer, &encode(&ctx, &Value::Callable(f.clone())).unwrap());
    let Value::Callable(g) = g else { panic!() };
    let here = ctx
      .invoke_callable(&f, &[Value::Int(2)], EMPTY_KWARGS)
      .unwrap();
    let there = peer
      .invoke_callable(&g, &[Value::Int(2)], EMPTY_KWARGS)
      .unwrap();
    assert!(here.as_mesh().unwrap().mesh.faces.len() > 100);
    assert_eq!(encode(&ctx, &here).unwrap(), encode(&peer, &there).unwrap());
  }
}

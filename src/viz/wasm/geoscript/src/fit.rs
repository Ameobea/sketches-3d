//! Runtime checking of structured type hints: sequence elements and callable shapes.

use std::{any::Any, rc::Rc};

use fxhash::FxHashMap;

use crate::{
  call_infer::{literal_callable_type, resolve_call},
  seq::{EagerSeq, IntRange},
  seq_as_eager,
  ty::{AbstractType, FnHint, TypeHint},
  ArgType, Callable, Closure, DynamicCallable, ErrorStack, EvalCtx, Sequence, Sym, Value,
};

#[derive(Debug)]
struct CheckedSeq {
  inner: Rc<dyn Sequence>,
  elem: TypeHint,
}

impl Sequence for CheckedSeq {
  fn encode(&self, _: &mut crate::transfer::Enc) -> crate::transfer::Res {
    crate::transfer::lazy_seq()
  }

  fn consumption_deps(&self) -> Option<Vec<Value>> {
    Some(vec![Value::Sequence(Rc::clone(&self.inner))])
  }

  fn exact_len(&self) -> Option<usize> {
    self.inner.exact_len()
  }

  fn consume<'a>(
    &self,
    ctx: &'a EvalCtx,
  ) -> Box<dyn Iterator<Item = Result<Value, ErrorStack>> + 'a> {
    let elem = self.elem.clone();
    Box::new(self.inner.consume(ctx).enumerate().map(move |(ix, res)| {
      let val = res?;
      match elem.fit(ctx, &val) {
        Ok(fitted) => Ok(fitted.unwrap_or(val)),
        Err(err) => Err(err.wrap(format!("Type error for sequence element {ix}"))),
      }
    }))
  }
}

/// A callable the runtime cannot hold to a function type any other way: its results are
/// checked as they are returned.
struct CheckedFn {
  inner: Rc<Callable>,
  sig: Rc<FnHint>,
}

impl DynamicCallable for CheckedFn {
  fn as_any(&self) -> &dyn Any {
    self
  }

  fn is_side_effectful(&self) -> bool {
    match &*self.inner {
      Callable::Builtin { .. } | Callable::Dynamic { .. } => self.inner.is_side_effectful(),
      _ => true,
    }
  }

  fn is_rng_dependent(&self) -> bool {
    self.inner.is_rng_dependent()
  }

  fn invoke(
    &self,
    args: &[Value],
    kwargs: &FxHashMap<Sym, Value>,
    ctx: &EvalCtx,
  ) -> Result<Value, ErrorStack> {
    let out = ctx.invoke_callable(&self.inner, args, kwargs)?;
    match self.sig.ret.fit(ctx, &out) {
      Ok(fitted) => Ok(fitted.unwrap_or(out)),
      // too few arguments: the result is still owed once the rest arrive
      Err(_) if matches!(&out, Value::Callable(c) if matches!(**c, Callable::PartiallyAppliedFn(_))) => {
        Ok(checked_fn(out.as_callable().unwrap(), &self.sig))
      }
      Err(err) => Err(err.wrap("Type error for return value")),
    }
  }

  /// Given too few arguments the result is a partial, not the declared return.
  fn get_return_type_hint(&self) -> Option<ArgType> {
    None
  }
}

impl TypeHint {
  /// Checks `val` against the whole type.  `Some` is the value to use in its place: a lazy
  /// sequence that checks what it yields, or a callable held to the function type.
  #[inline]
  pub fn fit(&self, ctx: &EvalCtx, val: &Value) -> Result<Option<Value>, ErrorStack> {
    self.validate_val(val)?;
    if !self.is_deep() {
      return Ok(None);
    }
    self.fit_deep(ctx, val)
  }

  fn fit_deep(&self, ctx: &EvalCtx, val: &Value) -> Result<Option<Value>, ErrorStack> {
    match val {
      Value::Sequence(seq) => {
        let Some(elem) = &self.elem else {
          return Ok(None);
        };
        let any: &dyn Any = &**seq;
        if let Some(eager) = seq_as_eager(&**seq) {
          let passed = |eager: &EagerSeq| {
            let fits = eager.fits.borrow();
            fits.as_ref().is_some_and(|passed| passed.ptr_eq(elem))
          };
          if passed(eager) {
            return Ok(None);
          }
          let mut out: Option<Vec<Value>> = None;
          for (ix, val) in eager.inner.iter().enumerate() {
            let fitted = elem
              .fit(ctx, val)
              .map_err(|err| err.wrap(format!("Type error for sequence element {ix}")))?;
            if let Some(fitted) = fitted {
              out.get_or_insert_with(|| eager.inner.to_vec())[ix] = fitted;
            }
          }
          let fitted = out.map(EagerSeq::new);
          *fitted.as_ref().unwrap_or(eager).fits.borrow_mut() = Some(elem.clone());
          return Ok(fitted.map(|seq| Value::Sequence(Rc::new(seq))));
        }
        let int_range = any.is::<IntRange>() && elem.mask & ArgType::Int.as_bitflags() != 0;
        let checked = any
          .downcast_ref::<CheckedSeq>()
          .is_some_and(|checked| checked.elem.ptr_eq(elem));
        if int_range || checked {
          return Ok(None);
        }
        Ok(Some(Value::Sequence(Rc::new(CheckedSeq {
          inner: Rc::clone(seq),
          elem: elem.clone(),
        }))))
      }
      Value::Callable(callable) => match &self.func {
        Some(sig) => fit_callable(ctx, callable, sig),
        None => Ok(None),
      },
      // a path or field standing in for a function, unless the type also takes it as itself
      Value::Path(_) | Value::Sdf2d(_) if val.as_bitflags() & self.mask == 0 => {
        let (Some(sig), Some(callable)) = (&self.func, val.as_callable()) else {
          return Ok(None);
        };
        Ok(Some(checked_fn(callable, sig)))
      }
      _ => Ok(None),
    }
  }
}

fn checked_fn(inner: &Rc<Callable>, sig: &Rc<FnHint>) -> Value {
  Value::Callable(Rc::new(Callable::Dynamic {
    name: "typed function".to_owned(),
    inner: Box::new(CheckedFn {
      inner: Rc::clone(inner),
      sig: Rc::clone(sig),
    }),
  }))
}

fn fit_callable(
  ctx: &EvalCtx,
  callable: &Rc<Callable>,
  sig: &Rc<FnHint>,
) -> Result<Option<Value>, ErrorStack> {
  match &**callable {
    Callable::Closure(closure) => {
      let required = closure
        .params
        .iter()
        .filter(|param| param.default_val.is_none())
        .count();
      if required > sig.params.len() {
        return Err(ErrorStack::new(format!(
          "Closure requires {required} arguments but its type passes {}",
          sig.params.len()
        )));
      }
      match &closure.stamp {
        Some(stamp) if Rc::ptr_eq(stamp, sig) => return Ok(None),
        Some(_) => return Ok(Some(checked_fn(callable, sig))),
        None => {}
      }
      Ok(Some(Value::Callable(Rc::new(Callable::Closure(Closure {
        stamp: Some(Rc::clone(sig)),
        ..closure.clone()
      })))))
    }
    Callable::Builtin { .. } | Callable::PartiallyAppliedFn(_) => {
      let target = literal_callable_type(ctx, callable);
      let builtin = match &target {
        AbstractType::Builtin(name) => Some(name),
        AbstractType::PartiallyApplied(paf) => match &*paf.target {
          AbstractType::Builtin(name) => Some(name),
          _ => None,
        },
        _ => None,
      };
      let Some(name) = builtin else {
        return Ok(Some(checked_fn(callable, sig)));
      };
      let args: Vec<AbstractType> = sig.params.iter().map(|param| param.ty.erased()).collect();
      let resolved = resolve_call(ctx, &target, &args, &[]);
      if let Some(err) = resolved.error {
        return Err(ErrorStack::new(format!(
          "Builtin `{name}` does not fit the function type: {err}"
        )));
      }
      // Nothing holds callers to the param types, so the return is checked per call even when
      // the signatures prove it for conforming arguments.
      Ok(Some(checked_fn(callable, sig)))
    }
    Callable::Dynamic { inner, .. } => {
      let same = inner
        .as_any()
        .downcast_ref::<CheckedFn>()
        .is_some_and(|checked| Rc::ptr_eq(&checked.sig, sig));
      Ok((!same).then(|| checked_fn(callable, sig)))
    }
    _ => Ok(Some(checked_fn(callable, sig))),
  }
}

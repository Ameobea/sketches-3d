//! Verification mode (`verify_types` feature): every value produced by evaluation or constant
//! folding must fit the type inferred for its expression.  A miss means inference claimed
//! something false, usually a wrong builtin signature.

use std::cell::RefCell;

use fxhash::FxHashMap;

use crate::{
  ast::{Expr, Program, SourceLoc},
  call_infer::value_type,
  seq_as_eager,
  ty::AbstractType,
  type_infer::{infer_program, record, TypeEnv},
  ErrorStack, EvalCtx, Sym, Value,
};

thread_local! {
  /// Inferred type by expression address, one table per program being evaluated.
  static TABLES: RefCell<Vec<FxHashMap<usize, AbstractType>>> = const { RefCell::new(Vec::new()) };
}

/// Folded code is only checked at the points the optimizer queries types.  Without folding
/// everything runs through [`check`] instead, closure bodies included.  Always the case on
/// wasm, where there is one verification build.
pub fn skip_folding() -> bool {
  cfg!(target_arch = "wasm32") || std::env::var_os("GEOSCRIPT_VERIFY_NO_FOLD").is_some()
}

pub struct ProgramGuard;

impl Drop for ProgramGuard {
  fn drop(&mut self) {
    TABLES.with_borrow_mut(|tables| tables.pop());
  }
}

/// Infers `ast` with its free names typed from `captures` and keeps the result for [`check`]
/// until the guard drops.
pub fn enter_program(
  ctx: &EvalCtx,
  ast: &Program,
  captures: impl Iterator<Item = (Sym, Value)>,
) -> ProgramGuard {
  let recording = record::run(ctx, true, || {
    let mut env = TypeEnv::new(ctx);
    for (name, value) in captures {
      env.define(name, value_type(ctx, &value));
    }
    infer_program(ctx, &mut env, ast);
  });
  TABLES.with_borrow_mut(|tables| tables.push(recording.types));
  ProgramGuard
}

/// Elements are only checked for sequences that are already materialized.
fn fits(value: &Value, ty: &AbstractType) -> bool {
  match ty {
    AbstractType::Unknown | AbstractType::Var(_) => true,
    AbstractType::Prim(flags) => value.as_bitflags() & flags != 0,
    AbstractType::Seq(elem) => match value {
      Value::Sequence(seq) => {
        seq_as_eager(&**seq).is_none_or(|eager| eager.inner.iter().all(|value| fits(value, elem)))
      }
      _ => false,
    },
    AbstractType::Union(members) => members.iter().any(|member| fits(value, member)),
    _ => matches!(value, Value::Callable(_)),
  }
}

pub fn check_value(
  ctx: &EvalCtx,
  loc: SourceLoc,
  ty: &AbstractType,
  value: &Value,
  phase: &str,
) -> Result<(), ErrorStack> {
  if fits(value, ty) {
    return Ok(());
  }
  let (line, col) = ctx.resolve_loc(loc);
  let found = match value {
    Value::Sequence(_) => format!("{value:?}"),
    _ => value.get_type().as_str().to_owned(),
  };
  let message = format!(
    "type verification ({phase}) at {line}:{col}: inferred `{}`, got {found}",
    ty.display_str().unwrap_or_default()
  );
  if cfg!(target_arch = "wasm32") {
    return Err(ErrorStack::new(message));
  }
  match std::env::var("GEOSCRIPT_VERIFY_LOG") {
    Ok(path) => {
      use std::io::Write;
      let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
      let thread = std::thread::current();
      writeln!(file, "{message}  [{}]", thread.name().unwrap_or("?")).unwrap();
    }
    Err(_) => eprintln!("{message}"),
  }
  Ok(())
}

pub fn check(ctx: &EvalCtx, expr: &Expr, value: &Value) -> Result<(), ErrorStack> {
  let ty = TABLES.with_borrow(|tables| {
    let addr = expr as *const Expr as usize;
    tables
      .iter()
      .rev()
      .find_map(|table| table.get(&addr).cloned())
  });
  match ty {
    Some(ty) => check_value(ctx, expr.loc(), &ty, value, "eval"),
    None => Ok(()),
  }
}

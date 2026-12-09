//! Structured types of builtin signatures, parsed on first use from the type strings in
//! `fn_defs.rs`.

use std::cell::RefCell;

use crate::{
  builtins::fn_defs::{fn_sigs, ArgDef, FnSignature},
  ty::AbstractType,
  type_expr::{parse_sig, TypeExpr},
};

#[derive(Debug)]
pub struct TypeVar {
  pub name: String,
  pub bound: Option<AbstractType>,
}

#[derive(Debug)]
pub struct SigTypes {
  pub vars: Vec<TypeVar>,
  pub params: Vec<AbstractType>,
  pub ret: AbstractType,
  /// Says more than the runtime tags do: type variables, element types or callback shapes.
  pub structured: bool,
}

fn is_structured(ty: &AbstractType) -> bool {
  match ty {
    AbstractType::Var(_) | AbstractType::Callable(_) => true,
    AbstractType::Seq(elem) => !matches!(**elem, AbstractType::Unknown),
    AbstractType::Union(members) => members.iter().any(is_structured),
    _ => false,
  }
}

fn lower(expr: &TypeExpr, vars: &mut Vec<TypeVar>) -> AbstractType {
  expr
    .lower(&mut |named| {
      let (name, bound) = match named {
        TypeExpr::Name { name, args } if args.is_empty() => (name, None),
        // a host callable: given a texture it applies per pixel, which no function type says
        TypeExpr::Name { name, args } if name == "ramp" && args.len() == 1 => {
          return Ok(AbstractType::OpaqueCallable(Box::new(lower(
            &args[0], vars,
          ))))
        }
        // one of these, decided by something no argument type shows (a channel count)
        TypeExpr::Name { name, args } if name == "oneof" && args.len() == 1 => {
          return Ok(lower(&args[0], vars).loose())
        }
        TypeExpr::Bounded { name, bound } => (name, Some(lower(bound, vars))),
        _ => {
          return Err(format!(
            "builtin signature type `{named}` takes no arguments"
          ))
        }
      };
      let ix = vars
        .iter()
        .position(|var| var.name == *name)
        .unwrap_or_else(|| {
          vars.push(TypeVar {
            name: name.clone(),
            bound: None,
          });
          vars.len() - 1
        });
      if bound.is_some() {
        vars[ix].bound = bound;
      }
      Ok(AbstractType::Var(ix as u8))
    })
    .unwrap_or_else(|err| panic!("{err}"))
}

/// A signature type as written for users: the internal markers resolved, and inline bounds
/// moved out to `bounds`.
fn shown(expr: TypeExpr, bounds: &mut Vec<String>) -> TypeExpr {
  let mut list = |exprs: Vec<TypeExpr>| -> Vec<TypeExpr> {
    exprs.into_iter().map(|expr| shown(expr, bounds)).collect()
  };
  match expr {
    TypeExpr::Name { name, mut args } if name == "oneof" && args.len() == 1 => {
      shown(args.pop().unwrap(), bounds)
    }
    TypeExpr::Name { name, mut args } if name == "ramp" && args.len() == 1 => {
      let input = TypeExpr::Union(vec![TypeExpr::name("num"), TypeExpr::name("texture")]);
      let output = match shown(args.pop().unwrap(), bounds) {
        TypeExpr::Union(mut members) => {
          members.push(TypeExpr::name("texture"));
          TypeExpr::Union(members)
        }
        single => TypeExpr::Union(vec![single, TypeExpr::name("texture")]),
      };
      TypeExpr::Fn {
        params: vec![(Some("x".to_owned()), input)],
        ret: Box::new(output),
      }
    }
    TypeExpr::Name { name, args } => TypeExpr::Name {
      name,
      args: list(args),
    },
    TypeExpr::Union(members) => TypeExpr::Union(list(members)),
    TypeExpr::Fn { params, ret } => {
      let (labels, tys): (Vec<_>, Vec<_>) = params.into_iter().unzip();
      TypeExpr::Fn {
        params: labels.into_iter().zip(list(tys)).collect(),
        ret: Box::new(shown(*ret, bounds)),
      }
    }
    TypeExpr::Bounded { name, bound } => {
      let bound = shown(*bound, bounds);
      bounds.push(format!("{name}: {bound}"));
      TypeExpr::name(&name)
    }
  }
}

impl ArgDef {
  /// For a callback argument: the name, type and meaning of each parameter the callback is
  /// passed.  Names come from the labels in the type, meanings from `callback`.
  pub fn callback_params(&self) -> Vec<(Option<String>, String, &'static str)> {
    let expr = parse_sig(self.ty.src).unwrap_or_else(|err| panic!("{err}"));
    let members = match expr {
      TypeExpr::Union(members) => members,
      single => vec![single],
    };
    let params = members.into_iter().find_map(|member| match member {
      TypeExpr::Fn { params, .. } => Some(params),
      _ => None,
    });
    let docs = self.callback.iter().copied().chain(std::iter::repeat(""));
    params
      .unwrap_or_default()
      .into_iter()
      .zip(docs)
      .map(|((label, ty), doc)| (label, shown(ty, &mut Vec::new()).to_string(), doc))
      .collect()
  }
}

impl FnSignature {
  /// Parameter types and the return type for display.  Bounds of type variables trail the
  /// return type as `where T: ..`.
  pub fn display_types(&self) -> (Vec<String>, String) {
    let mut bounds = Vec::new();
    let mut show = |src: &str| {
      let expr = parse_sig(src).unwrap_or_else(|err| panic!("{err}"));
      shown(expr, &mut bounds).to_string()
    };
    let params = self.arg_defs.iter().map(|arg| show(arg.ty.src)).collect();
    let ret = show(self.ret);
    if bounds.is_empty() {
      (params, ret)
    } else {
      (params, format!("{ret} where {}", bounds.join(", ")))
    }
  }

  /// Runtime tags the return value can have, whatever the arguments.
  pub fn ret_mask(&self) -> u32 {
    SigTypes::new(self).erased_ret().possible_type_flags()
  }
}

impl SigTypes {
  pub fn new(sig: &FnSignature) -> Self {
    let mut vars = Vec::new();
    let mut ty = |src: &str| {
      let expr = parse_sig(src).unwrap_or_else(|err| panic!("{err}"));
      lower(&expr, &mut vars)
    };
    let params: Vec<_> = sig.arg_defs.iter().map(|arg| ty(arg.ty.src)).collect();
    let ret = ty(sig.ret);
    SigTypes {
      structured: params.iter().any(is_structured),
      vars,
      params,
      ret,
    }
  }

  /// What is known of a variable that no argument determined.
  pub fn unsolved(&self, var: u8) -> AbstractType {
    let bound = self.vars[var as usize].bound.clone();
    bound.map_or(AbstractType::Unknown, AbstractType::loose)
  }

  /// The return type with nothing known about the arguments.
  pub fn erased_ret(&self) -> AbstractType {
    let unsolved = vec![None; self.vars.len()];
    self.ret.subst(&unsolved, &|var| self.unsolved(var))
  }
}

thread_local! {
  static CACHE: RefCell<Vec<Option<&'static [SigTypes]>>> = const { RefCell::new(Vec::new()) };
}

pub fn sig_types(fn_entry_ix: usize) -> &'static [SigTypes] {
  CACHE.with_borrow_mut(|cache| {
    if cache.is_empty() {
      cache.resize(fn_sigs().entries.len(), None);
    }
    *cache[fn_entry_ix].get_or_insert_with(|| {
      let sigs = fn_sigs().entries[fn_entry_ix].1.signatures;
      Box::leak(sigs.iter().map(SigTypes::new).collect())
    })
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn callback_docs_line_up_with_labelled_parameters() {
    for (name, def) in fn_sigs().entries() {
      let args = def.signatures.iter().flat_map(|sig| sig.arg_defs);
      for arg in args.filter(|arg| !arg.callback.is_empty()) {
        let params = arg.callback_params();
        assert_eq!(params.len(), arg.callback.len(), "{name}: {}", arg.name);
        let labelled = params.iter().all(|(label, ..)| label.is_some());
        assert!(labelled, "{name}: {} has unnamed parameters", arg.name);
      }
    }
  }

  /// rustfmt gives up on a whole item when one string in it cannot be wrapped, and each of
  /// these files is one item.  Such a string belongs in a `const` of its own.
  #[test]
  fn definition_lists_stay_formatted() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/builtins/defs");
    for entry in std::fs::read_dir(dir).unwrap() {
      let path = entry.unwrap().path();
      let src = std::fs::read_to_string(&path).unwrap();
      let Some(start) = src.find("pub const DEFS") else {
        continue;
      };
      let overlong = src[start..]
        .lines()
        .position(|line| line.chars().count() > 100);
      assert_eq!(
        overlong,
        None,
        "{}: unformatted line in DEFS",
        path.display()
      );
    }
  }
}

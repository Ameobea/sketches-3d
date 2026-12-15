use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[
  def("and")
    .imp(builtin_fn!(and, |c| {
      let lhs = c.arg(0);
      let rhs = c.arg(1);
      and_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![sig(
      "bool",
      "Logical AND operation of two booleans",
      args![arg("a", "bool"), arg("b", "bool"),]
    ),]),
  def("or")
    .imp(builtin_fn!(or, |c| {
      let lhs = c.arg(0);
      let rhs = c.arg(1);
      or_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![sig(
      "bool",
      "Logical OR operation of two booleans",
      args![arg("a", "bool"), arg("b", "bool"),]
    ),]),
  def("xor")
    .imp(builtin_fn!(xor, |c| match c.def_ix {
      0 => Ok(Value::Bool(
        c.arg(0).as_bool().unwrap() != c.arg(1).as_bool().unwrap()
      )),
      _ => sdf2d::xor(c.arg(0), c.arg(1)),
    }))
    .sigs(sigs![
      sig(
        "bool",
        "Logical XOR operation of two booleans",
        args![arg("a", "bool"), arg("b", "bool"),]
      ),
      sig(
        "sdf2d",
        "Symmetric difference of two fields: inside where exactly one of them is.",
        args![arg("a", "sdf2d"), arg("b", "sdf2d"),]
      ),
    ]),
  def("not")
    .imp(builtin_fn!(not, |c| {
      let val = c.arg(0);
      not_impl(c.def_ix, val)
    }))
    .sigs(sigs![sig(
      "bool",
      "Inverts the boolean value (logical NOT)",
      args![arg("value", "bool"),]
    ),]),
];

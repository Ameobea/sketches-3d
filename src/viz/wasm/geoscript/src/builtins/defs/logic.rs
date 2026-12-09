use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[
  def("and")
    .imp(builtin_fn!(and, |c| {
      let lhs = c.arg_refs[0].resolve(c.args, c.kwargs);
      let rhs = c.arg_refs[1].resolve(c.args, c.kwargs);
      and_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![sig(
      "bool",
      "Logical AND operation of two booleans",
      args![arg("a", "bool"), arg("b", "bool"),]
    ),]),
  def("or")
    .imp(builtin_fn!(or, |c| {
      let lhs = c.arg_refs[0].resolve(c.args, c.kwargs);
      let rhs = c.arg_refs[1].resolve(c.args, c.kwargs);
      or_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![sig(
      "bool",
      "Logical OR operation of two booleans",
      args![arg("a", "bool"), arg("b", "bool"),]
    ),]),
  def("xor")
    .imp(builtin_fn!(xor, |c| {
      let a = c.arg_refs[0].resolve(c.args, c.kwargs).as_bool().unwrap();
      let b = c.arg_refs[1].resolve(c.args, c.kwargs).as_bool().unwrap();
      Ok(Value::Bool(a != b))
    }))
    .sigs(sigs![sig(
      "bool",
      "Logical XOR operation of two booleans",
      args![arg("a", "bool"), arg("b", "bool"),]
    ),]),
  def("not")
    .imp(builtin_fn!(not, |c| {
      let val = c.arg_refs[0].resolve(c.args, c.kwargs);
      not_impl(c.def_ix, val)
    }))
    .sigs(sigs![sig(
      "bool",
      "Inverts the boolean value (logical NOT)",
      args![arg("value", "bool"),]
    ),]),
];

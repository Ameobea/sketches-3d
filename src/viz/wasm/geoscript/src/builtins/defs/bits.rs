use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[
  def("bit_and")
    .imp(builtin_fn!(bit_and, |c| {
      let lhs = c.arg(0);
      let rhs = c.arg(1);
      bit_and_impl(c.ctx, c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![
      sig(
        "int",
        "Bitwise AND operation of two integers (`a & b`)",
        args![arg("a", "int"), arg("b", "int"),]
      ),
      sig(
        "mesh",
        "Returns the boolean intersection of two meshes (`a & b`)",
        args![arg("a", "mesh"), arg("b", "mesh"),]
      ),
      sig(
        "path",
        "Returns the boolean intersection of two 2D paths (`a & b`).  Equivalent to \
         `path_intersect(a, b)` with default options.",
        args![arg("a", "path"), arg("b", "path"),]
      ),
      sig(
        "sdf2d",
        "Intersection of two fields (`a & b`).",
        args![arg("a", "sdf2d"), arg("b", "sdf2d"),]
      ),
    ]),
  def("bit_or")
    .imp(builtin_fn!(bit_or, |c| {
      let lhs = c.arg(0);
      let rhs = c.arg(1);
      bit_or_impl(c.ctx, c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![
      sig(
        "int",
        "Bitwise OR operation of two integers (`a | b`)",
        args![arg("a", "int"), arg("b", "int"),]
      ),
      sig(
        "mesh",
        "Returns the boolean union of two meshes (`a | b`)",
        args![arg("a", "mesh"), arg("b", "mesh"),]
      ),
      sig(
        "path",
        "Returns the boolean union of two 2D paths (`a | b`).  Equivalent to `path_union(a, b)` \
         with default options.",
        args![arg("a", "path"), arg("b", "path"),]
      ),
      sig(
        "sdf2d",
        "Union of two fields (`a | b`).",
        args![arg("a", "sdf2d"), arg("b", "sdf2d"),]
      ),
    ]),
];

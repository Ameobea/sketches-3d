use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[
  def("deriv")
    .imp(imp!(deriv_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "fn",
      "Forward-mode automatic differentiation.  Returns a new closure computing the directional \
       derivative (JVP) of `f` seeded by `dir` — e.g. for an embedding `phi = |p: vec2|: vec3`, \
       `deriv(phi, vec2(1, 0))` computes the partial `d phi / d u`.",
      args![
        arg("f", "fn").doc(
          "Closure to differentiate with respect to its FIRST parameter, which must carry an \
           explicit type annotation (numeric, vec2, or vec3). Further parameters pass through \
           unchanged (constant w.r.t. the derivative); the returned closure takes the same \
           parameter list."
        ),
        arg("dir", "vec2 | vec3 | num").doc(
          "Tangent direction seeding the forward-mode derivative; must match the closure's \
           parameter type."
        ),
      ]
    ),]),
  def("grad")
    .imp(imp!(grad_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "fn",
      "Returns a closure computing the gradient of a scalar-output function `f`.  For a vec2/vec3 \
       input the result returns the vector of partial derivatives; for a scalar input it is just \
       `f'`.",
      args![arg("f", "fn").doc(
        "Scalar-output closure to differentiate with respect to its FIRST parameter, which must \
         carry an explicit type annotation (numeric, vec2, or vec3). Any further parameters pass \
         through unchanged and are treated as constants, so values that change between calls can \
         be arguments instead of captures; the returned closure takes the same parameter list. \
         Prefer that over calling `grad` inside a loop: every `grad` call re-derives and \
         re-optimizes the closure body, while a hoisted gradient is derived once."
      ),]
    ),]),
  def("compose")
    .imp(builtin_fn!(compose, |c| {
      compose_impl(c.ctx, c.def_ix, c.args, c.kwargs)
    }))
    .examples(&[ex(34)])
    .sigs(sigs![sig(
      "fn",
      "Composes all arguments, returning a callable like `|x| arg1(arg2(arg3(x)))`.  A single \
       sequence of callables is composed the same way.",
      args![arg("", "seq"),]
    ),]),
  def("call")
    .imp(imp!(call_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "R",
        "Calls `fn` with no arguments, returning its return value",
        args![arg("fn", "||: R"),]
      ),
      sig(
        "any",
        "Calls `fn` with the provided arguments, returning its return value",
        args![arg("fn", "fn"), arg("args", "seq"),]
      ),
    ]),
];

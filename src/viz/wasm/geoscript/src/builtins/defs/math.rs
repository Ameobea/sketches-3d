use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[
  def("look_at")
    .imp(imp!(look_at_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "vec3",
        "Euler angles (radians, XYZ) for an orientation whose local -Z points from `pos` toward \
         `target`, with local +Y aligned to `up`. Feed the result to `rot`.",
        args![
          arg("pos", "vec3").doc("Source position (the eye)"),
          arg("target", "vec3").doc("Target position to look at"),
          arg("up", "vec3")
            .default(|| Value::Vec3(Vec3::new(0., 1., 0.)))
            .doc("Up hint used to control roll"),
        ]
      ),
      sig(
        "mesh",
        "Orients a mesh so its local -Z points at `target`, with `up` controlling roll. Replaces \
         the current rotation while preserving position and scale.",
        args![
          arg("mesh", "mesh"),
          arg("target", "vec3").doc("Target position to look at"),
          arg("up", "vec3")
            .default(|| Value::Vec3(Vec3::new(0., 1., 0.)))
            .doc("Up hint used to control roll"),
        ]
      ),
      sig(
        "light",
        "Orients a light so its local -Z (emission direction) points at `target`, with `up` \
         controlling roll. Replaces the current rotation while preserving position.",
        args![
          arg("light", "light"),
          arg("target", "vec3").doc("Target position to look at"),
          arg("up", "vec3")
            .default(|| Value::Vec3(Vec3::new(0., 1., 0.)))
            .doc("Up hint used to control roll"),
        ]
      ),
      sig(
        "mat4",
        "Orients a transform matrix so its local -Z points at `target`, with `up` controlling \
         roll. Replaces the current rotation while preserving position and scale.",
        args![
          arg("transform", "mat4"),
          arg("target", "vec3").doc("Target position to look at"),
          arg("up", "vec3")
            .default(|| Value::Vec3(Vec3::new(0., 1., 0.)))
            .doc("Up hint used to control roll"),
        ]
      ),
    ]),
  // The zero-arg identity signature must stay LAST: `get_args` ignores extra positional args, so
  // a leading empty signature would match every call and shadow the explicit form.
  def("mat4")
    .imp(imp!(mat4_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "mat4",
        "Builds a transform matrix from 16 explicit elements in row-major order.  Transforms are \
         treated as affine throughout: applying one to a point does not divide by `w`, so \
         projective/perspective matrices are not supported.",
        args![
          arg("m00", "num"),
          arg("m01", "num"),
          arg("m02", "num"),
          arg("m03", "num"),
          arg("m10", "num"),
          arg("m11", "num"),
          arg("m12", "num"),
          arg("m13", "num"),
          arg("m20", "num"),
          arg("m21", "num"),
          arg("m22", "num"),
          arg("m23", "num"),
          arg("m30", "num"),
          arg("m31", "num"),
          arg("m32", "num"),
          arg("m33", "num"),
        ]
      ),
      sig(
        "mat4",
        "Returns the identity transform matrix.  Use it as the seed for a transform chain: \
         `mat4() | trans(v3(2, 0, 0)) | rot(v3(0, pi/2, 0))`.",
        args![]
      ),
    ]),
  def("transform_point")
    .imp(imp!(transform_point_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "vec3",
      "Transforms a 3D point by a transform matrix, treating it as a position (`w = 1`) so \
       translation applies.  Equivalent to `transform * point`.  Assumes an affine matrix; there \
       is no perspective divide.",
      args![arg("transform", "mat4"), arg("point", "vec3"),]
    ),]),
  def("transform_dir")
    .imp(imp!(transform_dir_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "vec3",
      "Transforms a 3D direction by a transform matrix, treating it as a vector (`w = 0`) so \
       translation is ignored.  Rotation and scale still apply, so the result is not normalized.  \
       For normals under non-uniform scale use `transform_normal`.",
      args![arg("transform", "mat4"), arg("dir", "vec3"),]
    ),]),
  def("transform_normal")
    .imp(imp!(transform_normal_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "vec3",
      "Transforms a surface normal by a transform matrix using the inverse transpose, so normals \
       stay perpendicular to the surface under non-uniform scale.  The result is normalized.  \
       Errors if the matrix is singular or the normal is degenerate.",
      args![arg("transform", "mat4"), arg("normal", "vec3"),]
    ),]),
  def("compose_transforms")
    .imp(builtin_fn!(compose_transforms, |c| {
      compose_transforms_impl(c.arg_refs, c.args, c.kwargs, c.ctx)
    }))
    .sigs(sigs![sig(
      "mat4",
      "Multiplies a sequence of transform matrices together: `compose_transforms([a, b, c])` is \
       `a * b * c`.  Matrix multiplication is not commutative — the LAST transform in the \
       sequence is applied to a point FIRST.  An empty sequence returns the identity.",
      args![arg("transforms", "seq<mat4>")
        .doc("Sequence of `mat4`s to multiply together, left to right."),]
    ),]),
  def("inverse")
    .imp(imp!(inverse_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mat4",
      "Returns the inverse of a transform matrix, which undoes it.  Errors if the matrix is \
       singular (e.g. it has a zero scale on some axis).",
      args![arg("transform", "mat4"),]
    ),]),
  def("transpose")
    .imp(imp!(transpose_impl(arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "mat4",
        "Returns the transpose of a transform matrix (rows and columns swapped).",
        args![arg("transform", "mat4"),]
      ),
      sig(
        "texture",
        "Swaps a texture's axes (`out[x, y] = in[y, x]`, so a WxH input yields HxW).  O(1): \
         returns a view of the same pixel data.  Same as `texture_transpose`.",
        args![arg("texture", "texture"),]
      ),
    ]),
  def("neg")
    .imp(builtin_fn!(neg, |c| {
      let val = c.arg(0);
      neg_impl(c.def_ix, val.clone())
    }))
    .sigs(sigs![
      sig("int", "Negates an integer", args![arg("value", "int"),]),
      sig("float", "Negates a float", args![arg("value", "float"),]),
      sig(
        "vec3",
        "Negates each component of a Vec3",
        args![arg("value", "vec3"),]
      ),
      sig(
        "bool",
        "Inverts a boolean (logical NOT)",
        args![arg("value", "bool"),]
      ),
      sig(
        "vec2",
        "Negates each component of a Vec2",
        args![arg("value", "vec2"),]
      ),
      sig(
        "vec4",
        "Negates each component of a Vec4",
        args![arg("value", "vec4"),]
      ),
      sig(
        "texture",
        "Negates every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "sdf2d",
        "Complement of a field: inside and outside swap.",
        args![arg("value", "sdf2d"),]
      ),
    ]),
  def("pos")
    .imp(builtin_fn!(pos, |c| {
      let val = c.arg(0);
      pos_impl(c.def_ix, val)
    }))
    .sigs(sigs![
      sig(
        "T",
        "Passes through the input unchanged (implementation detail of the unary `+` operator)",
        args![arg("value", "T: num").doc("h"),]
      ),
      sig(
        "vec3",
        "Passes through the input unchanged (implementation detail of the unary `+` operator)",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Passes through the input unchanged (implementation detail of the unary `+` operator)",
        args![arg("value", "vec2"),]
      ),
      sig(
        "vec4",
        "Passes through the input unchanged (implementation detail of the unary `+` operator)",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("abs")
    .imp(imp!(abs_impl(arg_refs, args, kwargs)))
    .sigs(sigs![
      sig("int", "Absolute Value", args![arg("value", "int"),]),
      sig("float", "Absolute Value", args![arg("value", "float"),]),
      sig(
        "vec3",
        "Component-wise absolute value of a Vec3",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Component-wise absolute value of a Vec2",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Absolute value of every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Component-wise absolute value of a Vec4",
        args![arg("value", "vec4"),]
      ),
      sig(
        "sdf2d",
        "Unsigned field: zero on the outline and positive on both sides.  `abs(f) - t` is a shell \
         of thickness `2 * t` around `f`'s outline.",
        args![arg("value", "sdf2d"),]
      ),
    ]),
  def("signum")
    .imp(imp!(signum_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["sign"])
    .sigs(sigs![
      sig(
        "float",
        "Returns -1, 0, or 1 depending on the sign of the input.  For infinity, NaN, etc, the \
         behavior is undefined.",
        args![arg("x", "float"),]
      ),
      sig(
        "int",
        "Returns -1, 0, or 1 depending on the sign of the input",
        args![arg("x", "int"),]
      ),
      sig(
        "vec2",
        "Returns -1, 0, or 1 depending on the sign of the input element-wise",
        args![arg("x", "vec2"),]
      ),
      sig(
        "vec3",
        "Returns -1, 0, or 1 depending on the sign of the input element-wise",
        args![arg("x", "vec3"),]
      ),
    ]),
  def("sqrt").imp(componentwise!(sqrt, f32::sqrt)).sigs(sigs![
    sig("float", "Square Root", args![arg("value", "num"),]),
    sig(
      "vec3",
      "Component-wise square root of a Vec3",
      args![arg("value", "vec3"),]
    ),
    sig(
      "vec2",
      "Component-wise square root of a Vec2",
      args![arg("value", "vec2"),]
    ),
    sig(
      "texture",
      "Applies the square root to every channel of a texture",
      args![arg("value", "texture"),]
    ),
    sig(
      "vec4",
      "Component-wise square root of a Vec4",
      args![arg("value", "vec4"),]
    ),
  ]),
  def("sigmoid")
    .imp(componentwise!(sigmoid, dmath::sigmoid))
    .sigs(sigs![
      sig("float", "Sigmoid function", args![arg("value", "num"),]),
      sig(
        "vec3",
        "Component-wise sigmoid of a Vec3",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Component-wise sigmoid of a Vec2",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Applies sigmoid to every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Component-wise sigmoid of a Vec4",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("add")
    .imp(builtin_fn!(add, |mut c| {
      let (lhs, rhs) = (c.take(0), c.take(1));
      add_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![
      sig(
        "vec3",
        "Adds two Vec3s component-wise",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig("float", "a + b", args![arg("a", "num"), arg("b", "float"),]),
      sig("float", "a + b", args![arg("a", "float"), arg("b", "int"),]),
      sig("int", "a + b", args![arg("a", "int"), arg("b", "int"),]),
      sig(
        "mesh",
        "Combines two meshes into one mesh containing all geometry from both inputs.\n\nThis does \
         NOT perform a boolean union; for that, use the `union` function or the `|` operator.",
        args![arg("a", "mesh"), arg("b", "mesh"),]
      ),
      sig(
        "mesh",
        "Translates the given mesh by a Vec3 offset",
        args![arg("mesh", "mesh"), arg("offset", "vec3"),]
      ),
      sig(
        "vec3",
        "Adds a numeric value to each component of a Vec3",
        args![arg("vec", "vec3"), arg("num", "num"),]
      ),
      sig(
        "vec2",
        "Adds two Vec2s component-wise",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "vec2",
        "Adds a numeric value to each component of a Vec2",
        args![arg("a", "vec2"), arg("b", "num"),]
      ),
      sig(
        "str",
        "Concatenates two strings",
        args![arg("a", "str"), arg("b", "str"),]
      ),
      sig(
        "vec4",
        "Adds two Vec4s component-wise",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
      sig(
        "vec4",
        "Adds a numeric value to each component of a Vec4",
        args![arg("a", "vec4"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Adds two textures elementwise; dims and channel counts must match",
        args![arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Adds a scalar to every channel of a texture",
        args![arg("a", "texture"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Adds a scalar to every channel of a texture",
        args![arg("a", "num"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture + vec2` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec2"),]
      ),
      sig(
        "texture",
        "Per-channel `vec2 + texture` (vec length must match the channel count)",
        args![arg("a", "vec2"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture + vec3` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec3"),]
      ),
      sig(
        "texture",
        "Per-channel `vec3 + texture` (vec length must match the channel count)",
        args![arg("a", "vec3"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture + vec4` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec4"),]
      ),
      sig(
        "texture",
        "Per-channel `vec4 + texture` (vec length must match the channel count)",
        args![arg("a", "vec4"), arg("b", "texture"),]
      ),
      sig(
        "sdf2d",
        "Shrinks the field's shape by `b` (insets its outline with rounded inner corners).",
        args![arg("a", "sdf2d"), arg("b", "num"),]
      ),
      sig(
        "sdf2d",
        "Shrinks the field's shape by `a`.",
        args![arg("a", "num"), arg("b", "sdf2d"),]
      ),
      sig(
        "path",
        "Translates the given path by a Vec2 offset",
        args![arg("path", "path"), arg("offset", "vec2"),]
      ),
    ]),
  def("sub")
    .imp(builtin_fn!(sub, |mut c| {
      let (lhs, rhs) = (c.take(0), c.take(1));
      sub_impl(c.ctx, c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![
      sig(
        "vec3",
        "Component-wise subtraction of two Vec3s",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig("float", "a -b", args![arg("a", "num"), arg("b", "float"),]),
      sig("float", "a - b", args![arg("a", "float"), arg("b", "int"),]),
      sig("int", "a - b", args![arg("a", "int"), arg("b", "int"),]),
      sig(
        "mesh",
        "Returns the boolean difference of two meshes (`a - b`).  This is equivalent to the \
         `difference` function.",
        args![
          arg("a", "mesh").doc("Base mesh"),
          arg("b", "mesh").doc("Mesh to subtract"),
        ]
      ),
      sig(
        "mesh",
        "Translates the mesh by (`-offset`)",
        args![arg("mesh", "mesh"), arg("offset", "vec3"),]
      ),
      sig(
        "vec3",
        "Subtracts a numeric value from each component of a Vec3",
        args![arg("vec", "vec3"), arg("num", "num"),]
      ),
      sig(
        "vec2",
        "Subtracts two Vec2s component-wise",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "vec2",
        "Subtracts a numeric value from each component of a Vec2",
        args![arg("a", "vec2"), arg("b", "num"),]
      ),
      sig(
        "vec4",
        "Component-wise subtraction of two Vec4s",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
      sig(
        "vec4",
        "Subtracts a numeric value from each component of a Vec4",
        args![arg("a", "vec4"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Subtracts two same-shape textures element-wise",
        args![arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Subtracts a scalar from every channel of a texture",
        args![arg("a", "texture"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Scalar minus every channel of a texture",
        args![arg("a", "num"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture - vec2` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec2"),]
      ),
      sig(
        "texture",
        "Per-channel `vec2 - texture` (vec length must match the channel count)",
        args![arg("a", "vec2"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture - vec3` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec3"),]
      ),
      sig(
        "texture",
        "Per-channel `vec3 - texture` (vec length must match the channel count)",
        args![arg("a", "vec3"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture - vec4` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec4"),]
      ),
      sig(
        "texture",
        "Per-channel `vec4 - texture` (vec length must match the channel count)",
        args![arg("a", "vec4"), arg("b", "texture"),]
      ),
      sig(
        "path",
        "Returns the boolean difference of two 2D paths (`a - b`).  Equivalent to \
         `path_difference(a, b)` with default options.",
        args![arg("a", "path"), arg("b", "path"),]
      ),
      sig(
        "sdf2d",
        "Grows the field's shape by `b` (offsets its outline outward with rounded corners).",
        args![arg("a", "sdf2d"), arg("b", "num"),]
      ),
      sig(
        "sdf2d",
        "Complement of the field grown by `a`.",
        args![arg("a", "num"), arg("b", "sdf2d"),]
      ),
      sig(
        "sdf2d",
        "Difference: the shape of `a` with `b` cut out of it.",
        args![arg("a", "sdf2d"), arg("b", "sdf2d"),]
      ),
      sig(
        "path",
        "Translates the given path by the negation of a Vec2 offset",
        args![arg("path", "path"), arg("offset", "vec2"),]
      ),
    ]),
  def("mul")
    .imp(builtin_fn!(mul, |mut c| {
      let (lhs, rhs) = (c.take(0), c.take(1));
      mul_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![
      sig(
        "vec3",
        "Returns the component-wise product of two Vec3 values",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "vec3",
        "Multiplied each element of a Vec3 by a scalar",
        args![arg("a", "vec3"), arg("b", "num"),]
      ),
      sig("float", "a * b", args![arg("a", "num"), arg("b", "float"),]),
      sig("float", "a * b", args![arg("a", "float"), arg("b", "int"),]),
      sig("int", "a * b", args![arg("a", "int"), arg("b", "int"),]),
      sig(
        "mesh",
        "Uniformly scales a mesh by a scalar factor",
        args![
          arg("mesh", "mesh").doc("Mesh to scale"),
          arg("factor", "num").doc("Uniform scale to apply to the mesh"),
        ]
      ),
      sig(
        "mesh",
        "Scales `mesh` by `factor` along each axis",
        args![arg("mesh", "mesh"), arg("factor", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns the component-wise product of two Vec2 values",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "vec2",
        "Multiplied each element of a Vec2 by a scalar",
        args![arg("a", "vec2"), arg("b", "num"),]
      ),
      sig(
        "vec2",
        "Multiplied each element of a Vec2 by a scalar",
        args![arg("a", "num"), arg("b", "vec2"),]
      ),
      sig(
        "vec3",
        "Multiplied each element of a Vec3 by a scalar",
        args![arg("a", "num"), arg("b", "vec3"),]
      ),
      sig(
        "mat4",
        "Composes two transform matrices.  Matrix multiplication is not commutative: in `a * b`, \
         `b` is applied to a point first and `a` second.  See `compose_transforms` for the named \
         equivalent.",
        args![arg("a", "mat4"), arg("b", "mat4"),]
      ),
      sig(
        "vec3",
        "Transforms a 3D point by a transform matrix, treating it as a position (`w = 1`), so \
         translation applies.  Same as `transform_point`.  Use `transform_dir` for directions, \
         which ignores translation.  Assumes an affine matrix; there is no perspective divide.",
        args![arg("a", "mat4"), arg("b", "vec3"),]
      ),
      sig(
        "vec4",
        "Returns the component-wise product of two Vec4 values",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
      sig(
        "vec4",
        "Multiplies each element of a Vec4 by a scalar",
        args![arg("a", "vec4"), arg("b", "num"),]
      ),
      sig(
        "vec4",
        "Multiplies each element of a Vec4 by a scalar",
        args![arg("a", "num"), arg("b", "vec4"),]
      ),
      sig(
        "texture",
        "Multiplies every texel of a texture by a scalar",
        args![arg("a", "texture"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Multiplies every texel of a texture by a scalar",
        args![arg("a", "num"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Multiplies two textures elementwise (masking); dims and channel counts must match",
        args![arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture * vec2` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec2"),]
      ),
      sig(
        "texture",
        "Per-channel `vec2 * texture` (vec length must match the channel count)",
        args![arg("a", "vec2"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture * vec3` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec3"),]
      ),
      sig(
        "texture",
        "Per-channel `vec3 * texture` (vec length must match the channel count)",
        args![arg("a", "vec3"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture * vec4` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec4"),]
      ),
      sig(
        "texture",
        "Per-channel `vec4 * texture` (vec length must match the channel count)",
        args![arg("a", "vec4"), arg("b", "texture"),]
      ),
      sig(
        "path",
        "Uniformly scales a path about the origin by a scalar factor",
        args![arg("path", "path"), arg("factor", "num"),]
      ),
      sig(
        "path",
        "Scales `path` about the origin by `factor` along each axis. A non-uniform scale converts \
         arcs to cubic Béziers.",
        args![arg("path", "path"), arg("factor", "vec2"),]
      ),
    ]),
  def("div")
    .imp(builtin_fn!(div, |mut c| {
      let (lhs, rhs) = (c.take(0), c.take(1));
      div_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![
      sig(
        "vec3",
        "Returns the component-wise division of two Vec3 values",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "vec3",
        "Divides each element of a Vec3 by a scalar",
        args![arg("a", "vec3"), arg("b", "num"),]
      ),
      sig("float", "a / b", args![arg("a", "num"), arg("b", "float"),]),
      sig("float", "a / b", args![arg("a", "float"), arg("b", "int"),]),
      sig(
        "float",
        "Divides two integers a / b and returns a float.  The integers are converted to floats \
         before division.  If you need true integer division, use the `mod` function or `%` \
         operator instead.",
        args![arg("a", "int"), arg("b", "int"),]
      ),
      sig(
        "vec2",
        "Returns the component-wise division of two `Vec2`s",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "vec2",
        "Divides each component of a Vec2 by a scalar",
        args![arg("a", "vec2"), arg("b", "num"),]
      ),
      sig(
        "vec4",
        "Returns the component-wise division of two Vec4 values",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
      sig(
        "vec4",
        "Divides each element of a Vec4 by a scalar",
        args![arg("a", "vec4"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Divides two same-shape textures element-wise",
        args![arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Divides every channel of a texture by a scalar",
        args![arg("a", "texture"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Scalar divided by every channel of a texture",
        args![arg("a", "num"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture / vec2` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec2"),]
      ),
      sig(
        "texture",
        "Per-channel `vec2 / texture` (vec length must match the channel count)",
        args![arg("a", "vec2"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture / vec3` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec3"),]
      ),
      sig(
        "texture",
        "Per-channel `vec3 / texture` (vec length must match the channel count)",
        args![arg("a", "vec3"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `texture / vec4` (vec length must match the channel count)",
        args![arg("a", "texture"), arg("b", "vec4"),]
      ),
      sig(
        "texture",
        "Per-channel `vec4 / texture` (vec length must match the channel count)",
        args![arg("a", "vec4"), arg("b", "texture"),]
      ),
    ]),
  def("mod")
    .imp(builtin_fn!(mod, |mut c| {
      let (lhs, rhs) = (c.take(0), c.take(1));
      mod_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![
      sig("int", "a % b", args![arg("a", "int"), arg("b", "int"),]),
      sig(
        "float",
        "Floating point modulus (`a % b`)",
        args![arg("a", "num"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Per-channel `a % b` of two textures (1-channel broadcasts against either side)",
        args![arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel `a % b` of a texture against a constant",
        args![arg("a", "texture"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Per-channel `a % b` of a constant against a texture",
        args![arg("a", "num"), arg("b", "texture"),]
      ),
      sig(
        "vec2",
        "Component-wise `a % b` (a number `b` applies to every component); each result takes the \
         sign of `a`",
        args![arg("a", "vec2"), arg("b", "vec2 | num"),]
      ),
      sig(
        "vec3",
        "Component-wise `a % b` (a number `b` applies to every component); each result takes the \
         sign of `a`",
        args![arg("a", "vec3"), arg("b", "vec3 | num"),]
      ),
      sig(
        "vec4",
        "Component-wise `a % b` (a number `b` applies to every component); each result takes the \
         sign of `a`",
        args![arg("a", "vec4"), arg("b", "vec4 | num"),]
      ),
    ]),
  def("mod_floor")
    .imp(builtin_fn!(mod_floor, |c| Ok(zip_comps(
      [c.arg(0), c.arg(1)],
      |[a, b]| mod_floor(a, b)
    ))))
    .aliases(&["gmod"])
    .sigs(sigs![
      sig(
        "float",
        "GLSL-style `mod`: `a - b * floor(a / b)`, so the result takes the sign of `b` (`gmod(-1, \
         3)` is `2`), unlike `%` / `mod`, which follow the sign of `a`.  Matches GLSL for finite \
         inputs; NaN, infinity and zero-divisor results are not guaranteed to match GLSL.",
        args![arg("a", "num"), arg("b", "num"),]
      ),
      sig(
        "vec2",
        "Component-wise GLSL-style `mod`",
        args![arg("a", "vec2"), arg("b", "vec2 | num"),]
      ),
      sig(
        "vec3",
        "Component-wise GLSL-style `mod`",
        args![arg("a", "vec3"), arg("b", "vec3 | num"),]
      ),
      sig(
        "vec4",
        "Component-wise GLSL-style `mod`",
        args![arg("a", "vec4"), arg("b", "vec4 | num"),]
      ),
    ]),
  def("max")
    .imp(builtin_fn!(max, |c| match c.def_ix {
      8 => sort::min_max_seq_impl::<true>(c.ctx, c.arg_refs, c.args, c.kwargs),
      sdf2d::MIN_MAX_SDF_DEF_IX => sdf2d::min_max::<true>(c.arg_refs, c.args, c.kwargs),
      _ => min_max_impl(c.def_ix, c.arg(0), c.arg(1), "max", i64::max, f32::maximum),
    }))
    .sigs(sigs![
      sig(
        "int",
        "Returns the maximum of the provided arguments",
        args![arg("a", "int"), arg("b", "int"),]
      ),
      sig(
        "float",
        "Returns the maximum of the provided arguments; NaN if either is NaN",
        args![arg("a", "num"), arg("b", "num"),]
      ),
      sig(
        "vec3",
        "Component-wise maximum of two Vec3s",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "vec2",
        "Component-wise maximum of two Vec2s",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "texture",
        "Element-wise maximum of two same-shape textures",
        args![arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel maximum of a texture and a scalar",
        args![arg("a", "texture"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Per-channel maximum of a texture and a scalar",
        args![arg("a", "num"), arg("b", "texture"),]
      ),
      sig(
        "vec4",
        "Component-wise maximum of two Vec4s",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
      sig(
        "T | nil",
        "Returns the element of the sequence with the largest key, or `nil` if the sequence is \
         empty.  The first of several equal-key elements wins.",
        args![
          arg("sequence", "seq<T>"),
          arg("by", "<|x: T, ix: int|: <num | bool | str | seq>> | nil")
            .cb(&["Element of the sequence", "Its index in the sequence"])
            .default(|| Value::Nil)
            .doc(
              "Key function with signature `|x: T, ix: int|: K`, where `K` is an int, float, \
               string, bool, or a list of those (compared element-wise, so `[primary, secondary]` \
               sorts on multiple keys).  Elements are used as their own keys if omitted."
            ),
        ]
      ),
      sig(
        "sdf2d",
        "Intersection: inside only where both fields are.",
        args![arg("a", "sdf2d"), arg("b", "sdf2d"),]
      ),
    ]),
  def("min")
    .imp(builtin_fn!(min, |c| match c.def_ix {
      8 => sort::min_max_seq_impl::<false>(c.ctx, c.arg_refs, c.args, c.kwargs),
      sdf2d::MIN_MAX_SDF_DEF_IX => sdf2d::min_max::<false>(c.arg_refs, c.args, c.kwargs),
      _ => min_max_impl(c.def_ix, c.arg(0), c.arg(1), "min", i64::min, f32::minimum),
    }))
    .sigs(sigs![
      sig(
        "int",
        "Returns the minimum of the provided arguments",
        args![arg("a", "int"), arg("b", "int"),]
      ),
      sig(
        "float",
        "Returns the minimum of the provided arguments; NaN if either is NaN",
        args![arg("a", "num"), arg("b", "num"),]
      ),
      sig(
        "vec3",
        "Component-wise minimum of two Vec3s",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "vec2",
        "Component-wise minimum of two Vec2s",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "texture",
        "Element-wise minimum of two same-shape textures",
        args![arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel minimum of a texture and a scalar",
        args![arg("a", "texture"), arg("b", "num"),]
      ),
      sig(
        "texture",
        "Per-channel minimum of a texture and a scalar",
        args![arg("a", "num"), arg("b", "texture"),]
      ),
      sig(
        "vec4",
        "Component-wise minimum of two Vec4s",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
      sig(
        "T | nil",
        "Returns the element of the sequence with the smallest key, or `nil` if the sequence is \
         empty.  The first of several equal-key elements wins.",
        args![
          arg("sequence", "seq<T>"),
          arg("by", "<|x: T, ix: int|: <num | bool | str | seq>> | nil")
            .cb(&["Element of the sequence", "Its index in the sequence"])
            .default(|| Value::Nil)
            .doc(
              "Key function with signature `|x: T, ix: int|: K`, where `K` is an int, float, \
               string, bool, or a list of those (compared element-wise, so `[primary, secondary]` \
               sorts on multiple keys).  Elements are used as their own keys if omitted."
            ),
        ]
      ),
      sig(
        "sdf2d",
        "Union: inside wherever either field is.",
        args![arg("a", "sdf2d"), arg("b", "sdf2d"),]
      ),
    ]),
  def("smin")
    .imp(imp!(sdf2d::smin_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "float",
        "Smooth min: `min(a, b)` with the corner rounded off wherever `a` and `b` are within `k` \
         of each other, lower by at most `k` (exactly `k` where `a == b`).  The polynomial kinds \
         equal `min(a, b)` exactly once `abs(a - b) >= k * 4` (quad), `* 6` (cubic), `* 16/3` \
         (quartic) or `* 3.41` (circular); `exp` and `root` blend everywhere.  Smooth in `a` and \
         `b`: it adds no crease where `a == b`, unlike the same formula written out with `min` \
         and `abs`.",
        args![
          arg("a", "num"),
          arg("b", "num"),
          arg("k", "num").doc("Blend width, in the units of `a` and `b`; `<= 0` is a plain `min`."),
          arg("kind", "str")
            .default(|| Value::String("quad".to_owned()))
            .doc(
              "Blend profile, after Quilez: `\"quad\"` (C1), `\"cubic\"` (C2), `\"quartic\"` (C2, \
               flatter), `\"circular\"` (a circular fillet of radius `k` between perpendicular \
               edges), `\"exp\"` and `\"root\"` (C-infinity, never exactly `min`)."
            ),
        ]
      ),
      sig(
        "sdf2d",
        "Smooth union of two fields: the corners where their outlines meet are filleted over a \
         width of `k`.  The result stays an `sdf2d`.  ",
        args![
          arg("a", "sdf2d"),
          arg("b", "sdf2d"),
          arg("k", "num").doc("Blend width; `<= 0` is a plain `min`."),
          arg("kind", "str")
            .default(|| Value::String("quad".to_owned()))
            .doc("Blend profile; see the numeric overload."),
        ]
      ),
    ]),
  def("smax")
    .imp(imp!(sdf2d::smax_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "float",
        "Smooth max: `max(a, b)` with the corner rounded off wherever `a` and `b` are within `k` \
         of each other, higher by at most `k` (exactly `k` where `a == b`).  The polynomial kinds \
         equal `max(a, b)` exactly once `abs(a - b) >= k * 4` (quad), `* 6` (cubic), `* 16/3` \
         (quartic) or `* 3.41` (circular); `exp` and `root` blend everywhere.  Smooth in `a` and \
         `b`: it adds no crease where `a == b`, unlike the same formula written out with `max` \
         and `abs`.",
        args![
          arg("a", "num"),
          arg("b", "num"),
          arg("k", "num").doc("Blend width, in the units of `a` and `b`; `<= 0` is a plain `max`."),
          arg("kind", "str")
            .default(|| Value::String("quad".to_owned()))
            .doc(
              "Blend profile, after Quilez: `\"quad\"` (C1), `\"cubic\"` (C2), `\"quartic\"` (C2, \
               flatter), `\"circular\"` (a circular fillet of radius `k` between perpendicular \
               edges), `\"exp\"` and `\"root\"` (C-infinity, never exactly `max`)."
            ),
        ]
      ),
      sig(
        "sdf2d",
        "Smooth intersection of two fields: the corners where their outlines meet are filleted \
         over a width of `k`.  The result stays an `sdf2d`.  `smax(a, -b, k)` is a smooth \
         difference.",
        args![
          arg("a", "sdf2d"),
          arg("b", "sdf2d"),
          arg("k", "num").doc("Blend width; `<= 0` is a plain `max`."),
          arg("kind", "str")
            .default(|| Value::String("quad".to_owned()))
            .doc("Blend profile; see the numeric overload."),
        ]
      ),
    ]),
  def("clamp")
    .imp(builtin_fn!(clamp, |mut c| {
      let (min, max) = (c.arg(0), c.arg(1));
      if c.def_ix == 0 {
        let (min, max) = (min.as_int().unwrap(), max.as_int().unwrap());
        return Ok(Value::Int(clampi(c.arg(2).as_int().unwrap(), min, max)));
      }
      let (min, max) = (min.as_float().unwrap(), max.as_float().unwrap());
      map_components(c.def_ix - 1, &mut c, 2, |x| clampf(x, min, max))
    }))
    .sigs(sigs![
      sig(
        "int",
        "Clamps a value between min and max",
        args![arg("min", "int"), arg("max", "int"), arg("value", "int"),]
      ),
      sig(
        "float",
        "Clamps a value between min and max",
        args![arg("min", "num"), arg("max", "num"), arg("value", "float"),]
      ),
      sig(
        "vec3",
        "Clamps each component of a Vec3 between min and max",
        args![arg("min", "num"), arg("max", "num"), arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Clamps each component of a Vec2 between min and max",
        args![arg("min", "num"), arg("max", "num"), arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Clamps every channel of a texture",
        args![
          arg("min", "num"),
          arg("max", "num"),
          arg("value", "texture"),
        ]
      ),
      sig(
        "vec4",
        "Clamps each component of a Vec4 between min and max",
        args![arg("min", "num"), arg("max", "num"), arg("value", "vec4"),]
      ),
    ]),
  def("sin").imp(componentwise!(sin, dmath::sin)).sigs(sigs![
    sig(
      "float",
      "Returns the sine of a numeric value",
      args![arg("value", "num"),]
    ),
    sig(
      "vec3",
      "Returns the sine of each component of a Vec3",
      args![arg("value", "vec3"),]
    ),
    sig(
      "vec2",
      "Returns a Vec2 with the sine of each component",
      args![arg("value", "vec2"),]
    ),
    sig(
      "texture",
      "Applies sine to every channel of a texture",
      args![arg("value", "texture"),]
    ),
    sig(
      "vec4",
      "Returns the sine of each component of a Vec4",
      args![arg("value", "vec4"),]
    ),
  ]),
  def("cos").imp(componentwise!(cos, dmath::cos)).sigs(sigs![
    sig("float", "Cosine", args![arg("value", "num"),]),
    sig(
      "vec3",
      "Returns a Vec3 with the cosine of each component",
      args![arg("value", "vec3"),]
    ),
    sig(
      "vec2",
      "Returns a Vec2 with the cosine of each component",
      args![arg("value", "vec2"),]
    ),
    sig(
      "texture",
      "Applies cosine to every channel of a texture",
      args![arg("value", "texture"),]
    ),
    sig(
      "vec4",
      "Returns a Vec4 with the cosine of each component",
      args![arg("value", "vec4"),]
    ),
  ]),
  def("tan").imp(componentwise!(tan, dmath::tan)).sigs(sigs![
    sig("float", "Tangent", args![arg("value", "num"),]),
    sig(
      "vec3",
      "Returns the tangent of each component of a Vec3",
      args![arg("value", "vec3"),]
    ),
    sig(
      "vec2",
      "Returns a Vec2 with the tangent of each component",
      args![arg("value", "vec2"),]
    ),
    sig(
      "texture",
      "Applies tangent to every channel of a texture",
      args![arg("value", "texture"),]
    ),
    sig(
      "vec4",
      "Returns the tangent of each component of a Vec4",
      args![arg("value", "vec4"),]
    ),
  ]),
  def("sinh")
    .imp(componentwise!(sinh, dmath::sinh))
    .sigs(sigs![
      sig(
        "float",
        "Returns the hyperbolic sine of a numeric value",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with the hyperbolic sine of each component",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with the hyperbolic sine of each component",
        args![arg("value", "vec2"),]
      ),
    ]),
  def("cosh")
    .imp(componentwise!(cosh, dmath::cosh))
    .sigs(sigs![
      sig(
        "float",
        "Returns the hyperbolic cosine of a numeric value",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with the hyperbolic cosine of each component",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with the hyperbolic cosine of each component",
        args![arg("value", "vec2"),]
      ),
    ]),
  def("tanh")
    .imp(componentwise!(tanh, dmath::tanh))
    .sigs(sigs![
      sig(
        "float",
        "Returns the hyperbolic tangent of a numeric value",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with the hyperbolic tangent of each component",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with the hyperbolic tangent of each component",
        args![arg("value", "vec2"),]
      ),
    ]),
  def("acos")
    .imp(componentwise!(acos, dmath::acos))
    .sigs(sigs![
      sig(
        "float",
        "Returns the arccosine of a numeric value",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with the arccosine of each component",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with the arccosine of each component",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Applies arccosine to every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Returns a Vec4 with the arccosine of each component",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("asin")
    .imp(componentwise!(asin, dmath::asin))
    .sigs(sigs![
      sig(
        "float",
        "Returns the arcsine of a numeric value",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with the arcsine of each component",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with the arcsine of each component",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Applies arcsine to every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Returns a Vec4 with the arcsine of each component",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("atan")
    .imp(componentwise!(atan, dmath::atan))
    .sigs(sigs![
      sig(
        "float",
        "Returns the arctangent of a numeric value",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with the arctangent of each component",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with the arctangent of each component",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Applies arctangent to every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Returns a Vec4 with the arctangent of each component",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("atan2")
    .imp(imp!(atan2_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "float",
        "Returns the arctangent of `y / x`, using the signs of both arguments to determine the \
         correct quadrant.",
        args![arg("y", "num"), arg("x", "num"),]
      ),
      sig(
        "float",
        "Returns the arctangent of `y / x` for a Vec2, using the signs of both components to \
         determine the correct quadrant.",
        args![arg("xy", "vec2"),]
      ),
      sig(
        "texture",
        "Per-channel atan2 of two textures (1-channel broadcasts against either side)",
        args![arg("y", "texture"), arg("x", "texture"),]
      ),
      sig(
        "texture",
        "Per-channel atan2 of a texture `y` against a constant `x`",
        args![arg("y", "texture"), arg("x", "num"),]
      ),
      sig(
        "texture",
        "Per-channel atan2 of a constant `y` against a texture `x`",
        args![arg("y", "num"), arg("x", "texture"),]
      ),
    ]),
  def("pow")
    .imp(builtin_fn!(pow, |mut c| {
      let exponent = c.arg(1).as_float().unwrap();
      map_components(c.def_ix, &mut c, 0, |x| dmath::powf(x, exponent))
    }))
    .sigs(sigs![
      // TODO: should split into int and float versions
      sig(
        "float",
        "`Returns `base` raised to the power of `exponent``",
        args![arg("base", "num"), arg("exponent", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with each component raised to the power of `exponent`",
        args![arg("base", "vec3"), arg("exponent", "num"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with each component raised to the power of `exponent`",
        args![arg("base", "vec2"), arg("exponent", "num"),]
      ),
      sig(
        "texture",
        "Raises every channel of a texture to a power",
        args![arg("base", "texture"), arg("exponent", "num"),]
      ),
      sig(
        "vec4",
        "Returns a Vec4 with each component raised to the power of `exponent`",
        args![arg("base", "vec4"), arg("exponent", "num"),]
      ),
    ]),
  def("exp").imp(componentwise!(exp, dmath::exp)).sigs(sigs![
    sig(
      "float",
      "Returns the exponential of a numeric value",
      args![arg("value", "num"),]
    ),
    sig(
      "vec3",
      "Returns a Vec3 with the exponential of each component",
      args![arg("value", "vec3"),]
    ),
    sig(
      "vec2",
      "Returns a Vec2 with the exponential of each component",
      args![arg("value", "vec2"),]
    ),
    sig(
      "texture",
      "Applies e^x to every channel of a texture",
      args![arg("value", "texture"),]
    ),
    sig(
      "vec4",
      "Returns a Vec4 with the exponential of each component",
      args![arg("value", "vec4"),]
    ),
  ]),
  def("log10")
    .imp(componentwise!(log10, dmath::log10))
    .sigs(sigs![
      sig(
        "float",
        "Returns the base-10 logarithm of a numeric value",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with the base-10 logarithm of each component",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with the base-10 logarithm of each component",
        args![arg("value", "vec2"),]
      ),
    ]),
  def("log2")
    .imp(componentwise!(log2, dmath::log2))
    .sigs(sigs![
      sig(
        "float",
        "Returns the base-2 logarithm of a numeric value",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with the base-2 logarithm of each component",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with the base-2 logarithm of each component",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Applies log base 2 to every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Returns a Vec4 with the base-2 logarithm of each component",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("ln").imp(componentwise!(ln, dmath::ln)).sigs(sigs![
    sig(
      "float",
      "Returns the natural logarithm of a numeric value",
      args![arg("value", "num"),]
    ),
    sig(
      "vec3",
      "Returns a Vec3 with the natural logarithm of each component",
      args![arg("value", "vec3"),]
    ),
    sig(
      "vec2",
      "Returns a Vec2 with the natural logarithm of each component",
      args![arg("value", "vec2"),]
    ),
  ]),
  def("trunc")
    .imp(componentwise!(trunc, f32::trunc))
    .sigs(sigs![
      sig(
        "float",
        "Truncates a numeric value to its integer part",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Truncates each component of a Vec3 to its integer part",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Truncates each component of a Vec2 to its integer part",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Applies trunc to every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Truncates each component of a Vec4 to its integer part",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("fract")
    .imp(componentwise!(fract, f32::fract))
    .sigs(sigs![
      sig(
        "float",
        "Returns the fractional part of a numeric value",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Returns a Vec3 with the fractional part of each component",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a Vec2 with the fractional part of each component",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Applies fract to every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Returns a Vec4 with the fractional part of each component",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("fract_floor")
    .imp(componentwise!(fract_floor, fract_floor))
    .aliases(&["gfract"])
    .sigs(sigs![
      sig(
        "float",
        "GLSL-style `fract`: `x - floor(x)`, so `gfract(-0.25)` is `0.75` where `fract` keeps the \
         sign and gives `-0.25`.  The result is in [0, 1) for finite inputs, except that a tiny \
         negative input rounds to exactly `1` (as `x - floor(x)` does in GLSL).  NaN and infinity \
         results are not guaranteed to match GLSL.",
        args![arg("x", "num"),]
      ),
      sig(
        "vec3",
        "Component-wise GLSL-style `fract`",
        args![arg("x", "vec3"),]
      ),
      sig(
        "vec2",
        "Component-wise GLSL-style `fract`",
        args![arg("x", "vec2"),]
      ),
      sig(
        "texture",
        "GLSL-style `fract` of every channel of a texture",
        args![arg("x", "texture"),]
      ),
      sig(
        "vec4",
        "Component-wise GLSL-style `fract`",
        args![arg("x", "vec4"),]
      ),
    ]),
  def("round")
    .imp(componentwise!(round, f32::round))
    .sigs(sigs![
      sig(
        "float",
        "Rounds a numeric value to the nearest integer",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Rounds each component of a Vec3 to the nearest integer",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Rounds each component of a Vec2 to the nearest integer",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Applies round to every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Rounds each component of a Vec4 to the nearest integer",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("ceil").imp(componentwise!(ceil, f32::ceil)).sigs(sigs![
    sig(
      "float",
      "Rounds a numeric value up to the nearest integer",
      args![arg("value", "num"),]
    ),
    sig(
      "vec3",
      "Rounds each component of a Vec3 up to the nearest integer",
      args![arg("value", "vec3"),]
    ),
    sig(
      "vec2",
      "Rounds each component of a Vec2 up to the nearest integer",
      args![arg("value", "vec2"),]
    ),
    sig(
      "texture",
      "Applies ceil to every channel of a texture",
      args![arg("value", "texture"),]
    ),
    sig(
      "vec4",
      "Rounds each component of a Vec4 up to the nearest integer",
      args![arg("value", "vec4"),]
    ),
  ]),
  def("floor")
    .imp(componentwise!(floor, f32::floor))
    .sigs(sigs![
      sig(
        "float",
        "Rounds a numeric value down to the nearest integer",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "Rounds each component of a Vec3 down to the nearest integer",
        args![arg("value", "vec3"),]
      ),
      sig(
        "vec2",
        "Rounds each component of a Vec2 down to the nearest integer",
        args![arg("value", "vec2"),]
      ),
      sig(
        "texture",
        "Applies floor to every channel of a texture",
        args![arg("value", "texture"),]
      ),
      sig(
        "vec4",
        "Rounds each component of a Vec4 down to the nearest integer",
        args![arg("value", "vec4"),]
      ),
    ]),
  def("fix_float")
    .imp(builtin_fn!(fix_float, |mut c| {
      map_components(c.def_ix, &mut c, 0, |x| if x.is_normal() { x } else { 0. })
    }))
    .sigs(sigs![
      sig(
        "float",
        "If the provided float is NaN, non-infinite, or subnormal, returns 0.0.  Otherwise, \
         returns the float unchanged.",
        args![arg("value", "num"),]
      ),
      sig(
        "vec3",
        "For each component of the Vec3, if it is NaN, non-infinite, or subnormal, returns 0.0.  \
         Otherwise, returns the component unchanged.",
        args![arg("value", "vec3").doc("Vec3 value to fix"),]
      ),
      sig(
        "vec2",
        "For each component of the Vec2, if it is NaN, non-infinite, or subnormal, returns 0.0.  \
         Otherwise, returns the component unchanged.",
        args![arg("value", "vec2").doc("Vec2 value to fix"),]
      ),
    ]),
  def("rad2deg")
    .imp(imp!(rad2deg_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "float",
      "Converts radians to degrees",
      args![arg("value", "num"),]
    ),]),
  def("deg2rad")
    .imp(imp!(deg2rad_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "float",
      "Converts degrees to radians",
      args![arg("value", "num"),]
    ),]),
  def("gte")
    .imp(builtin_fn!(gte, |c| {
      numeric_bool_op_impl::<{ BoolOp::Gte }>(c.def_ix, c.arg(0), c.arg(1))
    }))
    .sigs(sigs![
      sig("bool", "`a >= b`", args![arg("a", "int"), arg("b", "int"),]),
      sig("bool", "`a >= b`", args![arg("a", "num"), arg("b", "num"),]),
    ]),
  def("lte")
    .imp(builtin_fn!(lte, |c| {
      numeric_bool_op_impl::<{ BoolOp::Lte }>(c.def_ix, c.arg(0), c.arg(1))
    }))
    .sigs(sigs![
      sig("bool", "`a <= b`", args![arg("a", "int"), arg("b", "int"),]),
      sig("bool", "`a <= b`", args![arg("a", "num"), arg("b", "num"),]),
    ]),
  def("gt")
    .imp(builtin_fn!(gt, |c| {
      numeric_bool_op_impl::<{ BoolOp::Gt }>(c.def_ix, c.arg(0), c.arg(1))
    }))
    .sigs(sigs![
      sig("bool", "`a > b`", args![arg("a", "int"), arg("b", "int"),]),
      sig("bool", "`a > b`", args![arg("a", "num"), arg("b", "num"),]),
    ]),
  def("lt")
    .imp(builtin_fn!(lt, |c| {
      numeric_bool_op_impl::<{ BoolOp::Lt }>(c.def_ix, c.arg(0), c.arg(1))
    }))
    .sigs(sigs![
      sig("bool", "`a < b`", args![arg("a", "int"), arg("b", "int"),]),
      sig("bool", "`a < b`", args![arg("a", "num"), arg("b", "num"),]),
    ]),
  def("eq")
    .imp(builtin_fn!(eq, |c| {
      let lhs = c.arg(0);
      let rhs = c.arg(1);
      eq_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![
      sig("bool", "`a == b`", args![arg("a", "int"), arg("b", "int"),]),
      sig("bool", "`a == b`", args![arg("a", "num"), arg("b", "num"),]),
      sig("bool", "`a == b`", args![arg("a", "nil"), arg("b", "any"),]),
      sig("bool", "`a == b`", args![arg("a", "any"), arg("b", "nil"),]),
      sig(
        "bool",
        "`a == b`",
        args![arg("a", "bool"), arg("b", "bool"),]
      ),
      sig("bool", "`a == b`", args![arg("a", "str"), arg("b", "str"),]),
      sig(
        "bool",
        "`a == b`: true if all components are equal",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "bool",
        "`a == b`: true if all components are equal",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "bool",
        "`a == b`: true if all components are equal",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
    ]),
  def("neq")
    .imp(builtin_fn!(neq, |c| {
      let lhs = c.arg(0);
      let rhs = c.arg(1);
      neq_impl(c.def_ix, lhs, rhs)
    }))
    .sigs(sigs![
      sig("bool", "`a != b`", args![arg("a", "int"), arg("b", "int"),]),
      sig("bool", "`a != b`", args![arg("a", "num"), arg("b", "num"),]),
      sig("bool", "`a != b`", args![arg("a", "nil"), arg("b", "any"),]),
      sig("bool", "`a != b`", args![arg("a", "any"), arg("b", "nil"),]),
      sig(
        "bool",
        "`a != b`",
        args![arg("a", "bool"), arg("b", "bool"),]
      ),
      sig("bool", "`a != b`", args![arg("a", "str"), arg("b", "str"),]),
      sig(
        "bool",
        "`a != b`: true if any component differs",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "bool",
        "`a != b`: true if any component differs",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "bool",
        "`a != b`: true if any component differs",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
    ]),
  def("lerp")
    .imp(builtin_fn!(lerp, |c| match c.def_ix {
      sdf2d::LERP_SDF_DEF_IX => sdf2d::lerp(c.arg_refs, c.args, c.kwargs),
      _ => lerp_impl(c.def_ix, c.arg_refs, c.args, c.kwargs),
    }))
    .aliases(&["mix"])
    .sigs(sigs![
      sig(
        "vec3",
        "Linearly interpolates between two Vec3 values `a` and `b` by a factor `t`",
        args![arg("t", "num"), arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "float",
        "Linearly interpolates between two numeric values `a` and `b` by a factor `t`",
        args![arg("t", "num"), arg("a", "num"), arg("b", "num"),]
      ),
      sig(
        "vec2",
        "Linearly interpolates between two Vec2 values `a` and `b` by a factor `t`",
        args![arg("t", "num"), arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "vec4",
        "Linearly interpolates between two Vec4 values `a` and `b` by a factor `t`",
        args![arg("t", "num"), arg("a", "vec4"), arg("b", "vec4"),]
      ),
      sig(
        "texture",
        "Linearly interpolates between two textures by a constant factor `t` (1-channel \
         broadcasts against either side)",
        args![arg("t", "num"), arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "texture",
        "Linearly interpolates between two textures with a per-texel factor from texture `t` \
         (1-channel broadcasts on any operand)",
        args![
          arg("t", "texture"),
          arg("a", "texture"),
          arg("b", "texture"),
        ]
      ),
      sig(
        "texture",
        "Texture lerp with constants mixed in: each operand is a texture (matching dims; \
         1-channel broadcasts) or a constant (a vecN sets N channels, a number broadcasts) — \
         `lerp(mask, 0.85, 0.6)` maps a mask to a roughness range, `lerp(mask, albedo, vec3(0.2, \
         0.36, 0.12))` tints toward a color, `lerp(0.3, tex, vec3(1.))` fades toward white.",
        args![
          arg("t", "num | texture"),
          arg("a", "num | vec2 | vec3 | vec4 | texture"),
          arg("b", "num | vec2 | vec3 | vec4 | texture"),
        ]
      ),
      sig(
        "sdf2d",
        "Blends one shape into another by interpolating their distance fields. Unlike \
         `lerp_paths` it never produces a self-intersecting outline and does not depend on where \
         the paths start; features retract and grow instead of sliding. The shapes must overlap, \
         and at particular `t` values the blend can split into several pieces or change abruptly.",
        args![
          arg("t", "num").doc("Blend factor, clamped to [0, 1]. 0 gives `a`, 1 gives `b`."),
          arg("a", "sdf2d"),
          arg("b", "sdf2d"),
        ]
      ),
      sig(
        "vec2",
        "Blends each component of `a` toward `b` by the matching component of `t`.  Each \
         component is `t*b + (1 - t)*a` (exactly `b` where `t` is `1`), the same formula as the \
         number-`t` vector overloads, so `lerp(vec2(t), a, b)` equals `lerp(t, a, b)`.",
        args![arg("t", "vec2"), arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "vec3",
        "Blends each component of `a` toward `b` by the matching component of `t`.  Each \
         component is `t*b + (1 - t)*a` (exactly `b` where `t` is `1`), the same formula as the \
         number-`t` vector overloads, so `lerp(vec3(t), a, b)` equals `lerp(t, a, b)`.",
        args![arg("t", "vec3"), arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "vec4",
        "Blends each component of `a` toward `b` by the matching component of `t`.  Each \
         component is `t*b + (1 - t)*a` (exactly `b` where `t` is `1`), the same formula as the \
         number-`t` vector overloads, so `lerp(vec4(t), a, b)` equals `lerp(t, a, b)`.",
        args![arg("t", "vec4"), arg("a", "vec4"), arg("b", "vec4"),]
      ),
    ]),
  def("ramp")
    .imp(imp!(ramp::ramp_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "ramp<oneof<float | vec3>>",
      "Builds a multi-stop transfer function and returns it as a callable `|x: float|: \
       float|vec3`. Native easings evaluate segments exactly; closure easings bake into a \
       256-entry LUT at construct time (documented quantization). Common use: mapping noise into \
       other ranges, e.g. `fbm(pos=p) | ramp([[-1., 0.], [1., 1.]])`.",
      args![
        arg("stops", "seq<num | vec2 | vec3 | seq | map>").doc(
          "Stop list. Positioned form: `[[pos, value], …]` / `[[pos, value, ease], …]` / `[{pos, \
           value, ease?}, …]` with positions in raw input units. Bare form: `[value, …]` spaced \
           evenly over `domain`. Values must be all numbers or all vec3s (interpolated \
           componentwise). Duplicate positions make a hard edge."
        ),
        arg("domain", "seq<num> | vec2")
          .default(|| Value::Vec2(Vec2::new(0., 1.)))
          .doc("`[lo, hi]` placement range used only by the bare-values stop form."),
        arg("extend", "str")
          .default(|| Value::String("clamp".to_owned()))
          .doc(
            "Out-of-range behavior: \"clamp\" | \"repeat\" | \"mirror\" (period = stop extent)."
          ),
        arg("ease", "str | <|t: float|: num>")
          .cb(&["Interpolation factor between two neighboring stops, from 0 to 1"])
          .default(|| Value::String("linear".to_owned()))
          .doc(
            "Default segment easing: \"linear\" | \"smooth\" | \"smoother\" | \"step\", or a \
             `|t|: float` callable evaluated at construct time. A stop's own `ease` overrides it \
             for the segment leaving that stop."
          ),
      ]
    ),]),
  def("color_ramp")
    .imp(imp!(ramp::color_ramp_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "ramp<vec3>",
      "Color-specialized `ramp`: builds a gradient over vec3 stops (linear RGB in and out) and \
       returns a callable `|x: float|: vec3`. Non-linear-space mixing bakes into a 256-entry LUT \
       at construct time.",
      args![
        arg("stops", "seq<vec3 | seq | map>").doc(
          "Stop list as in `ramp`; values must be vec3 colors in linear RGB (use `srgb(0xRRGGBB)` \
           to bring in design-tool hex values)."
        ),
        arg("domain", "seq<num> | vec2")
          .default(|| Value::Vec2(Vec2::new(0., 1.)))
          .doc("`[lo, hi]` placement range used only by the bare-values stop form."),
        arg("extend", "str")
          .default(|| Value::String("clamp".to_owned()))
          .doc(
            "Out-of-range behavior: \"clamp\" | \"repeat\" | \"mirror\" (period = stop extent)."
          ),
        arg("ease", "str | <|t: float|: num>")
          .cb(&["Interpolation factor between two neighboring stops, from 0 to 1"])
          .default(|| Value::String("linear".to_owned()))
          .doc(
            "Default segment easing: \"linear\" | \"smooth\" | \"smoother\" | \"step\", or a \
             `|t|: float` callable evaluated at construct time."
          ),
        arg("space", "str")
          .default(|| Value::String("oklab".to_owned()))
          .doc(
            "Interpolation space: \"oklab\" (perceptually even; default) | \"oklch\" (hue as \
             shorter-arc angle, stays saturated) | \"linear\" (raw RGB / light mixing) | \"srgb\" \
             (legacy gamma-space, for matching design-tool gradients)."
          ),
      ]
    ),]),
  def("remap")
    .imp(imp!(ramp::remap_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "oneof<float | vec3 | texture>",
      "Linearly maps `x` from `[in_lo, in_hi]` to `[out_lo, out_hi]`, extrapolating unless \
       `clamp=true`.",
      args![
        arg("in_lo", "num").doc("Input range start."),
        arg("in_hi", "num").doc("Input range end."),
        arg("out_lo", "num").doc("Output range start."),
        arg("out_hi", "num").doc("Output range end."),
        arg("x", "num | vec3 | texture").doc(
          "Value to remap (componentwise for vec3; every channel for a texture). Last so \
           pipelines partially apply: `v | remap(-1., 1., 0., 1.)`."
        ),
        arg("clamp", "bool")
          .default(|| Value::Bool(false))
          .doc("Clamp the normalized position to [0, 1] before mapping (no extrapolation)."),
      ]
    ),]),
  def("srgb")
    .imp(imp!(ramp::srgb_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "vec3",
        "Decodes an sRGB-encoded hex color to a linear-RGB vec3 — the correct way to bring \
         design-tool colors into geoscript's linear color world.",
        args![arg("hex", "int").doc("sRGB-encoded hex color like `0xC97B4A`."),]
      ),
      sig(
        "vec3",
        "Decodes sRGB-encoded channel values (0–1) to a linear-RGB vec3.",
        args![
          arg("r", "num").doc("sRGB-encoded red in [0, 1]."),
          arg("g", "num").doc("sRGB-encoded green in [0, 1]."),
          arg("b", "num").doc("sRGB-encoded blue in [0, 1]."),
        ]
      ),
    ]),
  def("smoothstep")
    .imp(imp!(smoothstep_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "float",
        "Works the same as `smoothstep` in GLSL.\n\nIt returns 0 if `x < edge0`, 1 if `x > \
         edge1`, and a smooth Hermite interpolation between 0 and 1 for values of `x` between \
         `edge0` and `edge1`.",
        args![arg("edge0", "num"), arg("edge1", "num"), arg("x", "num"),]
      ),
      sig(
        "texture",
        "Applies smoothstep to every channel of a texture",
        args![
          arg("edge0", "num"),
          arg("edge1", "num"),
          arg("x", "texture"),
        ]
      ),
      sig(
        "vec2",
        "Component-wise `smoothstep`; each edge is a number shared by every component or a vector \
         of per-component edges",
        args![
          arg("edge0", "num | vec2"),
          arg("edge1", "num | vec2"),
          arg("x", "vec2"),
        ]
      ),
      sig(
        "vec3",
        "Component-wise `smoothstep`; each edge is a number shared by every component or a vector \
         of per-component edges",
        args![
          arg("edge0", "num | vec3"),
          arg("edge1", "num | vec3"),
          arg("x", "vec3"),
        ]
      ),
      sig(
        "vec4",
        "Component-wise `smoothstep`; each edge is a number shared by every component or a vector \
         of per-component edges",
        args![
          arg("edge0", "num | vec4"),
          arg("edge1", "num | vec4"),
          arg("x", "vec4"),
        ]
      ),
    ]),
  def("step")
    .imp(builtin_fn!(step, |c| Ok(zip_comps(
      [c.arg(0), c.arg(1)],
      |[e, x]| step(e, x)
    ))))
    .sigs(sigs![
      sig(
        "float",
        "GLSL-style `step`: `1` if `x >= edge`, else `0`.  Note the GLSL argument order: the edge \
         comes first.  NaN inputs give `0`, which is not guaranteed to match GLSL.",
        args![arg("edge", "num"), arg("x", "num"),]
      ),
      sig(
        "vec2",
        "Component-wise `step`; `edge` is a number shared by every component or a vector of \
         per-component edges",
        args![arg("edge", "num | vec2"), arg("x", "vec2"),]
      ),
      sig(
        "vec3",
        "Component-wise `step`; `edge` is a number shared by every component or a vector of \
         per-component edges",
        args![arg("edge", "num | vec3"), arg("x", "vec3"),]
      ),
      sig(
        "vec4",
        "Component-wise `step`; `edge` is a number shared by every component or a vector of \
         per-component edges",
        args![arg("edge", "num | vec4"), arg("x", "vec4"),]
      ),
    ]),
  def("linearstep")
    .imp(imp!(linearstep_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "float",
      "Same as `smoothstep` but with simple linear interpolation instead of Hermite \
       interpolation.\n\nIt returns 0 if `x < edge0`, 1 if `x > edge1`, and a linear \
       interpolation between 0 and 1 for values of `x` between `edge0` and `edge1`.",
      args![arg("edge0", "num"), arg("edge1", "num"), arg("x", "num"),]
    ),]),
  def("distance")
    .imp(imp!(distance_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["dist"])
    .sigs(sigs![
      sig(
        "float",
        "`sqrt((a.x - b.x)^2 + (a.y - b.y)^2 + (a.z - b.z)^2)`",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "float",
        "`sqrt((a.x - b.x)^2 + (a.y - b.y)^2`",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "texture",
        "Per-texel euclidean distance between two textures' channel vectors, producing a \
         1-channel texture",
        args![arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "float",
        "`sqrt((a.x - b.x)^2 + (a.y - b.y)^2 + (a.z - b.z)^2 + (a.w - b.w)^2)`",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
      sig(
        "float",
        "`abs(a - b)`",
        args![arg("a", "num"), arg("b", "num"),]
      ),
    ]),
  def("normalize")
    .imp(imp!(normalize_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "vec3",
        "Returns a normalized Vec3 (length 1) in the same direction as the input vector",
        args![arg("v", "vec3"),]
      ),
      sig(
        "vec2",
        "Returns a normalized Vec2 (length 1) in the same direction as the input vector",
        args![arg("v", "vec2"),]
      ),
      sig(
        "texture",
        "Per-texel normalization of a texture's channel vector to length 1",
        args![arg("v", "texture"),]
      ),
      sig(
        "vec4",
        "Returns a normalized Vec4 (length 1) in the same direction as the input vector",
        args![arg("v", "vec4"),]
      ),
    ]),
  def("dot")
    .imp(imp!(dot_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "float",
        "Dot product of two Vec3s: `a.x*b.x + a.y*b.y + a.z*b.z`",
        args![arg("a", "vec3"), arg("b", "vec3"),]
      ),
      sig(
        "float",
        "Dot product of two Vec2s: `a.x*b.x + a.y*b.y`",
        args![arg("a", "vec2"), arg("b", "vec2"),]
      ),
      sig(
        "texture",
        "Per-texel dot product of two textures' channel vectors, producing a 1-channel texture",
        args![arg("a", "texture"), arg("b", "texture"),]
      ),
      sig(
        "float",
        "Dot product of two Vec4s: `a.x*b.x + a.y*b.y + a.z*b.z + a.w*b.w`",
        args![arg("a", "vec4"), arg("b", "vec4"),]
      ),
    ]),
  def("cross")
    .imp(imp!(cross_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "vec3",
      "Cross product of two Vec3s, returning the Vec3 perpendicular to both (right-handed)",
      args![arg("a", "vec3"), arg("b", "vec3"),]
    ),]),
  def("poisson_points_2d")
    .imp(imp!(sampling::poisson_points_2d_impl(
      def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "seq<vec2>",
        "Generates a blue-noise (Poisson-disk) point set over [0,1)² via Bridson's algorithm, \
         packed as densely as the radius allows. Distances are TOROIDAL, so the set tiles \
         seamlessly with repeat-wrapped textures. Deterministic for a given seed.",
        args![
          arg("radius", "float").doc("Minimum distance between points, in UV units"),
          arg("seed", "int").default(|| Value::Int(0)),
        ]
      ),
      sig(
        "seq<vec2>",
        "Generates exactly `count` blue-noise (Poisson-disk) points over [0,1)² with toroidal \
         distances (tiles seamlessly). The point order is shuffled, so any prefix is itself a \
         well-spaced subset. Deterministic for a given seed.",
        args![
          arg("count", "int").doc("Exact number of points to return"),
          arg("seed", "int").default(|| Value::Int(0)),
        ]
      ),
    ]),
];

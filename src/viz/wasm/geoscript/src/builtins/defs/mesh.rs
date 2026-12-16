use super::prelude::*;
use crate::builtins::*;

const ALPHA_WRAP_3D_DOC_1: &str = "Computes an alpha-wrap of a mesh.  This is kind of like a concave version of a convex hull.  This function is guaranteed to produce watertight/2-manifold outputs.  `alpha_wrap` is an alias.\n\nFor more details, see here: https://doc.cgal.org/latest/Alpha_wrap_3/index.html";

const ALPHA_WRAP_3D_DOC_2: &str = "Computes an alpha-wrap of a sequence of points.  This is kind of like a concave version of a convex hull.  This function is guaranteed to produce watertight/2-manifold outputs.\n\nFor more details, see here: https://doc.cgal.org/latest/Alpha_wrap_3/index.html";

const REMESH_PLANAR_PATCHES_DOC_1: &str = "Remeshes a mesh by identifying planar regions and simplifying them into a simpler set of triangles.  This is useful for optimizing meshes produced by a variety of other built-in methods that tend to produce a lot of small triangles in flat areas.  Vertex attributes are carried over, with seams kept as split vertices.\n\nSee the docs for the underlying CGAL function for more details: https://doc.cgal.org/latest/Polygon_mesh_processing/index.html - Section 2.1.2 Remeshing";

const ISOTROPIC_REMESH_DOC_1: &str = "Remeshes a mesh to have more uniform edge lengths, targeting the specified edge length.  \n\nSee the docs for the underlying CGAL function for more details: https://doc.cgal.org/latest/Polygon_mesh_processing/index.html - Section 2.1.2 Remeshing";

const DELAUNAY_REMESH_DOC_1: &str = "Remeshes a mesh using a Delaunay refinement of a restricted Delaunay triangulation.  TODO improve docs once we understand the behavior of this function better.\n\nSee the docs for the underlying CGAL function for more details: https://doc.cgal.org/latest/Polygon_mesh_processing/index.html - Section 2.1.2 Remeshing";

pub const DEFS: &[FnDef] = &[
  def("box")
    .imp(imp!(box_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["cube"])
    .sigs(sigs![
      sig(
        "mesh",
        "Creates a rectangular prism mesh with the specified width, height, and depth",
        args![
          arg("width", "num").doc("Width along the X axis"),
          arg("height", "num").doc("Height along the Y axis"),
          arg("depth", "num").doc("Depth along the Z axis"),
          arg("uvs", "bool").default(|| Value::Bool(false)).doc(
            "Generate UVs: one planar chart per face, in world units.  Every edge becomes a UV \
             seam with duplicated vertices, so the mesh is no longer a single welded surface; \
             leave this off for meshes that will be smoothed, displaced, or used in booleans."
          ),
        ]
      ),
      // TODO: this should be split into two variants
      sig(
        "mesh",
        "Creates a box using a uniform or vector size",
        args![
          arg("size", "vec3 | num")
            .default(|| Value::Vec3(Vec3::new(1., 1., 1.)))
            .doc("Size of the box as a Vec3, or a single numeric value for a cube"),
          arg("uvs", "bool").default(|| Value::Bool(false)).doc(
            "Generate UVs: one planar chart per face, in world units.  Every edge becomes a UV \
             seam with duplicated vertices, so the mesh is no longer a single welded surface; \
             leave this off for meshes that will be smoothed, displaced, or used in booleans."
          ),
        ]
      ),
    ]),
  def("translate")
    .imp(builtin_fn!(translate, |c| {
      if c.def_ix >= sdf2d::TRANSLATE_SDF_DEF_IX {
        return sdf2d::translate(c.def_ix, c.arg_refs, c.args, c.kwargs);
      }
      translate_impl(c.def_ix, c.arg_refs, c.args, c.kwargs)
    }))
    .aliases(&["trans"])
    .examples(&[ex(33)])
    .sigs(sigs![
      sig(
        "mesh",
        "Translates a mesh in local space (right-multiply: M = M * T). The translation is \
         relative to the object's current orientation. Alias: `trans`.",
        args![arg("translation", "vec3"), arg("mesh", "mesh"),]
      ),
      sig(
        "mesh",
        "Translates a mesh in local space (right-multiply: M = M * T). Alias: `trans`.",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "light",
        "Translates a light in local space (right-multiply: M = M * T). The translation is \
         relative to the light's current orientation. Alias: `trans`.",
        args![arg("translation", "vec3"), arg("light", "light"),]
      ),
      sig(
        "light",
        "Translates a light in local space (right-multiply: M = M * T). Alias: `trans`.",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("light", "light"),
        ]
      ),
      sig(
        "mat4",
        "Composes a translation onto a transform matrix in local space (right-multiply: M = M * \
         T). Alias: `trans`.",
        args![arg("translation", "vec3"), arg("transform", "mat4"),]
      ),
      sig(
        "mat4",
        "Composes a translation onto a transform matrix in local space (right-multiply: M = M * \
         T). Alias: `trans`.",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("transform", "mat4"),
        ]
      ),
      sig(
        "texture",
        "Translates a texture's placement transform in base-UV units (right-multiply: M = M * T). \
         Alias: `trans`.",
        args![arg("offset", "vec2"), arg("texture", "texture"),]
      ),
      sig(
        "texture",
        "Translates a texture's placement transform in base-UV units (right-multiply: M = M * T). \
         Alias: `trans`.",
        args![arg("x", "num"), arg("y", "num"), arg("texture", "texture"),]
      ),
      sig(
        "path",
        "Translates a path.",
        args![
          arg("offset", "vec2").doc("Translation."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Translates a path.",
        args![
          arg("x", "num").doc("X translation."),
          arg("y", "num").doc("Y translation."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "sdf2d",
        "Moves a field.",
        args![arg("offset", "vec2"), arg("sdf", "sdf2d"),]
      ),
      sig(
        "sdf2d",
        "Moves a field.",
        args![arg("x", "num"), arg("y", "num"), arg("sdf", "sdf2d"),]
      ),
    ]),
  def("translate_global")
    .imp(imp!(translate_global_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["trans_global"])
    .sigs(sigs![
      sig(
        "mesh",
        "Translates a mesh in world space (left-multiply: M = T * M). The translation is always \
         along world axes regardless of the object's current orientation. Alias: `trans_global`.",
        args![arg("translation", "vec3"), arg("mesh", "mesh"),]
      ),
      sig(
        "mesh",
        "Translates a mesh in world space (left-multiply: M = T * M). Alias: `trans_global`.",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "light",
        "Translates a light in world space (left-multiply: M = T * M). The translation is always \
         along world axes regardless of the light's current orientation. Alias: `trans_global`.",
        args![arg("translation", "vec3"), arg("light", "light"),]
      ),
      sig(
        "light",
        "Translates a light in world space (left-multiply: M = T * M). Alias: `trans_global`.",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("light", "light"),
        ]
      ),
      sig(
        "mat4",
        "Composes a translation onto a transform matrix in world space (left-multiply: M = T * \
         M). Alias: `trans_global`.",
        args![arg("translation", "vec3"), arg("transform", "mat4"),]
      ),
      sig(
        "mat4",
        "Composes a translation onto a transform matrix in world space (left-multiply: M = T * \
         M). Alias: `trans_global`.",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("transform", "mat4"),
        ]
      ),
      sig(
        "texture",
        "Translates a texture's placement in base-UV units, unaffected by its current \
         rotation/scale (left-multiply: M = T * M). The idiomatic final placement op: `stamp | \
         scale(s) | rot(a) | trans_global(pos)`. Alias: `trans_global`.",
        args![arg("offset", "vec2"), arg("texture", "texture"),]
      ),
      sig(
        "texture",
        "Translates a texture's placement in base-UV units, unaffected by its current \
         rotation/scale (left-multiply: M = T * M). Alias: `trans_global`.",
        args![arg("x", "num"), arg("y", "num"), arg("texture", "texture"),]
      ),
    ]),
  def("rot")
    .imp(builtin_fn!(rot, |c| match c.def_ix {
      sdf2d::ROT_SDF_DEF_IX => sdf2d::rot(c.arg_refs, c.args, c.kwargs),
      _ => rot_impl(c.def_ix, c.arg_refs, c.args, c.kwargs),
    }))
    .sigs(sigs![
      sig(
        "mesh",
        "Rotates a mesh in local space using a Vec3 of Euler angles in radians (right-multiply: M \
         = M * R). The rotation is relative to the object's current orientation.",
        args![
          arg("rotation", "vec3").doc("Rotation defined by Euler angles in radians"),
          arg("mesh", "mesh").doc("Mesh to rotate"),
        ]
      ),
      sig(
        "mesh",
        "Rotates a mesh in local space using individual Euler angle components in radians \
         (right-multiply: M = M * R).",
        args![
          arg("x", "num").doc("Rotation about X axis (radians)"),
          arg("y", "num").doc("Rotation about Y axis (radians)"),
          arg("z", "num").doc("Rotation about Z axis (radians)"),
          arg("mesh", "mesh").doc("Mesh to rotate"),
        ]
      ),
      sig(
        "light",
        "Rotates a light in local space using a Vec3 of Euler angles in radians (right-multiply: \
         M = M * R).",
        args![
          arg("rotation", "vec3").doc("Rotation defined by Euler angles in radians"),
          arg("light", "light").doc("Light to rotate"),
        ]
      ),
      sig(
        "light",
        "Rotates a light in local space using individual Euler angle components in radians \
         (right-multiply: M = M * R).",
        args![
          arg("x", "num").doc("Rotation about X axis (radians)"),
          arg("y", "num").doc("Rotation about Y axis (radians)"),
          arg("z", "num").doc("Rotation about Z axis (radians)"),
          arg("light", "light").doc("Light to rotate"),
        ]
      ),
      sig(
        "mat4",
        "Composes a rotation onto a transform matrix in local space using a Vec3 of Euler angles \
         in radians (right-multiply: M = M * R).",
        args![arg("rotation", "vec3"), arg("transform", "mat4"),]
      ),
      sig(
        "mat4",
        "Composes a rotation onto a transform matrix in local space using individual Euler angle \
         components in radians (right-multiply: M = M * R).",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("transform", "mat4"),
        ]
      ),
      sig(
        "vec3",
        "Rotates a 3D point around the origin by a Vec3 of Euler angles in radians.",
        args![
          arg("rotation", "vec3").doc("Euler angles in radians."),
          arg("point", "vec3"),
        ]
      ),
      sig(
        "vec3",
        "Rotates a 3D point around the origin by individual Euler angle components in radians.",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("point", "vec3"),
        ]
      ),
      sig(
        "vec2",
        "Rotates a 2D point counter-clockwise around the origin.  There is only one rotation axis \
         in 2D, so this takes a single angle in radians.",
        args![
          arg("angle", "num").doc("Rotation angle in radians."),
          arg("point", "vec2"),
        ]
      ),
      sig(
        "texture",
        "Rotates a texture's placement transform in the UV plane (right-multiply: M = M * R; \
         local ops act about the texture's centered origin).  Counter-clockwise, matching the 2D \
         point `rot` convention.",
        args![
          arg("angle", "num").doc("Rotation angle in radians."),
          arg("texture", "texture"),
        ]
      ),
      sig(
        "path",
        "Rotates a path counter-clockwise about the origin.",
        args![
          arg("angle", "num").doc("Angle in radians."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "sdf2d",
        "Rotates a field about the origin.",
        args![
          arg("angle", "num").doc("Rotation angle in radians."),
          arg("sdf", "sdf2d"),
        ]
      ),
    ]),
  def("rot_global")
    .imp(imp!(rot_global_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "mesh",
        "Rotates a mesh in world space around the world origin using a Vec3 of Euler angles in \
         radians (left-multiply: M = R * M). This rotates both the object's orientation and its \
         position around the origin.",
        args![
          arg("rotation", "vec3").doc("Rotation defined by Euler angles in radians"),
          arg("mesh", "mesh").doc("Mesh to rotate"),
        ]
      ),
      sig(
        "mesh",
        "Rotates a mesh in world space around the world origin using individual Euler angle \
         components in radians (left-multiply: M = R * M).",
        args![
          arg("x", "num").doc("Rotation about X axis (radians)"),
          arg("y", "num").doc("Rotation about Y axis (radians)"),
          arg("z", "num").doc("Rotation about Z axis (radians)"),
          arg("mesh", "mesh").doc("Mesh to rotate"),
        ]
      ),
      sig(
        "light",
        "Rotates a light in world space around the world origin using a Vec3 of Euler angles in \
         radians (left-multiply: M = R * M).",
        args![
          arg("rotation", "vec3").doc("Rotation defined by Euler angles in radians"),
          arg("light", "light").doc("Light to rotate"),
        ]
      ),
      sig(
        "light",
        "Rotates a light in world space around the world origin using individual Euler angle \
         components in radians (left-multiply: M = R * M).",
        args![
          arg("x", "num").doc("Rotation about X axis (radians)"),
          arg("y", "num").doc("Rotation about Y axis (radians)"),
          arg("z", "num").doc("Rotation about Z axis (radians)"),
          arg("light", "light").doc("Light to rotate"),
        ]
      ),
      sig(
        "mat4",
        "Composes a rotation onto a transform matrix in world space around the world origin using \
         a Vec3 of Euler angles in radians (left-multiply: M = R * M).",
        args![arg("rotation", "vec3"), arg("transform", "mat4"),]
      ),
      sig(
        "mat4",
        "Composes a rotation onto a transform matrix in world space around the world origin using \
         individual Euler angle components in radians (left-multiply: M = R * M).",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("transform", "mat4"),
        ]
      ),
      sig(
        "vec3",
        "Rotates a 3D point around the origin by a Vec3 of Euler angles in radians.  A bare point \
         has no frame of its own, so this matches `rot`.",
        args![
          arg("rotation", "vec3").doc("Euler angles in radians."),
          arg("point", "vec3"),
        ]
      ),
      sig(
        "vec3",
        "Rotates a 3D point around the origin by individual Euler angle components in radians.  A \
         bare point has no frame of its own, so this matches `rot`.",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("point", "vec3"),
        ]
      ),
      sig(
        "vec2",
        "Rotates a 2D point counter-clockwise around the origin.  There is only one rotation axis \
         in 2D, so this takes a single angle in radians.  A bare point has no frame of its own, \
         so this matches `rot`.",
        args![
          arg("angle", "num").doc("Rotation angle in radians."),
          arg("point", "vec2"),
        ]
      ),
      sig(
        "texture",
        "Rotates a texture's placement in the UV plane about the base-UV origin (left-multiply: M \
         = R * M).  Counter-clockwise, matching the 2D point `rot` convention.",
        args![
          arg("angle", "num").doc("Rotation angle in radians."),
          arg("texture", "texture"),
        ]
      ),
    ]),
  def("rot_around_center")
    .imp(imp!(rot_around_center_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["rot_local"])
    .sigs(sigs![
      sig(
        "mesh",
        "Rotates a mesh around its current position (the translation component of its transform \
         matrix). The object spins in place without changing its world-space position. Equivalent \
         to: translate to origin, rotate, translate back.",
        args![
          arg("rotation", "vec3").doc("Rotation defined by Euler angles in radians"),
          arg("mesh", "mesh").doc("Mesh to rotate"),
        ]
      ),
      sig(
        "mesh",
        "Rotates a mesh around its current position using individual Euler angle components in \
         radians.",
        args![
          arg("x", "num").doc("Rotation about X axis (radians)"),
          arg("y", "num").doc("Rotation about Y axis (radians)"),
          arg("z", "num").doc("Rotation about Z axis (radians)"),
          arg("mesh", "mesh").doc("Mesh to rotate"),
        ]
      ),
      sig(
        "light",
        "Rotates a light around its current position using a Vec3 of Euler angles in radians.",
        args![
          arg("rotation", "vec3").doc("Rotation defined by Euler angles in radians"),
          arg("light", "light").doc("Light to rotate"),
        ]
      ),
      sig(
        "light",
        "Rotates a light around its current position using individual Euler angle components in \
         radians.",
        args![
          arg("x", "num").doc("Rotation about X axis (radians)"),
          arg("y", "num").doc("Rotation about Y axis (radians)"),
          arg("z", "num").doc("Rotation about Z axis (radians)"),
          arg("light", "light").doc("Light to rotate"),
        ]
      ),
      sig(
        "mat4",
        "Rotates a transform matrix around the position it encodes (the translation component), \
         using a Vec3 of Euler angles in radians.",
        args![arg("rotation", "vec3"), arg("transform", "mat4"),]
      ),
      sig(
        "mat4",
        "Rotates a transform matrix around the position it encodes (the translation component), \
         using individual Euler angle components in radians.",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("transform", "mat4"),
        ]
      ),
    ]),
  def("rot_axis")
    .imp(imp!(rot_axis_impl(arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "mesh",
        "Rotates a mesh around an arbitrary local axis by `angle` radians (right-multiply: M = M \
         * R).",
        args![
          arg("axis", "vec3").doc("Axis to rotate around (auto-normalized; must be non-zero)."),
          arg("angle", "num").doc("Rotation angle in radians."),
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "light",
        "Rotates a light around an arbitrary local axis by `angle` radians (right-multiply: M = M \
         * R).",
        args![
          arg("axis", "vec3").doc("Axis to rotate around (auto-normalized; must be non-zero)."),
          arg("angle", "num").doc("Rotation angle in radians."),
          arg("light", "light"),
        ]
      ),
      sig(
        "mat4",
        "Rotates a transform matrix around an arbitrary local axis by `angle` radians \
         (right-multiply: M = M * R).",
        args![
          arg("axis", "vec3").doc("Axis to rotate around (auto-normalized; must be non-zero)."),
          arg("angle", "num").doc("Rotation angle in radians."),
          arg("transform", "mat4"),
        ]
      ),
      sig(
        "vec3",
        "Rotates a 3D point around an arbitrary axis through the origin by `angle` radians.",
        args![
          arg("axis", "vec3").doc("Axis to rotate around (auto-normalized; must be non-zero)."),
          arg("angle", "num").doc("Rotation angle in radians."),
          arg("point", "vec3"),
        ]
      ),
    ]),
  def("align")
    .imp(imp!(align_impl(arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "mesh",
        "Rotates a mesh so its local `from` axis points along world-space direction `to`. Without \
         `up_from`/`up_to` this is the minimal rotation (no roll control); supplying them \
         additionally rolls about `to` so `up_from` points toward `up_to`. Replaces the current \
         rotation while preserving position and scale.",
        args![
          arg("to", "vec3")
            .doc("World-space direction to point the `from` axis along (auto-normalized)"),
          arg("mesh", "mesh"),
          arg("from", "vec3")
            .default(|| Value::Vec3(Vec3::new(0., 0., -1.)))
            .doc("Local-space axis to align (auto-normalized); defaults to -Z"),
          arg("up_from", "vec3 | nil").default(|| Value::Nil).doc(
            "Optional secondary local axis for roll control, rolled toward `up_to` (best-effort, \
             projected perpendicular to `from`). Must be paired with `up_to`."
          ),
          arg("up_to", "vec3 | nil")
            .default(|| Value::Nil)
            .doc("World-space target for `up_from`. Must be paired with `up_from`."),
        ]
      ),
      sig(
        "light",
        "Rotates a light so its local `from` axis points along world-space direction `to`. \
         Without `up_from`/`up_to` this is the minimal rotation (no roll control); supplying them \
         additionally rolls about `to` so `up_from` points toward `up_to`. Replaces the current \
         rotation while preserving position.",
        args![
          arg("to", "vec3")
            .doc("World-space direction to point the `from` axis along (auto-normalized)"),
          arg("light", "light"),
          arg("from", "vec3")
            .default(|| Value::Vec3(Vec3::new(0., 0., -1.)))
            .doc("Local-space axis to align (auto-normalized); defaults to -Z"),
          arg("up_from", "vec3 | nil").default(|| Value::Nil).doc(
            "Optional secondary local axis for roll control, rolled toward `up_to` (best-effort, \
             projected perpendicular to `from`). Must be paired with `up_to`."
          ),
          arg("up_to", "vec3 | nil")
            .default(|| Value::Nil)
            .doc("World-space target for `up_from`. Must be paired with `up_from`."),
        ]
      ),
      sig(
        "mat4",
        "Rotates a transform matrix so its local `from` axis points along world-space direction \
         `to`. Without `up_from`/`up_to` this is the minimal rotation (no roll control); \
         supplying them additionally rolls about `to` so `up_from` points toward `up_to`. \
         Replaces the current rotation while preserving position and scale.",
        args![
          arg("to", "vec3")
            .doc("World-space direction to point the `from` axis along (auto-normalized)"),
          arg("transform", "mat4"),
          arg("from", "vec3")
            .default(|| Value::Vec3(Vec3::new(0., 0., -1.)))
            .doc("Local-space axis to align (auto-normalized); defaults to -Z"),
          arg("up_from", "vec3 | nil").default(|| Value::Nil).doc(
            "Optional secondary local axis for roll control, rolled toward `up_to` (best-effort, \
             projected perpendicular to `from`). Must be paired with `up_to`."
          ),
          arg("up_to", "vec3 | nil")
            .default(|| Value::Nil)
            .doc("World-space target for `up_from`. Must be paired with `up_from`."),
        ]
      ),
    ]),
  def("scale")
    .imp(builtin_fn!(scale, |c| match c.def_ix {
      sdf2d::SCALE_SDF_DEF_IX => sdf2d::scale(c.arg_refs, c.args, c.kwargs),
      _ => scale_impl(c.def_ix, c.arg_refs, c.args, c.kwargs),
    }))
    .sigs(sigs![
      sig(
        "mesh",
        "Scales a mesh in local space by separate factors along each axis (right-multiply: M = M \
         * S).",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("mesh", "mesh"),
        ]
      ),
      // TODO: this should be split into two variants
      sig(
        "mesh",
        "Scales a mesh in local space (right-multiply: M = M * S). Accepts a Vec3 for non-uniform \
         scaling or a number for uniform scaling.",
        args![arg("scale", "vec3 | num"), arg("mesh", "mesh"),]
      ),
      sig(
        "mat4",
        "Composes a non-uniform scale onto a transform matrix in local space (right-multiply: M = \
         M * S).",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("transform", "mat4"),
        ]
      ),
      sig(
        "mat4",
        "Composes a scale onto a transform matrix in local space (right-multiply: M = M * S). \
         Accepts a Vec3 for non-uniform scaling or a number for uniform scaling.",
        args![arg("scale", "vec3 | num"), arg("transform", "mat4"),]
      ),
      sig(
        "texture",
        "Scales a texture's placement transform (right-multiply: M = M * S; local ops act about \
         the texture's centered origin). Accepts a Vec2 for non-uniform scaling or a number for \
         uniform scaling.",
        args![arg("scale", "vec2 | num"), arg("texture", "texture"),]
      ),
      sig(
        "path",
        "Scales a path about the origin. A non-uniform scale converts arcs to cubic Béziers.",
        args![
          arg("scale", "num | vec2").doc("Uniform factor, or per-axis factors as a `vec2`."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Scales a path about the origin. A non-uniform scale converts arcs to cubic Béziers.",
        args![
          arg("x", "num").doc("X factor."),
          arg("y", "num").doc("Y factor."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "sdf2d",
        "Scales a field about the origin. Only uniform scaling keeps the values true distances, \
         so a non-uniform scale is an error.",
        args![
          arg("scale", "num | vec2").doc(
            "Uniform scale factor. A `vec2` is accepted only when its components have equal \
             magnitude (a mirror)."
          ),
          arg("sdf", "sdf2d"),
        ]
      ),
    ]),
  def("origin_to_geometry")
    .imp(imp!(origin_to_geometry_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "mesh",
        "Moves the mesh so that its origin is at the center of its geometry (averge of all its \
         vertices), returning a new mesh.\n\nThis will actually modify the vertex positions and \
         preserve any existing transforms.",
        args![arg("mesh", "mesh"),]
      ),
      sig(
        "path",
        "Moves a 2D path so that its origin is at its centroid (signed-area centroid of the \
         filled region when any subpath is closed, arc-length centroid otherwise), returning a \
         new path. Preserves any existing transforms.",
        args![arg("path", "path").doc("Path to center."),]
      ),
    ]),
  def("apply_transforms")
    .imp(imp!(apply_transforms_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "mesh",
        "Applies rotation, translation, and scale transforms to the vertices of a mesh, resetting \
         the transforms to identity",
        args![arg("mesh", "mesh"),]
      ),
      sig(
        "path",
        "Bakes the 2D affine transform into the path's segment control points, resetting the \
         transform to identity. Only works with trace_path/trace_svg_path paths.",
        args![arg("path", "path").doc("Path whose transform will be baked into its geometry."),]
      ),
      sig(
        "seq<mesh>",
        "Applies transforms to each mesh in a sequence, resetting each transform to identity.",
        args![arg("meshes", "seq<mesh>")
          .doc("Sequence of meshes whose transforms will be baked into their vertices."),]
      ),
    ]),
  def("apply_mat4")
    .imp(imp!(apply_mat4_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "mesh",
        "Sets the transform of a mesh to an explicit 4x4 matrix (row-major order)",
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
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "mesh",
        "Sets the transform of a mesh to the given `mat4`",
        args![arg("matrix", "mat4"), arg("mesh", "mesh"),]
      ),
    ]),
  def("flip_normals")
    .imp(imp!(flip_normals_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Flips the normals of a mesh, returning a new mesh with inverted normals.  This actually \
       flips the winding order of the mesh's triangles under the hood and re-computes normals \
       based off that.",
      args![arg("mesh", "mesh"),]
    ),]),
  def("reflect")
    .imp(imp!(reflect_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "mesh",
        "Mirrors a mesh across the plane through the origin with the given `normal`, returning a \
         new mesh.  Vertex positions and normals are reflected and triangle winding is reversed \
         so the result stays consistently oriented (rather than turning inside-out).  Operates in \
         the mesh's local space.",
        args![
          arg("normal", "vec3").doc("Normal of the mirror plane (need not be normalized)."),
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "mesh",
        "Mirrors a mesh across the plane with the given `normal`, shifted from the origin by \
         `offset` along that normal, returning a new mesh.  Vertex positions and normals are \
         reflected and triangle winding is reversed so the result stays consistently oriented.  \
         Operates in the mesh's local space.",
        args![
          arg("normal", "vec3").doc("Normal of the mirror plane (need not be normalized)."),
          arg("offset", "num").doc(
            "Signed distance of the mirror plane from the origin, measured along the unit \
             `normal`."
          ),
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "path",
        "Reflects a path across the line through the origin running along `axis`.",
        args![
          arg("axis", "vec2").doc("Direction of the mirror line, which passes through the origin."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Reflects a path across the line running along `axis`, shifted by `offset` along the \
         line's normal.",
        args![
          arg("axis", "vec2").doc("Direction of the mirror line."),
          arg("offset", "num")
            .doc("Distance of the mirror line from the origin along the line's normal."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "sdf2d",
        "Reflects a field across the line through the origin running along `axis`.",
        args![
          arg("axis", "vec2").doc("Direction of the mirror line, which passes through the origin."),
          arg("sdf", "sdf2d"),
        ]
      ),
      sig(
        "sdf2d",
        "Reflects a field across the line running along `axis`, shifted by `offset` along the \
         line's normal.",
        args![
          arg("axis", "vec2").doc("Direction of the mirror line."),
          arg("offset", "num")
            .doc("Distance of the mirror line from the origin along the line's normal."),
          arg("sdf", "sdf2d"),
        ]
      ),
    ]),
  def("reflect_x")
    .imp(builtin_fn!(reflect_x, |c| {
      reflect_axis_impl(
        c.def_ix,
        c.arg_refs,
        c.args,
        c.kwargs,
        Vec3::new(1., 0., 0.),
      )
    }))
    .sigs(sigs![
      sig(
        "mesh",
        "Mirrors a mesh across the `x = 0` plane (negating x), returning a new mesh with winding \
         reversed to stay consistently oriented.",
        args![arg("mesh", "mesh"),]
      ),
      sig(
        "mesh",
        "Mirrors a mesh across the plane `x = offset`, returning a new mesh with winding reversed \
         to stay consistently oriented.",
        args![
          arg("offset", "num").doc("X position of the mirror plane."),
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "path",
        "Reflects a path across the x axis (negates y).",
        args![arg("path", "path")
          .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),]
      ),
      sig(
        "path",
        "Reflects a path across the line `y = offset`.",
        args![
          arg("offset", "num").doc("Mirror over the line `y = offset` instead."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
    ]),
  def("reflect_y")
    .imp(builtin_fn!(reflect_y, |c| {
      reflect_axis_impl(
        c.def_ix,
        c.arg_refs,
        c.args,
        c.kwargs,
        Vec3::new(0., 1., 0.),
      )
    }))
    .sigs(sigs![
      sig(
        "mesh",
        "Mirrors a mesh across the `y = 0` plane (negating y), returning a new mesh with winding \
         reversed to stay consistently oriented.",
        args![arg("mesh", "mesh"),]
      ),
      sig(
        "mesh",
        "Mirrors a mesh across the plane `y = offset`, returning a new mesh with winding reversed \
         to stay consistently oriented.",
        args![
          arg("offset", "num").doc("Y position of the mirror plane."),
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "path",
        "Reflects a path across the y axis (negates x).",
        args![arg("path", "path")
          .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),]
      ),
      sig(
        "path",
        "Reflects a path across the line `x = offset`.",
        args![
          arg("offset", "num").doc("Mirror over the line `x = offset` instead."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
    ]),
  def("reflect_z")
    .imp(builtin_fn!(reflect_z, |c| {
      reflect_axis_impl(
        c.def_ix,
        c.arg_refs,
        c.args,
        c.kwargs,
        Vec3::new(0., 0., 1.),
      )
    }))
    .sigs(sigs![
      sig(
        "mesh",
        "Mirrors a mesh across the `z = 0` plane (negating z), returning a new mesh with winding \
         reversed to stay consistently oriented.",
        args![arg("mesh", "mesh"),]
      ),
      sig(
        "mesh",
        "Mirrors a mesh across the plane `z = offset`, returning a new mesh with winding reversed \
         to stay consistently oriented.",
        args![
          arg("offset", "num").doc("Z position of the mirror plane."),
          arg("mesh", "mesh"),
        ]
      ),
    ]),
  def("partition_faces")
    .imp(imp!(partition_faces_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .aliases(&["partition_mesh"])
    .sigs(sigs![sig(
      "seq<mesh>",
      "Partitions a mesh's faces into separate sub-meshes using `predicate`, returning a sequence \
       of meshes.  Always returns at least two meshes (trailing partitions may be empty).  \
       Shared-vertex connectivity and per-vertex attributes (normals, uv, tangent) are preserved \
       within each partition.  This is NOT lazy; the partition is computed at the time this \
       function is called.",
      args![
        arg("predicate", "|v0: vec3, v1: vec3, v2: vec3|: <bool | int>")
          .cb(&[
            "First vertex of the triangle, in the mesh's local space",
            "Second vertex, counter-clockwise from the first",
            "Third vertex"
          ])
          .doc(
            "Called once per triangle with its three vertex positions `|v0: vec3, v1: vec3, v2: \
             vec3|` in CCW winding order and the mesh's local space.  Return a bool to sort the \
             face into output mesh 0 (false) or 1 (true), or an int to route it into the output \
             mesh at that index (clamped to `0..=100000`)."
          ),
        arg("mesh", "mesh"),
        arg("transformed", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When true, the mesh's transform is applied to the vertex positions passed to \
             `predicate` (world space).  When false (default), positions are in the mesh's local \
             space.  Either way, the mesh's transform is copied to every output mesh."
          ),
      ]
    ),]),
  def("is_manifold")
    .imp(imp!(is_manifold_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "bool",
      "Returns true if the mesh satisfies the manifold condition.  Assumes the mesh is a single \
       connected component; disconnected islands or parts may produce incorrect results.  By \
       default checks for 2-manifold (watertight): every edge shared by exactly two faces.  Set \
       `two_manifold=false` to check only for 1-manifold (no edge shared by more than two faces).  \
       This check is purely topological; vertex positions, normals, and winding order are not \
       considered.",
      args![
        arg("mesh", "mesh").doc("The mesh to check"),
        arg("two_manifold", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "If true (default), checks that every edge is shared by exactly two faces \
             (watertight/2-manifold).  If false, checks only that no edge is shared by more than \
             two faces (1-manifold)."
          ),
      ]
    ),]),
  // TODO: would be nice to add this to multiple modules depending on signature
  def("join")
    .imp(imp!(join_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(31)])
    .sigs(sigs![
      sig(
        "T",
        "Combines a sequence of meshes into one mesh containing all geometry from the \
         inputs.\n\nThis does NOT perform a boolean union; for that, use the `union` function or \
         the `|` operator to create a union over a sequence of meshes.\n\nA sequence of 2D paths \
         is instead grouped into one path holding all of their subpaths in order, exactly like \
         `path(seq)`.  Overlaps and winding are left as they are; use `path_union` for a true \
         union.",
        args![arg("meshes", "seq<T: mesh | path>").doc("Sequence of meshes, or of 2D paths"),]
      ),
      sig(
        "str",
        "Joins a sequence of strings into a single string, inserting the `separator` between each \
         element",
        args![
          // this needs to stay required in order to allow the signatures to be disambiguated
          arg("separator", "str").doc("String to insert between each mesh"),
          arg("strings", "seq<str>").doc("Sequence of strings to join"),
        ]
      ),
    ]),
  def("union")
    .imp(builtin_fn!(union, |c| {
      boolean_builtin(
        c.def_ix,
        c.arg_refs,
        c.args,
        c.kwargs,
        c.ctx,
        MeshBooleanOp::Union,
      )
    }))
    .sigs(sigs![
      sig(
        "mesh",
        "Returns the boolean union of two meshes (`a | b`)",
        args![
          arg("a", "mesh"),
          arg("b", "mesh"),
          arg("split_seams", "bool")
            .default(|| Value::Bool(false))
            .doc(
            "When the operands carry per-vertex attributes, the cut curve is an attribute seam.  \
             By default its vertices are welded, blending both sides' values, so the output stays \
             2-manifold.  `true` keeps each side's values on duplicate vertices instead (like \
             `rail_sweep`'s `split_seams`), leaving the mesh open along the cut.  Authored seams \
             such as UV cuts survive either way."
          ),
          arg("tag", "str | nil").default(|| Value::Nil).doc(
            "Name of a scalar vertex attribute to write, recording which operand each part of the \
             result came from: 0 for `a`, 1 for `b`.  An existing attribute of that name is \
             overwritten; for nested booleans use a different name per level, or assign your own \
             ids with `set_attr` beforehand and leave this off.  Vertices welded on the cut curve \
             hold one value for every operand meeting there (see `tag_cut`), and the faces \
             touching the cut ramp towards it; pass `split_seams=true` for exact per-side values.  \
             Read it with `split_by_field(|p, n, {src}| 0.5 - src)`, or as a texture stack's \
             `stackIndexAttr` (which wants [0, 1]: remap with `set_attr` when there are more than \
             two operands)."
          ),
          arg("tag_cut", "str")
            .default(|| Value::String("blend".to_owned()))
            .doc(
              "What `tag` holds on the welded cut curve.\n\n- `\"blend\"` (default): the average \
               of the operands meeting there, so the cut between operands `i` and `j` sits at \
               exactly `(i + j) / 2`: `split_by_field` at that value cuts exactly along it.  Both \
               sides ramp.\n- `\"min\"`: the lowest index wins.  The earlier operand's faces stay \
               exactly at its index right up to the cut and only the later operand's faces ramp, \
               e.g. a wall that stays clean while the tag fades in over the first ring of \
               triangles inside a carved pit.\n- `\"max\"`: the highest index wins; the \
               reverse.\n\nThe choice stays with the attribute, so later booleans on the result \
               weld it the same way."
            ),
        ]
      ),
      sig(
        "T",
        "Returns the boolean union of a sequence of meshes (`meshes[0] | meshes[1] | ...`)",
        args![
          arg("meshes", "seq<T: mesh | path | sdf2d>").doc(
            "Sequence of meshes, combined left to right. A sequence of paths or of `sdf2d` fields \
             is accepted too and gives the matching 2D operation."
          ),
          arg("split_seams", "bool")
            .default(|| Value::Bool(false))
            .doc(
            "When the operands carry per-vertex attributes, the cut curve is an attribute seam.  \
             By default its vertices are welded, blending both sides' values, so the output stays \
             2-manifold.  `true` keeps each side's values on duplicate vertices instead (like \
             `rail_sweep`'s `split_seams`), leaving the mesh open along the cut.  Authored seams \
             such as UV cuts survive either way."
          ),
          arg("tag", "str | nil").default(|| Value::Nil).doc(
            "Name of a scalar vertex attribute to write, recording which operand each part of the \
             result came from: its position in `meshes`.  An existing attribute of that name is \
             overwritten; for nested booleans use a different name per level, or assign your own \
             ids with `set_attr` beforehand and leave this off.  Vertices welded on the cut curve \
             hold one value for every operand meeting there (see `tag_cut`), and the faces \
             touching the cut ramp towards it; pass `split_seams=true` for exact per-side values.  \
             Read it with `split_by_field(|p, n, {src}| 0.5 - src)`, or as a texture stack's \
             `stackIndexAttr` (which wants [0, 1]: remap with `set_attr` when there are more than \
             two operands)."
          ),
          arg("tag_cut", "str")
            .default(|| Value::String("blend".to_owned()))
            .doc(
              "What `tag` holds on the welded cut curve.\n\n- `\"blend\"` (default): the average \
               of the operands meeting there, so the cut between operands `i` and `j` sits at \
               exactly `(i + j) / 2`: `split_by_field` at that value cuts exactly along it.  Both \
               sides ramp.\n- `\"min\"`: the lowest index wins.  The earlier operand's faces stay \
               exactly at its index right up to the cut and only the later operand's faces ramp, \
               e.g. a wall that stays clean while the tag fades in over the first ring of \
               triangles inside a carved pit.\n- `\"max\"`: the highest index wins; the \
               reverse.\n\nThe choice stays with the attribute, so later booleans on the result \
               weld it the same way."
            ),
        ]
      ),
      sig(
        "sdf2d",
        "Union of two fields: inside wherever either is. Same as `min(a, b)`, or `smin(a, b, \
         smooth, kind)` when `smooth > 0`. The result stays an `sdf2d`.",
        args![
          arg("a", "sdf2d"),
          arg("b", "sdf2d"),
          arg("smooth", "num")
            .default(|| Value::Float(0.))
            .doc("Fillet width where the outlines meet, as in `smin`; 0 keeps the corners sharp."),
          arg("kind", "str")
            .default(|| Value::String("quad".to_owned()))
            .doc("Blend profile when `smooth > 0`; see `smin`."),
        ]
      ),
      sig(
        "path",
        "Union of two 2D paths; identical to `path_union(a, b)`.",
        args![
          arg("a", "path"),
          arg("b", "path"),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for the inputs: evenodd, nonzero, positive, negative (or numeric enum \
               0-3)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc(
              "Max turning angle (degrees) per segment when flattening curves; defaults to the \
               ambient curve angle."
            ),
          arg("sample_count", "int")
            .default(|| Value::Int(64))
            .doc("Initial probe density for lazy paths."),
          arg("engine", "str | nil")
            .default(|| Value::Nil)
            .doc("Boolean engine override; see `path_union`."),
        ]
      ),
      sig(
        "path",
        "Union of a sequence of 2D paths; identical to `path_union(paths)`. The plain \
         `union(sequence)` form also accepts paths or fields and picks the operation from the \
         items; this signature is the one reached when a path option is passed.",
        args![
          arg("paths", "seq<path>").doc("Sequence of paths, combined left to right."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for the inputs: evenodd, nonzero, positive, negative (or numeric enum \
               0-3)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc(
              "Max turning angle (degrees) per segment when flattening curves; defaults to the \
               ambient curve angle."
            ),
          arg("sample_count", "int")
            .default(|| Value::Int(64))
            .doc("Initial probe density for lazy paths."),
          arg("engine", "str | nil")
            .default(|| Value::Nil)
            .doc("Boolean engine override; see `path_union`."),
        ]
      ),
    ]),
  def("difference")
    .imp(builtin_fn!(difference, |c| {
      boolean_builtin(
        c.def_ix,
        c.arg_refs,
        c.args,
        c.kwargs,
        c.ctx,
        MeshBooleanOp::Difference,
      )
    }))
    .examples(&[ex(26)])
    .sigs(sigs![
      sig(
        "mesh",
        "Returns the boolean difference of two meshes (`a - b`)",
        args![
          arg("a", "mesh").doc("Base mesh"),
          arg("b", "mesh").doc("Mesh to subtract"),
          arg("split_seams", "bool")
            .default(|| Value::Bool(false))
            .doc(
            "When the operands carry per-vertex attributes, the cut curve is an attribute seam.  \
             By default its vertices are welded, blending both sides' values, so the output stays \
             2-manifold.  `true` keeps each side's values on duplicate vertices instead (like \
             `rail_sweep`'s `split_seams`), leaving the mesh open along the cut.  Authored seams \
             such as UV cuts survive either way."
          ),
          arg("tag", "str | nil").default(|| Value::Nil).doc(
            "Name of a scalar vertex attribute to write, recording which operand each part of the \
             result came from: 0 for `a`, 1 for `b`.  An existing attribute of that name is \
             overwritten; for nested booleans use a different name per level, or assign your own \
             ids with `set_attr` beforehand and leave this off.  Vertices welded on the cut curve \
             hold one value for every operand meeting there (see `tag_cut`), and the faces \
             touching the cut ramp towards it; pass `split_seams=true` for exact per-side values.  \
             Read it with `split_by_field(|p, n, {src}| 0.5 - src)`, or as a texture stack's \
             `stackIndexAttr` (which wants [0, 1]: remap with `set_attr` when there are more than \
             two operands)."
          ),
          arg("tag_cut", "str")
            .default(|| Value::String("blend".to_owned()))
            .doc(
              "What `tag` holds on the welded cut curve.\n\n- `\"blend\"` (default): the average \
               of the operands meeting there, so the cut between operands `i` and `j` sits at \
               exactly `(i + j) / 2`: `split_by_field` at that value cuts exactly along it.  Both \
               sides ramp.\n- `\"min\"`: the lowest index wins.  The earlier operand's faces stay \
               exactly at its index right up to the cut and only the later operand's faces ramp, \
               e.g. a wall that stays clean while the tag fades in over the first ring of \
               triangles inside a carved pit.\n- `\"max\"`: the highest index wins; the \
               reverse.\n\nThe choice stays with the attribute, so later booleans on the result \
               weld it the same way."
            ),
        ]
      ),
      sig(
        "T",
        "Returns the boolean difference of a sequence of meshes (`meshes[0] - meshes[1] - ...`)",
        args![
          arg("meshes", "seq<T: mesh | path | sdf2d>").doc(
            "Sequence of meshes, combined left to right. A sequence of paths or of `sdf2d` fields \
             is accepted too and gives the matching 2D operation."
          ),
          arg("split_seams", "bool")
            .default(|| Value::Bool(false))
            .doc(
            "When the operands carry per-vertex attributes, the cut curve is an attribute seam.  \
             By default its vertices are welded, blending both sides' values, so the output stays \
             2-manifold.  `true` keeps each side's values on duplicate vertices instead (like \
             `rail_sweep`'s `split_seams`), leaving the mesh open along the cut.  Authored seams \
             such as UV cuts survive either way."
          ),
          arg("tag", "str | nil").default(|| Value::Nil).doc(
            "Name of a scalar vertex attribute to write, recording which operand each part of the \
             result came from: its position in `meshes`.  An existing attribute of that name is \
             overwritten; for nested booleans use a different name per level, or assign your own \
             ids with `set_attr` beforehand and leave this off.  Vertices welded on the cut curve \
             hold one value for every operand meeting there (see `tag_cut`), and the faces \
             touching the cut ramp towards it; pass `split_seams=true` for exact per-side values.  \
             Read it with `split_by_field(|p, n, {src}| 0.5 - src)`, or as a texture stack's \
             `stackIndexAttr` (which wants [0, 1]: remap with `set_attr` when there are more than \
             two operands)."
          ),
          arg("tag_cut", "str")
            .default(|| Value::String("blend".to_owned()))
            .doc(
              "What `tag` holds on the welded cut curve.\n\n- `\"blend\"` (default): the average \
               of the operands meeting there, so the cut between operands `i` and `j` sits at \
               exactly `(i + j) / 2`: `split_by_field` at that value cuts exactly along it.  Both \
               sides ramp.\n- `\"min\"`: the lowest index wins.  The earlier operand's faces stay \
               exactly at its index right up to the cut and only the later operand's faces ramp, \
               e.g. a wall that stays clean while the tag fades in over the first ring of \
               triangles inside a carved pit.\n- `\"max\"`: the highest index wins; the \
               reverse.\n\nThe choice stays with the attribute, so later booleans on the result \
               weld it the same way."
            ),
        ]
      ),
      sig(
        "sdf2d",
        "Difference of two fields: `a` with `b` cut out of it. Same as `a - b`, or `smax(a, -b, \
         smooth, kind)` when `smooth > 0`. The result stays an `sdf2d`.",
        args![
          arg("a", "sdf2d"),
          arg("b", "sdf2d"),
          arg("smooth", "num")
            .default(|| Value::Float(0.))
            .doc("Fillet width where the outlines meet, as in `smax`; 0 keeps the corners sharp."),
          arg("kind", "str")
            .default(|| Value::String("quad".to_owned()))
            .doc("Blend profile when `smooth > 0`; see `smin`."),
        ]
      ),
      sig(
        "path",
        "Difference of two 2D paths; identical to `path_difference(a, b)`.",
        args![
          arg("a", "path"),
          arg("b", "path"),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for the inputs: evenodd, nonzero, positive, negative (or numeric enum \
               0-3)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc(
              "Max turning angle (degrees) per segment when flattening curves; defaults to the \
               ambient curve angle."
            ),
          arg("sample_count", "int")
            .default(|| Value::Int(64))
            .doc("Initial probe density for lazy paths."),
          arg("engine", "str | nil")
            .default(|| Value::Nil)
            .doc("Boolean engine override; see `path_difference`."),
        ]
      ),
      sig(
        "path",
        "Difference of a sequence of 2D paths; identical to `path_difference(paths)`. The plain \
         `difference(sequence)` form also accepts paths or fields and picks the operation from \
         the items; this signature is the one reached when a path option is passed.",
        args![
          arg("paths", "seq<path>").doc("Sequence of paths, combined left to right."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for the inputs: evenodd, nonzero, positive, negative (or numeric enum \
               0-3)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc(
              "Max turning angle (degrees) per segment when flattening curves; defaults to the \
               ambient curve angle."
            ),
          arg("sample_count", "int")
            .default(|| Value::Int(64))
            .doc("Initial probe density for lazy paths."),
          arg("engine", "str | nil")
            .default(|| Value::Nil)
            .doc("Boolean engine override; see `path_difference`."),
        ]
      ),
    ]),
  def("intersect")
    .imp(builtin_fn!(intersect, |c| {
      boolean_builtin(
        c.def_ix,
        c.arg_refs,
        c.args,
        c.kwargs,
        c.ctx,
        MeshBooleanOp::Intersection,
      )
    }))
    .examples(&[ex(25)])
    .sigs(sigs![
      sig(
        "mesh",
        "Returns the boolean intersection of two meshes (`a & b`)",
        args![
          arg("a", "mesh"),
          arg("b", "mesh"),
          arg("split_seams", "bool")
            .default(|| Value::Bool(false))
            .doc(
            "When the operands carry per-vertex attributes, the cut curve is an attribute seam.  \
             By default its vertices are welded, blending both sides' values, so the output stays \
             2-manifold.  `true` keeps each side's values on duplicate vertices instead (like \
             `rail_sweep`'s `split_seams`), leaving the mesh open along the cut.  Authored seams \
             such as UV cuts survive either way."
          ),
          arg("tag", "str | nil").default(|| Value::Nil).doc(
            "Name of a scalar vertex attribute to write, recording which operand each part of the \
             result came from: 0 for `a`, 1 for `b`.  An existing attribute of that name is \
             overwritten; for nested booleans use a different name per level, or assign your own \
             ids with `set_attr` beforehand and leave this off.  Vertices welded on the cut curve \
             hold one value for every operand meeting there (see `tag_cut`), and the faces \
             touching the cut ramp towards it; pass `split_seams=true` for exact per-side values.  \
             Read it with `split_by_field(|p, n, {src}| 0.5 - src)`, or as a texture stack's \
             `stackIndexAttr` (which wants [0, 1]: remap with `set_attr` when there are more than \
             two operands)."
          ),
          arg("tag_cut", "str")
            .default(|| Value::String("blend".to_owned()))
            .doc(
              "What `tag` holds on the welded cut curve.\n\n- `\"blend\"` (default): the average \
               of the operands meeting there, so the cut between operands `i` and `j` sits at \
               exactly `(i + j) / 2`: `split_by_field` at that value cuts exactly along it.  Both \
               sides ramp.\n- `\"min\"`: the lowest index wins.  The earlier operand's faces stay \
               exactly at its index right up to the cut and only the later operand's faces ramp, \
               e.g. a wall that stays clean while the tag fades in over the first ring of \
               triangles inside a carved pit.\n- `\"max\"`: the highest index wins; the \
               reverse.\n\nThe choice stays with the attribute, so later booleans on the result \
               weld it the same way."
            ),
        ]
      ),
      sig(
        "T",
        "Returns the boolean intersection of a sequence of meshes (`meshes[0] & meshes[1] & ...`)",
        args![
          arg("meshes", "seq<T: mesh | path | sdf2d>").doc(
            "Sequence of meshes, combined left to right. A sequence of paths or of `sdf2d` fields \
             is accepted too and gives the matching 2D operation."
          ),
          arg("split_seams", "bool")
            .default(|| Value::Bool(false))
            .doc(
            "When the operands carry per-vertex attributes, the cut curve is an attribute seam.  \
             By default its vertices are welded, blending both sides' values, so the output stays \
             2-manifold.  `true` keeps each side's values on duplicate vertices instead (like \
             `rail_sweep`'s `split_seams`), leaving the mesh open along the cut.  Authored seams \
             such as UV cuts survive either way."
          ),
          arg("tag", "str | nil").default(|| Value::Nil).doc(
            "Name of a scalar vertex attribute to write, recording which operand each part of the \
             result came from: its position in `meshes`.  An existing attribute of that name is \
             overwritten; for nested booleans use a different name per level, or assign your own \
             ids with `set_attr` beforehand and leave this off.  Vertices welded on the cut curve \
             hold one value for every operand meeting there (see `tag_cut`), and the faces \
             touching the cut ramp towards it; pass `split_seams=true` for exact per-side values.  \
             Read it with `split_by_field(|p, n, {src}| 0.5 - src)`, or as a texture stack's \
             `stackIndexAttr` (which wants [0, 1]: remap with `set_attr` when there are more than \
             two operands)."
          ),
          arg("tag_cut", "str")
            .default(|| Value::String("blend".to_owned()))
            .doc(
              "What `tag` holds on the welded cut curve.\n\n- `\"blend\"` (default): the average \
               of the operands meeting there, so the cut between operands `i` and `j` sits at \
               exactly `(i + j) / 2`: `split_by_field` at that value cuts exactly along it.  Both \
               sides ramp.\n- `\"min\"`: the lowest index wins.  The earlier operand's faces stay \
               exactly at its index right up to the cut and only the later operand's faces ramp, \
               e.g. a wall that stays clean while the tag fades in over the first ring of \
               triangles inside a carved pit.\n- `\"max\"`: the highest index wins; the \
               reverse.\n\nThe choice stays with the attribute, so later booleans on the result \
               weld it the same way."
            ),
        ]
      ),
      sig(
        "sdf2d",
        "Intersection of two fields: inside only where both are. Same as `max(a, b)`, or `smax(a, \
         b, smooth, kind)` when `smooth > 0`. The result stays an `sdf2d`.",
        args![
          arg("a", "sdf2d"),
          arg("b", "sdf2d"),
          arg("smooth", "num")
            .default(|| Value::Float(0.))
            .doc("Fillet width where the outlines meet, as in `smax`; 0 keeps the corners sharp."),
          arg("kind", "str")
            .default(|| Value::String("quad".to_owned()))
            .doc("Blend profile when `smooth > 0`; see `smin`."),
        ]
      ),
      sig(
        "path",
        "Intersection of two 2D paths; identical to `path_intersect(a, b)`.",
        args![
          arg("a", "path"),
          arg("b", "path"),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for the inputs: evenodd, nonzero, positive, negative (or numeric enum \
               0-3)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc(
              "Max turning angle (degrees) per segment when flattening curves; defaults to the \
               ambient curve angle."
            ),
          arg("sample_count", "int")
            .default(|| Value::Int(64))
            .doc("Initial probe density for lazy paths."),
          arg("engine", "str | nil")
            .default(|| Value::Nil)
            .doc("Boolean engine override; see `path_intersect`."),
        ]
      ),
      sig(
        "path",
        "Intersection of a sequence of 2D paths; identical to `path_intersect(paths)`. The plain \
         `intersect(sequence)` form also accepts paths or fields and picks the operation from the \
         items; this signature is the one reached when a path option is passed.",
        args![
          arg("paths", "seq<path>").doc("Sequence of paths, combined left to right."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for the inputs: evenodd, nonzero, positive, negative (or numeric enum \
               0-3)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc(
              "Max turning angle (degrees) per segment when flattening curves; defaults to the \
               ambient curve angle."
            ),
          arg("sample_count", "int")
            .default(|| Value::Int(64))
            .doc("Initial probe density for lazy paths."),
          arg("engine", "str | nil")
            .default(|| Value::Nil)
            .doc("Boolean engine override; see `path_intersect`."),
        ]
      ),
    ]),
  def("point_distribute")
    .imp(imp!(point_distribute_impl(def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(28)])
    .sigs(sigs![sig(
      "seq<R>",
      "Distributes a specified number of points uniformly across the surface of a mesh returned \
       as a sequence.  If `cb` is Nil or not provided, a sequence of vec3 positions will be \
       returned.  If `cb` is provided, the sequence will consist of the return values from \
       calling `cb(pos, normal)` for each sampled point.\n\nThis is lazy; the points will not be \
       generated until the sequence is consumed.",
      args![
        arg("count", "int | nil").doc(
          "The number of points to distribute across the mesh.  If `nil`, returns an infinite \
           sequence."
        ),
        arg("mesh", "mesh"),
        arg("seed", "int").default(|| Value::Int(0)),
        arg("cb", "<|pos: vec3, normal: vec3|: R> | nil")
          .cb(&[
            "Position of the generated point on the surface",
            "Surface normal at that point"
          ])
          .default(|| Value::Nil)
          .doc(
            "Optional callable with signature `|point: vec3, normal: vec3|: any`.  If provided, \
             this function will be called for each generated point and normal and whatever it \
             returns will be included in the output sequence instead of the point."
          ),
        arg("world_space", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "If true, points and normals will be returned in world space.  If false, they will be \
             returned in the local space of the mesh."
          ),
      ]
    ),]),
  def("convex_hull")
    .imp(imp!(convex_hull_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(23)])
    .sigs(sigs![
      sig(
        "mesh",
        "Computes the convex hull of a sequence of points, returning a mesh representing the \
         convex hull",
        args![arg("points", "seq<vec3>"),]
      ),
      sig(
        "mesh",
        "Computes the convex hull of a mesh, returning a mesh representing the convex \
         hull.\n\nThis will apply all transforms on the mesh, and the returned mesh will have an \
         identity transform.",
        args![arg("mesh", "mesh"),]
      ),
    ]),
  def("warp")
    .imp(imp!(displace::warp_impl(ctx, arg_refs, args, kwargs)))
    .examples(&[ex(24)])
    .sigs(sigs![sig(
      "mesh",
      "Applies a warp function to each vertex of the mesh, returning a new mesh with each vertex \
       transformed by `fn`.  With `refine`, faces are subdivided wherever the warp bends them, so \
       a coarse mesh can take a detailed warp.",
      args![
        arg("fn", "|pos: vec3, normal: vec3|: vec3")
          .cb(&["Position of the vertex", "Normal of the vertex"])
          .doc(
            "Callable with signature `|pos: vec3, normal: vec3|: vec3`.  Given the position and \
             normal of each vertex in the mesh, returns a new position for that vertex in the \
             output mesh.  An optional trailing parameter must be a destructured attribute bag \
             naming the per-vertex data to read, e.g. `|pos, normal, {uv, color, ix}|`: any \
             attribute on the mesh (see `set_attr`), plus `ix` (vertex index in `verts` order), \
             `pos`, and `normal`.  Only the named keys are read, so omitting the bag costs \
             nothing; likewise normals are only computed when the body references `normal`.  \
             Without `refine`, the body is auto-vectorized under the same rules as `set_attr`."
          ),
        arg("mesh", "mesh"),
        arg("refine", "num | nil").default(|| Value::Nil).doc(
          "Position tolerance (world units) for adaptive tessellation.  `fn` is also evaluated at \
           edge midpoints, quarter points and face centroids; wherever a warped probe lands \
           further than this from where the flat triangle would put it, the face is bisected \
           first.  Requires a `pos`/`normal`-only callback."
        ),
        arg("min_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges shorter than this (world units) are never split; defaults to 1% \
           of the mesh's bounding diagonal.  This is the floor on feature size: a step or crease \
           in the field is chased down to triangles this small."
        ),
        arg("max_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges longer than this (world units) are always split first.  Probes \
           only see the field at edge midpoints, quarter points and centroids, so set this to \
           about the field's feature size on coarse meshes."
        ),
      ]
    ),]),
  def("tessellate")
    .imp(imp!(tessellate_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["subdivide", "tess"])
    .sigs(sigs![sig(
      "mesh",
      "Tessellates a mesh, splitting edges to achieve a target edge length.",
      args![arg("target_edge_length", "num"), arg("mesh", "mesh"),]
    ),]),
  def("subdivide_by_plane")
    .imp(imp!(subdivide_by_plane_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "mesh",
        "Subdivides a mesh by a plane, splitting all edges and faces that intersect the plane.",
        args![
          arg("plane_normal", "vec3").doc("Normal vector of the plane to cut the mesh with"),
          arg("plane_offset", "num")
            .doc("Offset of the plane from the origin along the plane normal"),
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "mesh",
        "Subdivides a mesh by a sequence of planes, splitting all edges and faces that intersect \
         any of the planes.  This is more efficient than repeatedly subdividing by a single plane \
         multiple times.",
        args![
          arg("plane_normals", "seq<vec3>")
            .doc("Sequence of normal vectors of the planes to cut the mesh with"),
          arg("plane_offsets", "seq<num>")
            .doc("Sequence of offsets of the planes from the origin along the plane normals"),
          arg("mesh", "mesh"),
        ]
      ),
    ]),
  def("subdivide_by_line")
    .imp(imp!(subdivide_by_line_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["skewer"])
    .sigs(sigs![sig(
      "mesh",
      "Skewers a mesh with an infinite line.  Triangles whose interiors are intersected by the \
       line are split into three fan triangles around the hit point.  Hits coincident with an \
       edge split the edge (and both adjacent triangles).  Hits coincident with a vertex are \
       no-ops.  Aliased as `skewer`.",
      args![
        arg("line_origin", "vec3").doc("A point on the line that skewers the mesh"),
        arg("line_dir", "vec3").doc(
          "Direction of the line.  Need not be unit-length; it will be normalized internally."
        ),
        arg("mesh", "mesh"),
        arg("eps", "num").default(|| Value::Float(1e-4)).doc(
          "World-space tolerance for snapping the hit point to a nearby vertex or edge.  Larger \
           values make the skewer more forgiving of near-coincident geometry; smaller values snap \
           less aggressively."
        ),
      ]
    ),]),
  def("split_by_plane")
    .imp(imp!(split_by_plane_impl(def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(29)])
    .sigs(sigs![sig(
      "seq<mesh>",
      "Splits a mesh by a plane, returning a sequence containing two meshes: the part in front of \
       the plane and the part behind the plane.\n\nThis will apply all transforms on the mesh, \
       and the returned meshes will have an identity transform.",
      args![
        arg("plane_normal", "vec3").doc("Normal vector of the plane to cut the mesh with"),
        arg("plane_offset", "num")
          .doc("Offset of the plane from the origin along the plane normal"),
        arg("mesh", "mesh"),
      ]
    ),]),
  def("connected_components")
    .imp(imp!(connected_components_impl(
      def_ix, arg_refs, args, kwargs
    )))
    .examples(&[ex(51)])
    .sigs(sigs![sig(
      "seq<mesh>",
      "Splits a mesh into its connected components, returning a sequence of meshes where each \
       mesh is a connected component of the input mesh.  The sequence of connected components is \
       sorted by vertex count from highest to lowest.\n\nThis is NOT lazy; the connected \
       components are computed at the time this function is called.",
      args![arg("mesh", "mesh"),]
    ),]),
  def("intersects")
    .imp(imp!(intersects_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "bool",
      "Returns true if any triangle of `a` intersects one of `b`.  Surfaces only: a mesh fully \
       inside another doesn't count, and neither does contact at a single point.",
      args![arg("a", "mesh"), arg("b", "mesh"),]
    ),]),
  def("aabb")
    .imp(imp!(aabb_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<vec3>",
      "Returns the axis-aligned bounding box of `mesh` as a 2-element sequence `[mins, maxs]` of \
       Vec3 corners, in world space (after the mesh's transform is applied). Errors if the mesh \
       is empty.",
      args![arg("mesh", "mesh").doc("The mesh to compute the axis-aligned bounding box of."),]
    ),]),
  def("is_self_intersecting")
    .imp(imp!(is_self_intersecting_impl(
      def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "nil | map",
      "Checks if a mesh has any self-intersecting triangles.  Returns `nil` if no \
       self-intersections are found.  If a self-intersection is found, returns a map with keys: \
       `tri0` and `tri1` (sequences of 3 Vec3 vertices for each intersecting triangle), `point` \
       (a Vec3 on the intersection), and `type` (\"segment\" or \"coplanar\").",
      args![arg("mesh", "mesh").doc("The mesh to check for self-intersections"),]
    ),]),
  def("intersects_ray")
    .imp(imp!(intersects_ray_impl(def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(36)])
    .sigs(sigs![sig(
      "bool",
      "Casts a ray from `ray_origin` in `ray_direction` and checks if it intersects `mesh` within \
       `max_distance` (or any distance if `max_distance` is `nil`)",
      args![
        arg("ray_origin", "vec3"),
        arg("ray_direction", "vec3"),
        arg("mesh", "mesh"),
        arg("max_distance", "float | nil")
          .default(|| Value::Nil)
          .doc(
            "Max distance to check for intersection (`nil` considers intersections at any \
             distance), measured in multiples of `ray_direction` (world distance for a unit \
             vector).  If the intersection occurs at a distance greater than this, `false` will \
             be returned."
          ),
      ]
    ),]),
  def("extrude_pipe")
    .imp(imp!(extrude_pipe_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(8), ex(41)])
    .sigs(sigs![sig(
      "mesh",
      "Extrudes a pipe along a sequence of points.  The radius can be constant or vary along the \
       path using a callable.",
      args![
          arg("radius", "num | <|ix: int, pos: vec3|: <num | seq<num>>>")
            .cb(&[
              "Index of the point along the path",
              "Position of that point"
            ])
            .doc(
              "Radius of the pipe or a callable with signature `|point_ix: int, path_point: \
               vec3|: float | seq` that returns the radius at each point along the path.  If a \
               sequence is returned by the callback, its length must match the resolution and it \
               should contain the distance of each point along the ring from the pipe's center."
            ),
          arg("resolution", "int")
            .default(|| Value::Int(8))
            .doc("Number of segments to use for the pipe's circular cross-section"),
          arg("path", "seq<vec3>").doc(
            "Sequence of Vec3 points defining the path of the pipe.  Often the output of a \
             function like `bezier3d`."
          ),
          arg("close_ends", "bool")
            .default(|| Value::Bool(true))
            .doc("Whether to close the ends of the pipe with triangle fans"),
          arg("connect_ends", "bool")
            .default(|| Value::Bool(false))
            .doc(
              "Whether the pipe should be a closed loop, connecting the last point back to the \
               first.  If true, the first and last points of the path will be connected with \
               triangles."
            ),
          arg("twist", "num | <|ix: int, pos: vec3|: num>")
            .cb(&[
              "Index of the point along the path",
              "Position of that point"
            ])
            .default(|| Value::Float(0.))
            .doc(
              "Twist angle in radians to apply along the path, or a callable with signature \
               `|point_ix: int, path_point: vec3|: float` that returns the twist angle at each \
               point along the path.  A value of 0 means no twist."
            ),
          arg("adaptive_path_sampling", "bool")
            .default(|| Value::Bool(false))
            .doc(
              "When true (default), uses curvature-aware adaptive sampling to distribute path \
               points. Concentrates vertices in high-curvature regions of the path, improving \
               mesh quality at bends while using fewer vertices on straight sections. Set to \
               false to use the input points directly without resampling. Note: automatically \
               disabled when a dynamic twist callable is provided, as twist complicates the \
               geometry in ways the adaptive sampler cannot account for."
            ),
        ]
    ),]),
  def("rail_sweep")
    .imp(builtin_fn!(rail_sweep, |c| {
      crate::mesh_ops::rail_sweep::rail_sweep_impl(c.ctx, c.def_ix, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "mesh",
      "Sweeps a profile along a spine to produce a mesh.  Profile points are connected in \
       increasing `v` order; for outward-facing normals, the profile winding should be \
       counter-clockwise when viewed along the local tangent.",
      args![
        arg("spine_resolution", "int").doc("Number of samples to take along the spine"),
        arg("ring_resolution", "int | seq<int>").doc(
          "Number of samples to take around each profile ring. For a multi-subpath profile \
           (holed/disjoint), each subpath gets this full count (they are not split). Pass a \
           sequence of ints to set a per-subpath count instead (in sampler subpath order); its \
           length must match the number of subpaths."
        ),
        arg("spine", "<|u: float|: vec3> | seq<vec3>")
          .cb(&["Position along the spine, from 0 at its start to 1 at its end"])
          .doc(
            "Spine definition as a callable with signature `|u: float|: vec3` or a sequence of \
             Vec3 points.  When a sequence is provided, the default behavior is to use the points \
             as-is (requiring `spine_resolution` to match the sequence length); pass an explicit \
             `spine_sampling_scheme` such as \"uniform\" or \"chebyshev\" to resample the \
             polyline."
          ),
        arg(
          "profile",
          "<|u: float, v: float, u_ix: int, v_ix: int, spine_center: vec3|: vec2> | path | nil"
        )
        .cb(&[
          "Position along the spine, in [0, 1]",
          "Position around the profile ring, in [0, 1]",
          "Index of the ring along the spine",
          "Index of the point within its ring",
          "Center of the ring: the spine's position at `u`"
        ])
        .default(|| Value::Nil)
        .doc(
          "Callable with signature `|u: float, v: float, u_ix: int, v_ix: int, spine_center: \
           vec3|: vec2` that returns the local (x, y) offset for each point in the ring. Optional \
           when `dynamic_profile` is provided."
        ),
        arg("frame_mode", "str | vec3")
          .default(|| Value::String("rmf".to_owned()))
          .doc(
            "Frame mode for the sweep.  Use \"rmf\" (default) for rotation-minimizing frames, or \
             provide a Vec3 up direction for fixed-up framing."
          ),
        arg("twist", "num | <|point_ix: int, spine_center: vec3|: num>")
          .cb(&[
            "Index of the ring along the spine",
            "Center of that ring: the spine's position there"
          ])
          .default(|| Value::Float(0.))
          .doc(
            "Twist angle in radians to apply per ring, or a callable with signature `|point_ix: \
             int, spine_center: vec3|: float`."
          ),
        arg("closed", "bool")
          .default(|| Value::Bool(false))
          .doc("Whether to connect the last ring back to the first."),
        arg("capped", "bool").default(|| Value::Bool(true)).doc(
          "Whether to cap the start and end rings with triangulated faces.  Ignored when `closed` \
           is true.  For an open (non-closed) profile there is no closed boundary ring to cap: an \
           explicit `capped=true` errors, while the default is silently treated as uncapped.  For \
           holed/disjoint (multi-subpath) profiles, caps are triangulated per nesting group \
           (outer + its holes) and are only available in wasm builds."
        ),
        arg("profile_samplers", "fn | path | seq<path | fn> | nil")
          .default(|| Value::Nil)
          .doc(
            "Optional path or sequence of paths whose critical points (corners and segment joins) \
             are added to the profile's `v` sampling, so a callable `profile` built from those \
             paths keeps their sharp features."
          ),
        arg(
          "dynamic_profile",
          "<|u: float, u_ix: int, spine_center: vec3|: <path | sdf2d | fn | map>> | nil"
        )
        .cb(&[
          "Position along the spine, in [0, 1]",
          "Index of the ring along the spine",
          "Center of that ring: the spine's position there"
        ])
        .default(|| Value::Nil)
        .doc(
          "Alternative to `profile` (mutually exclusive). Callable with signature `|u: float, \
           u_ix: int|: path | { sampler: |v|: vec2, path_samplers: path | Seq<path>, sharp: bool, \
           adaptive: bool, closed: bool }`. Returns either a path directly (critical points and \
           subpath topology extracted automatically if it's a PathTracerCallable) or a map with a \
           sampler plus optional keys: `path_samplers` (trace_paths for critical points), `sharp` \
           (mark ring edges as sharp), `adaptive` (override global adaptive_profile_sampling for \
           this ring), `closed` (for a black-box sampler, whether the profile ring wraps closed — \
           default true; an open profile sweeps into a sheet with boundary; not valid for \
           multi-subpaths, whose per-subpath openness comes from their own topology). \
           Multi-subpath profiles (disjoint loops, or nested opposite-winding loops for a hollow \
           tube) require a real path and a topology (count/closedness/winding/nesting) that stays \
           constant along the spine. More efficient than `profile` for dynamic profiles as it's \
           called once per ring instead of per vertex. Cannot be used together with \
           `profile_samplers`.\n\nAn `sdf2d` (returned bare or as the map's `sampler`) is \
           outlined like `sdf_to_path` but only as finely as `ring_resolution` needs, with every \
           sample then placed exactly on the field's zero set. Its corners become critical \
           points, and each ring's loops are matched to the previous ring's and start where they \
           line up best with it (as `align_start` would), so prefer it over piping through \
           `sdf_to_path`."
        ),
        arg("fku_stitching", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "When true (default), uses the Fuchs/Kedem/Uselton (FKU) dynamic programming \
             algorithm to find optimal triangulation between adjacent rings. FKU minimizes total \
             edge length, producing better triangle quality when ring vertex counts differ or \
             when vertices drift between rings. When false, uses simple quad-based stitching for \
             predictable topology and uniform wireframe appearance."
          ),
        arg(
          "spine_sampling_scheme",
          "str | seq<num> | <|ix: int|: num> | map | nil"
        )
        .default(|| Value::Nil)
        .doc(
          "Controls how sample points are distributed along the spine. When unset (the default), \
           sequence spines are used as-is (requires `spine_resolution` to match the sequence \
           length) and callable spines fall back to \"uniform\". String options: \
           \"passthrough\"/\"as_is\"/\"raw\" - use sequence points as-is (sequence input only); \
           \"uniform\" - evenly spaced samples; \"chebyshev\"/\"cos\"/\"cosine\" - Chebyshev node \
           spacing (denser near endpoints); \"superellipse\"/\"bevel\" - superellipse-adapted \
           spacing with default exponent 5; \"adaptive\" - curvature-aware sampling that \
           concentrates vertices in high-curvature regions of the spine. Map options: { type: \
           \"uniform\" }, { type: \"chebyshev\" }, { type: \"superellipse\", exponent: N } - \
           superellipse-adapted spacing where higher exponent concentrates samples more at \
           endpoints (exponent=2 is similar to chebyshev, exponent>2 is progressively sharper), { \
           type: \"adaptive\" } - adaptive curvature-based sampling. Also accepts: a sequence of \
           floats - explicit t values in [0, 1] (length must match spine_resolution); a callable \
           `|i: int|: float` - returns t value for each sample index. The t values are used both \
           for sampling the spine/rail and as the `u` parameter passed to the profile function."
        ),
        arg("adaptive_profile_sampling", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "When true (default), uses curvature-aware adaptive sampling for profile rings. \
             Concentrates vertices in high-curvature regions of the profile curve, often \
             achieving equivalent visual quality with significantly fewer vertices. Only applies \
             when using `dynamic_profile`. Can be overridden per-ring by returning `{ sampler: \
             ..., adaptive: true/false }` from the dynamic_profile callable. Set to false to use \
             uniform sampling."
          ),
        arg("split_seams", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When true, splits vertices at the profile UV seam (so textures wrap seamlessly, V: \
             0→1) and duplicates cap rings (so caps get planar UVs + an in-plane tangent + a \
             sharp cap edge). Because this duplicates coincident vertices, the result is NO \
             LONGER watertight 2-manifold; intended for final render meshes, not as input to \
             CSG/boolean ops. Default false: shared vertices and watertight topology, at the cost \
             of one smeared seam column, caps that inherit the body's swept UV/tangent, and on a \
             closed spine one smeared seam row where the last ring joins the first."
          ),
        arg("cap_uv_scale", "vec2")
          .default(|| Value::Vec2(Vec2::new(1., 1.)))
          .doc(
            "Extra per-axis multiplier on the planar cap UVs when `split_seams` is set. Caps are \
             baked to match the swept walls' texel density automatically: U in world units (like \
             the body's arc-length U) and V normalized by the cap's mean loop perimeter (like the \
             body's per-loop [0,1] V), so the same material `uvScale` reads consistently across \
             the seam and holed caps land between the outer/inner wall density. This multiplier \
             layers on top for manual tweaks; default (1, 1) keeps the matched density. No effect \
             without `split_seams` (unsplit caps inherit the body's swept UV)."
          ),
        arg("crease_angle_threshold_deg", "num | nil")
          .default(|| Value::Nil)
          .doc(
            "Experimental strength-aware profile sampling and FKU stitching. nil (default) \
             preserves legacy critical-point handling. A number from 0 to 180 enables automatic \
             turning-angle measurements at the existing profile guides after \
             interpolation/transforms. Guides below this angle in degrees no longer reserve \
             samples; endpoints and unmeasurable guides are retained. FKU's critical-pair \
             attraction fades smoothly from zero at a flat guide to its existing full strength at \
             15 degrees, limited by the weaker endpoint. Use 0 to test weighting without dropping \
             guides, or try 1 to ignore almost-flat guides. This measures profile turns, not 3D \
             dihedrals, and does not guarantee crease connections."
          ),
      ]
    ),]),
  def("parametric_surface")
    .imp(builtin_fn!(parametric_surface, |c| {
      crate::mesh_ops::parametric_surface::parametric_surface_impl(
        c.ctx, c.def_ix, c.arg_refs, c.args, c.kwargs,
      )
    }))
    .examples(&[ex(82)])
    .sigs(sigs![sig(
      "mesh",
      "Generates a mesh from a parametric function over a 2D domain. Handles topological wrapping \
       via the closed flags and automatically welds coincident vertices at boundary poles to \
       maintain manifold topology. By default, normals point outward when V increases \
       counter-clockwise (looking down +Y); use flip_normals=true to reverse.",
      args![
        arg("u_res", "int").doc("Number of segments along the U axis"),
        arg("v_res", "int").doc("Number of segments along the V axis"),
        arg("u_closed", "bool").default(|| Value::Bool(false)).doc(
          "If true, connects the U-end back to U-start (creates cylindrical topology along U)"
        ),
        arg("v_closed", "bool").default(|| Value::Bool(false)).doc(
          "If true, connects the V-end back to V-start (creates cylindrical topology along V)"
        ),
        arg("flip_normals", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "If true, reverses triangle winding to flip normal direction. By default, normals \
             follow the cross product of U and V tangents."
          ),
        arg("generator", "|u: float, v: float|: vec3")
          .cb(&[
            "First surface coordinate, in [0, 1]",
            "Second surface coordinate, in [0, 1]"
          ])
          .doc(
            "A function `|u: num, v: num| -> vec3` that returns the 3D position for each (u, v) \
             coordinate in [0, 1]"
          ),
        arg("fku_stitching", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "When true (default), uses the Fuchs/Kedem/Uselton (FKU) dynamic programming \
             algorithm to find optimal triangulation between adjacent rows. FKU minimizes total \
             edge length, avoiding sharp angles and long edges when vertex positions drift \
             between rows. When false, uses simple quad-based stitching for predictable topology \
             and uniform wireframe appearance."
          ),
        arg("adaptive_u_sampling", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When true, uses curvature-aware adaptive sampling along the U axis. Concentrates \
             rows in high-curvature U regions of the surface. Disabled by default since \
             parametric_surface is very general-purpose and adaptive sampling may not always be \
             appropriate."
          ),
        arg("adaptive_v_sampling", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When true, uses curvature-aware adaptive sampling along the V axis within each row. \
             Concentrates vertices in high-curvature V regions. Works well with FKU stitching \
             which can handle rows with non-uniform vertex distributions. Disabled by default \
             since parametric_surface is very general-purpose and adaptive sampling may not \
             always be appropriate."
          ),
        arg("capped", "bool").default(|| Value::Bool(false)).doc(
          "When true, triangulates the open ends of a tube-like surface (exactly one of \
           `u_closed`/`v_closed` is true).  Each end-ring is projected to its best-fit plane (via \
           Newell's normal oriented along the axis) and triangulated with CGAL's constrained \
           Delaunay triangulation (the same machinery rail_sweep uses), and it handles \
           concave/non-convex ring shapes correctly.  Rings that aren't co-planar are projected \
           as a best effort.  Cap winding follows `flip_normals` so the caps match the surface's \
           facing direction.  No-op when both axes are closed (torus) or neither is (sheet)."
        ),
      ]
    ),]),
  def("extrude")
    .imp(imp!(extrude_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Extrudes a mesh in the direction of `up` by displacing each vertex along that direction.  \
       This is designed to be used with 2D meshes; using it on meshes with volume or thickness \
       will probably not work.",
      args![
        arg("up", "vec3 | <|pos: vec3|: vec3>")
          .cb(&["Position of the vertex being extruded"])
          .doc(
            "Direction to extrude the mesh.  Each vertex will be displaced by this amount.  If a \
             callable is provided, it should have signature `|vertex_pos: vec3|: vec3` and return \
             the displacement for each vertex.  An optional second parameter must be a \
             destructured attribute bag, e.g. `|pos, {uv, ix}|`; see `warp`."
          ),
        arg("mesh", "mesh"),
      ]
    ),]),
  def("extrude_along_normals")
    .imp(imp!(extrude_along_normals_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "mesh",
      "Extrudes a 2D mesh into a shell along its per-vertex normals.  Normals are computed per \
       connected component as the area-weighted average of adjacent face normals.\n\nUseful for \
       adding thickness to a surface that follows a curve through space, e.g. a mesh draped over \
       a curved surface via `warp`, where a single global `up` direction won't follow the surface \
       curvature.\n\nLike `extrude`, designed for 2D (single-layer) meshes: the input is \
       duplicated, displaced, the original is flipped to face the other way, and boundary edges \
       are stitched into side walls to produce a closed 2-manifold shell.\n\nFails to produce a \
       clean shell when the offset distance exceeds the local radius of curvature on concave \
       regions; adjacent normals converge past their starting positions and the duplicated layer \
       self-intersects.  For mild undulation this is a non-issue.",
      args![
        arg("distance", "num | <|pos: vec3|: num>")
          .cb(&["Position of the vertex being extruded"])
          .doc(
            "Distance to extrude each vertex along its computed normal.  If a callable is \
             provided, it should have signature `|vertex_pos: vec3|: num` and return the \
             per-vertex distance.  An optional second parameter must be a destructured attribute \
             bag, e.g. `|pos, {uv, ix}|`; see `warp`."
          ),
        arg("mesh", "mesh"),
      ]
    ),]),
  def("extrude_path")
    .imp(imp!(extrude_path_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Sweeps a path along an `up` vector to produce a triangle-strip surface mesh.  Each point \
       along the path is duplicated at `+up` to form the top edge of the strip.\n\nMultiple \
       subpaths (from path inputs) are extruded independently; closed subpaths wrap into a \
       seamless loop.",
      args![
        arg("path", "path | seq<vec2 | vec3>").doc(
          "Either:\n - A path, sampled adaptively per `curve_angle_degrees` and optionally capped \
           by `sample_count` (including lazy paths).  Returned 2D points are embedded in the XZ \
           plane (`vec2(x, y)` → `vec3(x, 0, y)`).\n - A `Seq<Vec2 | Vec3>` of pre-discretized \
           points used as-is (no resampling).  `Vec2` points are embedded in the XZ plane; `Vec3` \
           points are used directly, which lets you extrude a polyline that already lives in 3D \
           space.  Errors if the sequence has fewer than 2 points or contains any other element \
           type."
        ),
        arg("up", "vec3").doc(
          "Direction to sweep the path along.  Each point in the path is duplicated at `+up` to \
           form the top of the strip."
        ),
        arg("flipped", "bool").default(|| Value::Bool(false)).doc(
          "If true, reverses the winding order of the generated triangles, flipping the strip's \
           facing direction."
        ),
        arg("curve_angle_degrees", "num")
          .default(|| Value::Nil)
          .doc(
            "Max turning angle (degrees) per segment when discretizing curves in a path input, \
             including lazy paths."
          ),
        arg("sample_count", "int | nil").default(|| Value::Nil).doc(
          "Optional cap on total points across all subpaths after adaptive materialization, \
           including lazy paths. A cap may sacrifice the curve-angle tolerance."
        ),
      ]
    ),]),
  def("stitch_contours")
    .imp(imp!(stitch_contours_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .examples(&[ex(22)])
    .sigs(sigs![sig(
      "mesh",
      "Stitches together a sequence of contours into a single mesh.  The contours should be \
       closed loops.",
      args![
        arg("contours", "seq<seq<vec3>>").doc(
          "A `Seq<Seq<Vec3>>`, where each inner sequence contains points representing a contour \
           that will be stitched together into a mesh"
        ),
        arg("flipped", "bool").default(|| Value::Bool(false)).doc(
          "If true, the winding order of the triangles generated will be flipped - inverting the \
           inside/outside of the generated mesh."
        ),
        arg("closed", "bool").default(|| Value::Bool(true)).doc(
          "If true, the contours will be stitched together as closed loops - connecting the last \
           point to the first for each one."
        ),
        arg("cap_start", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, a triangle fan will be created to cap the first contour"),
        arg("cap_end", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, a triangle fan will be created to cap the last contour"),
        arg("cap_ends", "bool")
          .default(|| Value::Bool(false))
          .doc("shorthand for `cap_start=true, cap_end=true`"),
      ]
    ),]),
  def("trace_geodesic_path")
    .imp(imp!(trace_geodesic_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .examples(&[ex(49)])
    .sigs(sigs![sig(
      "seq<vec3>",
      "Traces a geodesic path across the surface of a mesh, following a sequence of 2D points.  \
       The mesh must be manifold.\n\nReturns a `Seq<Vec3>` of points on the surface of the mesh \
       that were visited during the walk.",
      args![
        arg("path", "seq<vec2>").doc(
          "A sequence of `Vec2` points representing movements to take across the surface of the \
           mesh relative to the current position.  For example, a sequence of `[vec2(0, 1), \
           vec2(1, 0)]` would move 1 unit up and then 1 unit right."
        ),
        arg("mesh", "mesh"),
        arg("world_space", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "If true, points will be returned in world space.  If false, they will be returned in \
             the local space of the mesh."
          ),
        arg("full_path", "bool").default(|| Value::Bool(true)).doc(
          "This controls behavior when the path crosses between faces in the mesh.  If true, \
           intermediate points will be included in the output for whenever the path hits an edge.  \
           This can result in the output sequence having more elements than the input sequence, \
           and it will ensure that all generated edges in the output path lie on the surface of \
           the mesh."
        ),
        arg("start_pos_local_space", "vec3 | nil")
          .default(|| Value::Nil)
          .doc(
            "If provided, the starting position for the path will be snapped to the surface of \
             the mesh at this position.  If `nil`, the walk will start at an arbitrary point on \
             the mesh surface."
          ),
        arg("up_dir_world_space", "vec3")
          .default(|| Value::Vec3(Vec3::new(0., 1., 0.)))
          .doc(
            "When the walk starts, it will be oriented such that the positive Y axis of the local \
             tangent space is aligned as closely as possible with this up direction at the \
             starting position.  Another way of saying this is that it lets you set what \
             direction is north when first starting the walk on the mesh's surface."
          ),
      ]
    ),]),
  def("text_to_mesh")
    .imp(imp!(text_to_mesh_impl(arg_refs, args, kwargs)))
    .examples(&[ex(69)])
    .sigs(sigs![sig(
      "mesh",
      "Generates a 2D path representing the given text string, triangulates it into a mesh, and \
       optionally extrudes it into 3D.  The generated mesh lies in the XZ plane, with Y being the \
       up direction.",
      args![
        arg("text", "str"),
        arg("font_family", "str")
          .default(|| Value::String("IBM Plex Sans".to_string()))
          .doc("Font family to use for the text.  Must exist on Google Fonts."),
        arg("font_size", "num").default(|| Value::Float(24.)),
        arg("font_weight", "num | nil | str").default(|| Value::Nil),
        arg("font_style", "str | nil").default(|| Value::Nil).doc(
          "Must be one of \"normal\", \"italic\", or \"oblique\".  If nil, defaults to \"normal\"."
        ),
        arg("letter_spacing", "num | nil").default(|| Value::Nil),
        arg("width", "num | nil").default(|| Value::Nil).doc(
          "Width of the generated mesh in world units along the X axis.  If only one of `width` \
           or `height` is provided, the other dimension will be scaled to maintain the aspect \
           ratio of the text."
        ),
        arg("height", "num | nil").default(|| Value::Nil).doc(
          "Height of the generated mesh in world units along the Z axis.  If only one of `width` \
           or `height` is provided, the other dimension will be scaled to maintain the aspect \
           ratio of the text."
        ),
        arg("depth", "num | nil").default(|| Value::Float(0.2)).doc(
          "Depth to extrude the text into a 3D mesh.  If 0 or nil, will produce a flat 2D mesh in \
           the XZ plane."
        ),
      ]
    ),]),
  def("alpha_wrap_3d")
    .imp(imp!(alpha_wrap_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .aliases(&["alpha_wrap"])
    .examples(&[ex(57)])
    .sigs(sigs![
      sig(
        "mesh",
        ALPHA_WRAP_3D_DOC_1,
        args![
          arg("mesh", "mesh"),
          arg("alpha", "num").default(|| Value::Float(1. / 30.)).doc(
            "Controls the feature size of the computed wrapping.  Smaller values will capture \
             more detail and produce more faces.\n\nThis value is relative to the bounding box of \
             the input mesh.  Values should be in the range (0, 1)."
          ),
          arg("offset", "num").default(|| Value::Float(0.03)).doc(
            "Controls the offset distance between the the input and the wrapped output mesh \
             surfaces.  Larger values will result in simpler outputs with better triangle \
             quality, potentially at the cost of sharp edges and fine details.\n\nThis value is \
             relative to the bounding box of the input mesh.  Values should be in the range (0, \
             1)."
          ),
          arg("manifold", "bool").default(|| Value::Bool(true)).doc(
            "Post-processes the wrap so it is geometrically 2-manifold as well as combinatorially \
             (no separate sheets touching at a vertex or edge).  Disable for a slightly faster \
             wrap that may contain such pinches."
          ),
          arg("seeds", "seq<vec3> | nil").default(|| Value::Nil).doc(
            "Optional sequence of Vec3 points from which the wrap starts instead of from the \
             outside.  Each seed must sit inside a cavity of the input with room for a sphere of \
             radius `alpha` around it; the result is then the wrap of that enclosed space (e.g. \
             the inside of a room) rather than of the outside."
          ),
        ]
      ),
      sig(
        "mesh",
        ALPHA_WRAP_3D_DOC_2,
        args![
          arg("points", "seq<vec3>"),
          arg("alpha", "num").default(|| Value::Float(1. / 30.)).doc(
            "Controls the feature size of the computed wrapping.  Smaller values will capture \
             more detail and produce more faces.\n\nThis value is relative to the bounding box of \
             the input points.  Values should be in the range (0, 1)."
          ),
          arg("offset", "num").default(|| Value::Float(0.03)).doc(
            "Controls the offset distance between the the input and the wrapped output mesh \
             surfaces.  Larger values will result in simpler outputs with better triangle \
             quality, potentially at the cost of sharp edges and fine details.\n\nThis value is \
             relative to the bounding box of the input points.  Values should be in the range (0, \
             1)."
          ),
          arg("manifold", "bool").default(|| Value::Bool(true)).doc(
            "Post-processes the wrap so it is geometrically 2-manifold as well as combinatorially \
             (no separate sheets touching at a vertex or edge).  Disable for a slightly faster \
             wrap that may contain such pinches."
          ),
          arg("seeds", "seq<vec3> | nil").default(|| Value::Nil).doc(
            "Optional sequence of Vec3 points from which the wrap starts instead of from the \
             outside.  Each seed must sit inside a cavity of the input with room for a sphere of \
             radius `alpha` around it; the result is then the wrap of that enclosed space (e.g. \
             the inside of a room) rather than of the outside."
          ),
        ]
      ),
    ]),
  def("compute_uvs")
    .imp(imp!(compute_uvs_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "mesh",
        "Procedurally generates UV coordinates and tangents for a mesh, returning a new mesh with \
         `uv` and `tangent` vertex attributes populated.  Conformal types \
         (auto/unwrap/disk/sphere) are backed by the BFF unwrap module; \"planar\" is a native \
         planar projection.",
        args![
          arg("mesh", "mesh"),
          arg("type", "str")
            .default(|| Value::String("auto".to_owned()))
            .doc(
              "UV generation method.\n\n- `\"auto\"` / `\"unwrap\"` / `\"disk\"` / `\"sphere\"` — \
               minimal-distortion conformal unwrap (BFF). `pre_split` (see `options`) cuts \
               creases into island boundaries first.\n- `\"planar\"` — native projection onto the \
               mesh's dominant plane.\n- `\"cylindrical\"` — U wraps the auto-detected axis \
               exactly once (seamless 0/1, meridian seam split); V is scaled by the circumference \
               so texels stay square; cap faces get a planar disk at the tube's density. Best on \
               tube-dominant meshes with a clear, mostly straight axis.\n- `\"tube\"` — the \
               bent/deformed generalization (elbows, arches, pipes) via harmonic fields: U wraps \
               the cross-section, V runs along the arc length uniformly, crease-bounded end caps \
               become planar islands. Requires closed genus-0.\n- `\"strip\"` — solver-free \
               trim-strip unwrap: the mesh is split into smooth patches at sharp edges and each \
               quad/tri strip is mapped STRAIGHT (U = arc length along the rails, V constant per \
               rail), so a patterned texture flows along a curved strip. Ring strips are cut and \
               rounded to an integer repeat count; other patches fall back to planar islands. \
               Best for hard-edged extrusions, frames, trim.\n- `\"toroidal\"` — reserved, not \
               implemented."
            ),
          arg("scale", "num").default(|| Value::Float(1.)).doc(
            "Multiplier applied to the generated UV coordinates.  Larger values tile a texture \
             more densely.  For \"cylindrical\" and \"tube\", integer values preserve the \
             seamless wrap.  Closed \"strip\" rings stay seamless at any scale (their repeat \
             count is rounded to an integer after scaling)."
          ),
          arg("n_cones", "int").default(|| Value::Int(0)).doc(
            "Number of cone singularities for the conformal unwrap.  0 lets BFF pick \
             automatically for closed surfaces.  Ignored by non-BFF types."
          ),
          arg("island_rotation", "bool")
            .default(|| Value::Bool(false))
            .doc(
              "Ignored; kept so older programs still parse.  Island orientation for BFF types is \
               controlled via `options` (`up`, `fallback`, `axis`)."
            ),
          arg("options", "map | nil").default(|| Value::Nil).doc(
            "Options map for the chosen `type`.\n\n**auto / unwrap / disk / sphere** — `{ up: \
             '+y', fallback: '-z', axis: '+v', pre_split: true }`\n- `up` — rotate every island \
             so texture axis `axis` (`'+v'` = texture up; or `'+u'`, `'-v'`, `'-u'`) follows this \
             local-space direction on each face; faces within 15° of `up` use `fallback` instead. \
             Omit it to let islands rotate freely for tighter packing.\n- `pre_split` (default \
             true) — split sharp edges topologically before the conformal solve so creases become \
             island boundaries, usually what a hard-surface mesh wants. `false` unwraps the \
             welded smooth surface (`\"sphere\"` needs closed topology, so on a creased mesh it \
             only engages with `pre_split: false`).\n\n**cylindrical** — `{ normalize_v: bool \
             }`\n- `normalize_v` — stretch V to 0..1 over the axial extent instead of \
             circumference-scaling for square texels.\n\n**tube** — `{ caps, cap_angle, \
             cap_max_span, cap_alignment, normalize_v, seam_straightness, detwist }`\n- `caps` — \
             `'auto'` (default) detects end-cap islands; `'none'` disables.\n- `cap_angle` — \
             crease angle (degrees) bounding a cap patch; defaults to the sharp-edge \
             threshold.\n- `cap_max_span` — max fraction of the tube length a cap may span \
             (default 0.15).\n- `cap_alignment` — min alignment between cap normal and local tube \
             direction, 0..1 (default 0.6).\n- `normalize_v` — V spans 0..1 over the tube length \
             instead of isotropic scaling.\n- `seam_straightness` (default 8) — penalizes the \
             internal seam for travelling around the tube instead of along it, so the texture \
             doesn't twist along the spine (0 = plain shortest path).\n- `detwist` (default true) \
             — cancels residual rotational drift of U along the spine against a \
             rotation-minimizing frame.\n\n**strip** — `{ strip_angle, layout, u_mode, fallback \
             }`\n- `strip_angle` — crease angle (degrees) splitting the mesh into patches; \
             defaults to the sharp-edge threshold.\n- `layout` — island placement in V: `'stack'` \
             (default) at integer V offsets; `'overlap'` every island in the same 0-based band; \
             `'fill'` each island stretched to V 0..1 with U scaled to keep texels square.\n- \
             `u_mode` — `'uniform'` (default) shares U between both rails so quads map to true \
             rectangles (a ring band's inner rail stretches instead of shearing); `'rail'` keeps \
             each rail's own arc length (exact per-rail density, shears when rail lengths \
             differ).\n- `fallback` — non-strip patches: `'planar'` (default) maps them as planar \
             islands; `'error'` fails so unexpected topology surfaces."
          ),
          arg("name", "str | nil").default(|| Value::Nil).doc(
            "When given, registers an editor control for this call's UV params (like the \
             `input_*` builtins): the UI's stored value overrides \
             `type`/`scale`/`n_cones`/`options`, which act as defaults.  Unique per node; always \
             pass as a kwarg (`name='...'`)."
          ),
          arg("label", "str | nil")
            .default(|| Value::Nil)
            .doc("Display label for the control; falls back to `name`."),
        ]
      ),
      sig(
        "mesh",
        "Pipe-friendly form with `type` first: `mesh | compute_uvs('planar', scale=2)` partially \
         applies and the piped mesh fills the `mesh` slot.  Args past `type` should be passed as \
         kwargs when piping.",
        args![
          arg("type", "str")
            .doc("UV generation method; see the first signature for the full list."),
          arg("mesh", "mesh"),
          arg("scale", "num")
            .default(|| Value::Float(1.))
            .doc("Multiplier applied to the generated UV coordinates."),
          arg("n_cones", "int").default(|| Value::Int(0)).doc(
            "Number of cone singularities for the conformal unwrap; ignored by non-BFF types."
          ),
          arg("options", "map | nil")
            .default(|| Value::Nil)
            .doc("Map of options specific to the chosen `type`; see the first signature."),
          arg("name", "str | nil").default(|| Value::Nil).doc(
            "When given, registers an editor control for this call's UV params; see the first \
             signature."
          ),
          arg("label", "str | nil")
            .default(|| Value::Nil)
            .doc("Display label for the control; falls back to `name`."),
        ]
      ),
    ]),
  def("compute_normals")
    .imp(imp!(compute_normals_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "mesh",
      "Recomputes a mesh's shading normals using dihedral-angle auto-smoothing (like Blender's \
       shade-auto-smooth), replacing any existing normals so hard edges get crisp creasing while \
       smooth regions stay smooth.  Existing `uv`/`tangent` attributes are preserved, and \
       authored attribute seams (e.g. a `rail_sweep` `split_seams` UV seam, or a `compute_uvs` \
       cut) that run through a smooth region are re-smoothed so they don't read as a lighting \
       crease.  Useful after `rail_sweep` with `split_seams` (which bakes fully-smooth normals) \
       to restore crisp creasing without losing the procedural UVs.",
      args![
        arg("mesh", "mesh"),
        arg("smooth_angle", "num | nil").default(|| Value::Nil).doc(
          "Dihedral crease threshold in degrees: an edge whose two faces differ in orientation by \
           more than this becomes a sharp (hard) shading edge, while smoother edges are shaded \
           smooth.  Larger values smooth more.  Defaults to the runtime sharp-angle threshold \
           (see `set_sharp_angle_threshold`)."
        ),
      ]
    ),]),
  def("smooth")
    .imp(imp!(smooth_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Smooths a mesh using the specified algorithm (defaults to catmullclark).  More iterations \
       result in a smoother mesh.",
      args![
        arg("mesh", "mesh"),
        arg("type", "str")
          .default(|| Value::String("catmullclark".to_string()))
          .doc(
            "Type of smoothing to perform.  Supported values are \"catmullclark\", \"loop\", \
             \"doosabin\", and \"sqrt\"."
          ),
        arg("iterations", "int")
          .default(|| Value::Int(1))
          .doc("Number of smoothing iterations to perform"),
      ]
    ),]),
  def("remesh_planar_patches")
    .imp(imp!(remesh_planar_patches_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "mesh",
      REMESH_PLANAR_PATCHES_DOC_1,
      args![
        arg("mesh", "mesh"),
        arg("max_angle_deg", "num")
          .default(|| Value::Float(5.))
          .doc("Maximum angle in degrees between face normals for faces to be considered coplanar"),
        arg("max_offset", "num | nil").default(|| Value::Nil).doc(
          "Maximum distance from the plane for faces to be considered coplanar.  This is an \
           absolute distance in the mesh's local space.  If not provided or set to `nil`, it will \
           default to 1% of the diagonal length of the mesh's bounding box."
        ),
        arg("least_squares", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When false (default), each planar region is measured against the plane of its seed \
             face (largest faces first), so every face in a region is within \
             `max_angle_deg`/`max_offset` of one real input face.  When true, the region's plane \
             is refit by least squares as it grows, which merges gently curved areas into fewer, \
             larger facets that cut through the surface rather than lying on it."
          ),
        arg("attr_tolerance", "num | nil")
          .default(|| Value::Float(0.05))
          .doc(
            "Flat regions are only merged where every vertex attribute varies linearly across \
             them, to within this fraction of the attribute's value range across the mesh (`uv` \
             is instead held to `max_offset` of texture sliding).  Smaller values keep more \
             triangles where colors or masks vary.  `nil` skips the check: attributes are then \
             resampled at the surviving vertices and detail inside flat regions is lost.  UV \
             seams and other attribute discontinuities are preserved either way."
          ),
      ]
    ),]),
  def("isotropic_remesh")
    .imp(imp!(isotropic_remesh_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "mesh",
      ISOTROPIC_REMESH_DOC_1,
      args![
        arg("target_edge_length", "num").doc(
          "Target edge length for the remeshed output.  Edges will be split or collapsed to try \
           to achieve this length."
        ),
        arg("mesh", "mesh"),
        arg("iterations", "int")
          .default(|| Value::Int(1))
          .doc("Number of remeshing iterations to perform.  Typical values are between 1 and 5."),
        arg("protect_borders", "bool")
          .default(|| Value::Bool(true))
          .doc("If true, edges on the border of the mesh will not be modified."),
        arg("protect_sharp_edges", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "If true, edges with angles >= the `sharp_angle_threshold_degrees` will not be \
             modified."
          ),
        arg("sharp_angle_threshold_degrees", "num")
          .default(|| Value::Float(30.))
          .doc(
            "Angle threshold in degrees for edges to be considered sharp.  Only used if \
             `protect_sharp_edges` is true."
          ),
      ]
    ),]),
  def("self_union")
    .imp(imp!(self_union_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Resolves every self-intersection of a mesh and returns the outer boundary of the volume it \
       encloses: a 2-manifold mesh with no self-intersections, safe to use with booleans and \
       other operations that require a valid solid.  Overlapping regions merge and interior faces \
       are removed; fully enclosed voids are preserved.\n\nUseful for cleaning up geometry that \
       overlaps itself by construction, such as an `extrude_pipe` along a path that crosses \
       itself or bends tighter than the pipe radius.\n\nIntersections are resolved exactly (CGAL \
       autorefinement), regions are classified by winding number (libigl mesh arrangements), and \
       the result is rounded back to 32-bit floats, snapping features too fine for them to \
       represent.  Where the solid only touched itself at a point or along an edge, the sheets \
       are nudged apart by a tiny amount.\n\nThe curves where parts of the surface were cut \
       through each other are marked as sharp edges, and vertex attributes are carried over from \
       the input triangle each output face came from (exactly, for vertices the input already \
       had).  Runtime grows with the number of intersecting triangles and can reach a few seconds \
       for meshes with tens of thousands of faces that overlap heavily.",
      args![
        arg("mesh", "mesh").doc(
          "A closed, consistently oriented mesh.  It may intersect itself and may consist of \
           several overlapping components."
        ),
        arg("fill", "str")
          .default(|| Value::String("positive".to_owned()))
          .doc(
            "Which regions count as inside, by winding number: `positive` keeps regions wound at \
             least once the right way round (inside-out pockets are dropped); `nonzero` also \
             keeps inside-out regions."
          ),
        arg("split_seams", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "Per-vertex attributes (UVs, colors, ...) have two values wherever two parts of the \
             surface were cut through each other.  By default the mesh stays welded and each such \
             vertex takes one of them, so attributes blend across one ring of faces along the \
             cut.  When true, those vertices are duplicated so both sides keep their exact \
             values; the result is then no longer topologically 2-manifold and is intended for \
             final render meshes."
          ),
      ]
    ),]),
  def("delaunay_remesh")
    .imp(imp!(delaunay_remesh_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "mesh",
      DELAUNAY_REMESH_DOC_1,
      args![
        arg("mesh", "mesh"),
        arg("facet_distance", "num")
          .default(|| Value::Float(0.14))
          .doc(
            "This controls the precision of the output mesh.  Smaller values will produce meshes \
             that more closely approximate the input, but will also produce more faces.  This \
             value represents units in the local space of the mesh, so it must be chosen relative \
             to the size of the input mesh."
          ),
        arg("target_edge_length", "num")
          .default(|| Value::Float(0.2))
          .doc(
            "This serves as an upper bound for the lengths of curve edges in the underlying \
             Delaunay triangulation.  Smaller values will produce more faces.  This value \
             represents units in the local space of the mesh, so it must be chosen relative to \
             the size of the input mesh."
          ),
        arg("protect_sharp_edges", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "If true, edges with angles >= the `sharp_angle_threshold_degrees` will not be \
             modified."
          ),
        arg("sharp_angle_threshold_degrees", "num")
          .default(|| Value::Float(30.))
          .doc(
            "Angle threshold in degrees for edges to be considered sharp.  Only used if \
             `protect_sharp_edges` is true."
          ),
      ]
    ),]),
  def("sample_voxels")
    .imp(imp!(sample_voxels_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .examples(&[ex(72)])
    .sigs(sigs![sig(
      "mesh | seq<mesh>",
      "Generates a mesh or sequence of meshes by sampling a 3D grid defined by `dims`.  For each \
       voxel in the grid, the provided callback will be called with the voxel's coordinate.  If \
       the callback returns 0, false, or nil, the voxel will be left empty.  If it returns true \
       or any non-zero integer, the voxel will be filled.  Values > 1 will use material `n - 1` \
       from the `materials` argument.  A separate mesh will be generated for each unique material \
       used.  The generated meshes are guaranteed to be 2-manifold/watertight, meaning that they \
       can be further processed by other builtins like `smooth`, `simplify`, CSG \
       (`union`/`intersect`/etc.).",
      args![
        arg("dims", "vec3").doc("The bounds of the voxel grid to sample"),
        arg("cb", "|x: int, y: int, z: int|: <int | bool | nil>")
          .cb(&[
            "Index of the voxel along X",
            "Index of the voxel along Y",
            "Index of the voxel along Z"
          ])
          .doc(
            "A callable with signature `|x_ix: int, y_ix: int, z_ix: int|: bool | int | nil` that \
             will be called for each voxel in the grid.  Returning 0, false, or nil will leave \
             the voxel empty.  Returning true or any non-zero integer will fill the voxel.  \
             Values > 1 will use material `n - 1` from the `materials` argument.  The maximum \
             material index is 254."
          ),
        arg("materials", "seq<material | str | map> | nil")
          .default(|| Value::Nil)
          .doc(
            "An optional sequence of materials to assign to filled voxels.  The first material in \
             the sequence will be used for voxels where the callback returns true or 1, the \
             second material for voxels where the callback returns 2, and so on.  If not provided \
             or set to `nil`, all filled voxels will use the default material.  The maximum \
             number of materials is 254."
          ),
        arg("cgal_remesh", "bool | nil").default(|| Value::Nil).doc(
          "Determines whether the generated mesh(es) will be remeshed using CGAL's \
           `remesh_planar_patches` function.  This produces better outputs with fewer faces and \
           vertices, but takes more time to compute.  If not provided or set to `nil`, this will \
           be dynamically enabled/disabled for each output mesh depending on its vertex count."
        ),
        arg("fill_internal_voids", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "If true, internal voids in the generated meshes will be filled.  This can help \
             reduce face/vertex counts, but requires extra computation."
          ),
      ]
    ),]),
  def("fan_fill")
    .imp(imp!(fan_fill_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(27)])
    .sigs(sigs![
      sig(
        "mesh",
        "Builds a fan of triangles from a sequence of points, filling the area inside them.  One \
         triangle will be built for each pair of adjacent points in the path, connecting them to \
         the center point.",
        args![
          arg("path", "seq<vec3>").doc("A sequence of Vec3 points representing the path to fill"),
          arg("closed", "bool").default(|| Value::Bool(true)).doc(
            "If true, the path will be treated as closed - connecting the last point to the first."
          ),
          arg("flipped", "bool").default(|| Value::Bool(false)).doc(
            "If true, the winding order of the triangles generated will be flipped - inverting \
             the inside/outside of the generated mesh."
          ),
          arg("center", "vec3 | nil").default(|| Value::Nil).doc(
            "If provided, the center point for the fan will be placed at this position.  \
             Otherwise, the center will be computed as the average of the points in the path."
          ),
        ]
      ),
      sig(
        "mesh",
        "Builds a fan of triangles by discretizing a path and filling the area inside each \
         subpath.  One triangle will be built per pair of adjacent points in each subpath, \
         connecting to that subpath's center.  Output lives in the XZ plane.",
        args![
          arg("path", "path").doc(
            "A path.  Sampled in the XZ plane (`vec2(x, y)` -> `vec3(x, 0, y)`).  Multi-subpath \
             inputs are fanned independently and combined into one mesh."
          ),
          arg("closed", "bool | nil").default(|| Value::Nil).doc(
            "Optional override for treating each subpath as closed.  When nil (default), \
             closedness is inherited from the path's topology (or inferred from `p(0) ~= p(1)` \
             for black-box callables)."
          ),
          arg("flipped", "bool").default(|| Value::Bool(false)).doc(
            "If true, the winding order of the triangles generated will be flipped - inverting \
             the inside/outside of the generated mesh."
          ),
          arg("center", "vec3 | vec2 | nil")
            .default(|| Value::Nil)
            .doc(
              "If provided, the center point for each fan will be placed at this position.  A \
               `Vec2` is embedded in the XZ plane.  Otherwise, the center is computed as the \
               average of each subpath's discretized points."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc(
              "Max turning angle (degrees) per segment when adaptively discretizing curves, \
               including lazy paths (`lerp_paths`, `catmull_rom`, `path(fn)`)."
            ),
          arg("sample_count", "int | nil").default(|| Value::Nil).doc(
            "Optional cap on total points across all subpaths after adaptive materialization, \
             including lazy paths. When nil, use the curve-angle tolerance without a point cap."
          ),
        ]
      ),
    ]),
  def("tessellate_path")
    .imp(imp!(tessellate_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "mesh",
      "Tessellates a 2D path into a triangle mesh, by default in the XZ plane (override with \
       `plane`).\n\nPath topology (subpaths and the holes they imply via nesting) is preserved by \
       both backends.  Build paths-with-holes by either using a multi-subpath path (e.g. \
       `path([rect(...), rect(...) | reverse])`) or applying a Clipper2 boolean op \
       upstream.\n\nCGAL refinement runs when either `max_edge_len` or `min_angle_degrees` is \
       supplied; otherwise the raw constrained Delaunay triangulation is returned.  Each \
       constraint independently triggers splitting of triangles that violate it; a triangle is \
       split if it has either an edge longer than `max_edge_len` OR an angle smaller than \
       `min_angle_degrees`.",
      args![
        arg("path", "seq<vec2 | seq<vec2>> | path")
          .doc("A sequence of Vec2 points, a sequence of Vec2 sequences, or a path."),
        arg("flipped", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, the winding order of the generated triangles will be flipped."),
        arg("curve_angle_degrees", "num")
          .default(|| Value::Nil)
          .doc("Max turning angle (degrees) per segment when discretizing trace_path curves."),
        arg("sample_count", "int | nil").default(|| Value::Nil).doc(
          "Maximum total number of output points across all subpaths. When provided, adaptively \
           resamples the path to this count using curvature+arc-length weighting while preserving \
           critical corners. When nil (default), uses the path's natural tessellation resolution."
        ),
        arg("fill_rule", "str | nil").default(|| Value::Nil).doc(
          "Fill rule used to identify the interior of the shape: \"nonzero\", \"evenodd\", \
           \"positive\", or \"negative\".  If nil, inherited from the path (e.g. set via \
           `trace_path`) and otherwise defaulting to \"nonzero\".\n\nThe CGAL engine always uses \
           nesting-based fill (equivalent to \"evenodd\"); requesting any winding-dependent rule \
           (\"nonzero\"/\"positive\"/\"negative\") with multiple subpaths under CGAL is a runtime \
           error.  The lyon engine honors all four rules per its tessellator semantics."
        ),
        arg("engine", "str | nil").default(|| Value::Nil).doc(
          "Tessellation engine: \"cgal\" or \"lyon\".  If nil (default), the engine is chosen \
           automatically.\n\n- CGAL is preferred: cleaner topology (no T-junctions), supports \
           holes via nesting (any number of subpaths), supports mesh refinement via \
           `max_edge_len`.\n- lyon is chosen when a winding-dependent fill rule \
           (\"nonzero\"/\"positive\"/\"negative\") is requested with multiple subpaths, since \
           CGAL only implements nesting-based fill.\n\nForcing engine=\"cgal\" in a case lyon \
           would be auto-selected is a runtime error."
        ),
        arg("max_edge_len", "num | nil").default(|| Value::Nil).doc(
          "Upper bound on the length of any triangle edge after refinement.  Triangles with a \
           longer edge are split.  When set together with `min_angle_degrees` or used with the \
           default angle bound, drives the density of the refined mesh.  CGAL-only; setting this \
           with engine=\"lyon\" is a runtime error."
        ),
        arg("min_angle_degrees", "num | nil")
          .default(|| Value::Nil)
          .doc(
            "Lower bound (in degrees) on the smallest angle in any triangle after refinement.  \
             Triangles with a smaller angle are split.  Range: [0, ~20.7]; 0 disables the shape \
             criterion entirely (refinement then driven purely by `max_edge_len`).\n\nThe upper \
             limit comes from CGAL: Delaunay refinement only provably terminates for aspect \
             bounds up to 0.125 (squared sine), i.e. min angle ≲ 20.7°.  When this kwarg is \
             omitted but `max_edge_len` is set, CGAL's default ~20.6° applies.  Narrow regions \
             (e.g. slivers between holes) can then split well below `max_edge_len`.  Pass 0 if \
             you want only the edge-length constraint."
          ),
        arg("plane", "str | nil").default(|| Value::Nil).doc(
          "Coordinate plane the mesh is triangulated into, as a two-axis swizzle mapping the 2D \
           (u, v) point to two of x/y/z (the remaining axis is 0).  Order matters: \"xz\" \
           (default) maps u→x, v→z; \"zx\" maps u→z, v→x (a mirror embedding).  Any two distinct \
           axes are accepted (\"xy\", \"yx\", \"xz\", \"zx\", \"yz\", \"zy\").  The default front \
           face points along the +remaining axis (+Y for \"xz\"); use `flipped` to reverse it."
        ),
      ]
    ),]),
  def("embed_path")
    .imp(imp!(embed_path_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Embeds a filled 2D path into 3D through an arbitrary map φ: ℝ²→ℝ³ and thickens it into a \
       closed 2-manifold solid.  Generalizes `tessellate_path` from an affine coordinate-plane \
       embedding to any nonlinear map, and fuses in `extrude_along_normals`-style thickening in a \
       single pass.\n\nThe region is constrained-Delaunay-triangulated (holes via subpath \
       nesting), each vertex is mapped through `embed`, and the resulting surface is offset along \
       its per-vertex normals and stitched into a watertight solid.  A hole in the path becomes a \
       hole drilled through the thickness of the plate.\n\nBy default the cap is a single coarse \
       triangulation, so strongly-curved embeddings facet; set `tolerance` for distortion-aware \
       refinement that resolves the true warped shape (densifies boundary curves under `embed` \
       and refines the interior to tolerance).\n\nThe thickening direction comes from \
       `normal_mode` (default: exact autodiff of `embed` when possible, else finite differences; \
       \"mesh\" for topological normals).  By default the output is a welded watertight \
       2-manifold, CSG-ready; pass `split_seams=true` for a render-oriented seam-split mesh with \
       authored analytic shading normals, procedural UVs, and tangents.",
      args![
        arg("embed", "|uv: vec2|: vec3")
          .cb(&["Point in the path's own 2D coordinates (not normalized)"])
          .doc(
            "The map φ used to embed the region into 3D: `|uv: vec2|: vec3`.  Receives the path's \
             native 2D coordinates (not normalized), so `|p| v3(p.x, 0, p.y)` reproduces a flat \
             plate in the XZ plane with thickness growing +Y, matching `tessellate_path`.  In \
             general the default cap faces −(∂φ/∂u × ∂φ/∂v); `flipped` picks the other side.  \
             Make φ follow a curve, spline, helix, or analytic surface to bend the plate."
          ),
        arg("thickness", "num | <|pos: vec3, uv: vec2|: num>")
          .cb(&[
            "Embedded 3D position of the vertex",
            "Its 2D coordinate in the path's space, before embedding"
          ])
          .doc(
            "How far to thicken the embedded surface into a closed solid, offset along the \
             per-vertex embedded normal.  A number for uniform thickness, or a callable for \
             per-vertex thickness (like `extrude_along_normals`): `|pos: vec3|: num` or `|pos: \
             vec3, uv: vec2|: num` — the 2-arg form also receives the pre-embed 2D domain \
             coordinate, so thickness can be authored in path space without inverting `embed`."
          ),
        arg("path", "seq<vec2 | seq<vec2>> | path").doc(
          "A filled 2D region to embed and thicken.  A sequence of Vec2 points, a sequence of \
           Vec2 sequences (outer + holes via subpath nesting), or a path.  Holes drilled through \
           the plate come straight from subpath nesting, exactly like `tessellate_path`."
        ),
        arg("flipped", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, flips the cap winding, reversing which side the thickness grows toward."),
        arg("tolerance", "num | nil").default(|| Value::Nil).doc(
          "Distortion-aware cap refinement tolerance, in world units: the maximum allowed \
           deviation between the faceted cap and the true embedded surface.  When nil (default), \
           the cap is a single coarse triangulation of the input path (fast, but a straight \
           domain edge that bends under `embed` will facet into long slivers).  When set to a \
           positive number, each boundary loop is densified under `embed` so straight edges \
           resolve into their true 3D curves, and the interior is Delaunay-refined until every \
           triangle is within tolerance.  Smaller values give a finer, more faithful surface at \
           the cost of more triangles.\n\nWhen `thickness` is a callable (and `normal_mode` isn't \
           \"mesh\"), refinement also tracks the offset cap `embed(uv) ∓ thickness·normal`, so a \
           spatially-varying thickness that curves the bottom cap or walls is resolved even where \
           `embed` itself is flat.\n\nDistinct from `curve_angle_degrees`: that controls how \
           finely the input path's own 2D curves are sampled *before* embedding; `tolerance` \
           controls how finely the embedded 3D surface is resolved *after*.  They compose."
        ),
        arg("curve_angle_degrees", "num")
          .default(|| Value::Nil)
          .doc(
            "Max turning angle (degrees) per segment when discretizing the input path's 2D curves \
             (beziers/arcs/circles) into the boundary polyline that gets embedded.  Falls back to \
             the runtime default (settable via `set_curve_angle_threshold`, seeded by the \
             prelude) when nil.  Only affects callable/path inputs with actual curve features; a \
             raw `Seq<Vec2>` is used as-is."
          ),
        arg("normal_mode", "str | nil").default(|| Value::Nil).doc(
          "The surface-normal *source*: always drives the thickening offset direction, and \
           additionally the cap's authored (smooth) shading normals when `split_seams` is true.  \
           Nil (default) picks the best available: exact symbolic autodiff of `embed` when it is \
           differentiable, otherwise finite differences.  \"autodiff\" forces exact derivatives \
           (errors if `embed` isn't differentiable), \"finite_diff\" forces central differences, \
           and \"mesh\" reverts to topological face-weighted normals.  The explicit modes are \
           handy for validation and debugging.  Orthogonal to `split_seams`, which controls \
           output topology."
        ),
        arg("split_seams", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When true, splits the cap/wall seam and each wall's UV wrap seam, then authors exact \
             analytic cap shading normals, procedural UVs (caps: domain coords; walls: arc-length \
             × thickness), and glTF tangents.  Because this duplicates coincident vertices, the \
             result is NO LONGER watertight 2-manifold (NO_WELD); intended for final render \
             meshes, not as input to CSG/boolean ops.  Default false: a welded watertight \
             2-manifold with no authored attributes (shading is left to the render path's \
             auto-smooth) — the thickening direction still comes from `normal_mode`'s analytic \
             normal."
          ),
        arg("join", "str")
          .default(|| Value::String("miter".to_owned()))
          .doc(
            "How the offset side closes where `embed` creases (with `tolerance` set).  Each side \
             of a crease is offset along its own normal, which opens a gap on the convex side: \
             `\"miter\"` extends both sides to the line where they meet, `\"bevel\"` bridges the \
             gap with a flat strip, `\"round\"` with an arc about the crease."
          ),
        arg("direction", "vec3 | <|pos: vec3, uv: vec2|: vec3> | nil")
          .default(|| Value::Nil)
          .doc(
            "Thickens along this direction instead of the surface normal (normalized; needs \
             `tolerance`).  A constant direction turns the offset side into a translated copy of \
             the surface, so creases in `embed` open no gap.  The thickness measured \
             perpendicular to the surface shrinks to `thickness · |direction · normal|`; a \
             direction pointing into the surface turns the solid inside out (see `flipped`)."
          ),
      ]
    ),]),
  def("simplify")
    .imp(imp!(simplify_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "mesh",
        "Reduces mesh complexity within an error budget. Meshopt is the default; \
         engine=\"manifold\" selects the original implementation. Both preserve materials and \
         vertex attributes. Closed inputs yield Manifold-importable output; open inputs are only \
         checked for manifold edges (each edge shared by at most two consistently wound faces). \
         Self-intersection freedom is not guaranteed.",
        args![
          arg("tolerance", "num").default(|| Value::Float(0.01)).doc(
            "Positive finite simplification tolerance in mesh-local distance units. 0.01 is a \
             good starting point. The engines use different error estimates, so equal tolerances \
             need not produce equal triangle counts; this is not a certified maximum \
             surface-distance bound."
          ),
          arg("mesh", "mesh"),
          arg("engine", "str")
            .default(|| Value::String("meshopt".to_owned()))
            .doc(
              "Simplification engine: \"meshopt\" (default) or \"manifold\". Meshopt keeps \
               original vertex positions and attributes, preserves authored and smooth source \
               normals, and favors regular triangles. It validates output topology and may reduce \
               less to preserve it; open meshes (terrain, grids) are supported. Manifold uses the \
               existing solid-library simplifier and requires a closed mesh. Use \
               `compute_normals` afterward to deliberately recompute shading from the reduced \
               mesh."
            ),
          arg("attr_tolerance", "num | nil")
            .default(|| Value::Float(0.05))
            .doc(
              "How much a vertex attribute may deviate, as a fraction of that attribute's value \
               range across the mesh, for the same cost as `tolerance` of positional error. \
               Smaller values keep more vertices where colors, masks, or other attributes vary. \
               `uv` is instead held to `tolerance` of texture sliding along the surface. `nil` \
               ignores attributes when choosing what to collapse; they are kept on the surviving \
               vertices either way. Meshopt engine only."
            ),
        ]
      ),
      sig(
        "mesh",
        "Reduces mesh complexity within an error budget. Meshopt is the default; \
         engine=\"manifold\" selects the original implementation. Both preserve materials and \
         vertex attributes. Output is checked for manifold topology; self-intersection freedom is \
         not guaranteed by this check.",
        args![
          arg("mesh", "mesh"),
          arg("tolerance", "num").default(|| Value::Float(0.01)).doc(
            "Positive finite simplification tolerance in mesh-local distance units. 0.01 is a \
             good starting point. The engines use different error estimates, so equal tolerances \
             need not produce equal triangle counts; this is not a certified maximum \
             surface-distance bound."
          ),
          arg("engine", "str")
            .default(|| Value::String("meshopt".to_owned()))
            .doc(
              "Simplification engine: \"meshopt\" (default) or \"manifold\". Meshopt keeps \
               original vertex positions and attributes, preserves authored and smooth source \
               normals, and favors regular triangles. It validates manifold output and may reduce \
               less to preserve topology. Manifold uses the existing solid-library simplifier. \
               Use `compute_normals` afterward to deliberately recompute shading from the reduced \
               mesh."
            ),
          arg("attr_tolerance", "num | nil")
            .default(|| Value::Float(0.05))
            .doc(
              "How much a vertex attribute may deviate, as a fraction of that attribute's value \
               range across the mesh, for the same cost as `tolerance` of positional error. \
               Smaller values keep more vertices where colors, masks, or other attributes vary. \
               `uv` is instead held to `tolerance` of texture sliding along the surface. `nil` \
               ignores attributes when choosing what to collapse; they are kept on the surviving \
               vertices either way. Meshopt engine only."
            ),
        ]
      ),
    ]),
  def("verts")
    .imp(imp!(verts_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<vec3>",
      "Returns a sequence of all vertices in a mesh in an arbitrary order",
      args![
        arg("mesh", "mesh"),
        arg("world_space", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "If true, the vertices will be returned in world space coordinates.  If false, they \
             will be returned in the local space of the mesh."
          ),
      ]
    ),]),
  def("icosphere")
    .imp(imp!(icosphere_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["sphere"])
    .sigs(sigs![sig(
      "mesh",
      "Generates an icosphere mesh",
      args![
        arg("radius", "num"),
        arg("resolution", "int").doc(
          "Number of subdivisions to apply when generating the icosphere.  0 -> 20 faces, 1 -> 80 \
           faces, 2 -> 320 faces, ..."
        ),
        arg("uvs", "bool").default(|| Value::Bool(false)).doc(
          "Generate equirectangular UVs: U wraps the equator once, V is latitude in \
           circumferences (square texels at the equator, pinching toward the poles).  Duplicates \
           the vertices along one meridian and at the poles, so the mesh is no longer a single \
           welded surface."
        ),
      ]
    ),]),
  def("octahedron")
    .imp(builtin_fn!(octahedron, |c| {
      platonic_impl(
        c.arg_refs,
        c.args,
        c.kwargs,
        LinkedMesh::<()>::new_octahedron,
      )
    }))
    .aliases(&["diamond"])
    .sigs(sigs![sig(
      "mesh",
      "Regular octahedron with vertices on the ±X/±Y/±Z axes (a vertex points straight up). \
       Alias: `diamond`.",
      args![
        arg("radius", "num")
          .default(|| Value::Float(1.))
          .doc("Circumradius (center-to-vertex distance)"),
        arg("uvs", "bool").default(|| Value::Bool(false)).doc(
          "Generate UVs: one planar chart per face, in world units.  Every edge becomes a UV seam \
           with duplicated vertices, so the mesh is no longer a single welded surface."
        ),
      ]
    ),]),
  def("tetrahedron")
    .imp(builtin_fn!(tetrahedron, |c| {
      platonic_impl(
        c.arg_refs,
        c.args,
        c.kwargs,
        LinkedMesh::<()>::new_tetrahedron,
      )
    }))
    .sigs(sigs![sig(
      "mesh",
      "Regular tetrahedron with circumradius `radius`, inscribed in the cube (sits edge-up).",
      args![
        arg("radius", "num")
          .default(|| Value::Float(1.))
          .doc("Circumradius (center-to-vertex distance)"),
        arg("uvs", "bool").default(|| Value::Bool(false)).doc(
          "Generate UVs: one planar chart per face, in world units.  Every edge becomes a UV seam \
           with duplicated vertices, so the mesh is no longer a single welded surface."
        ),
      ]
    ),]),
  def("dodecahedron")
    .imp(builtin_fn!(dodecahedron, |c| {
      platonic_impl(
        c.arg_refs,
        c.args,
        c.kwargs,
        LinkedMesh::<()>::new_dodecahedron,
      )
    }))
    .sigs(sigs![sig(
      "mesh",
      "Regular dodecahedron with circumradius `radius` (sits edge-up).",
      args![
        arg("radius", "num")
          .default(|| Value::Float(1.))
          .doc("Circumradius (center-to-vertex distance)"),
        arg("uvs", "bool").default(|| Value::Bool(false)).doc(
          "Generate UVs: one planar chart per face, in world units.  Every edge becomes a UV seam \
           with duplicated vertices, so the mesh is no longer a single welded surface."
        ),
      ]
    ),]),
  def("icosahedron")
    .imp(builtin_fn!(icosahedron, |c| {
      platonic_impl(
        c.arg_refs,
        c.args,
        c.kwargs,
        LinkedMesh::<()>::new_icosahedron,
      )
    }))
    .sigs(sigs![sig(
      "mesh",
      "Regular icosahedron with circumradius `radius` (sits edge-up; same as `icosphere(radius, \
       0)`).",
      args![
        arg("radius", "num")
          .default(|| Value::Float(1.))
          .doc("Circumradius (center-to-vertex distance)"),
        arg("uvs", "bool").default(|| Value::Bool(false)).doc(
          "Generate UVs: one planar chart per face, in world units.  Every edge becomes a UV seam \
           with duplicated vertices, so the mesh is no longer a single welded surface."
        ),
      ]
    ),]),
  def("bipyramid")
    .imp(imp!(bipyramid_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "N-gonal bipyramid: a regular `n`-gon equator (radius) in the XZ plane with apexes at \
       ±`height` on Y. `bipyramid(4)` is the axis-aligned octahedron; larger `n` gives gem-like \
       diamonds.",
      args![
        arg("n", "int").doc("Number of sides of the equatorial polygon (>= 3)"),
        arg("radius", "num")
          .default(|| Value::Float(1.))
          .doc("Circumradius of the equatorial polygon"),
        arg("height", "num")
          .default(|| Value::Float(1.))
          .doc("Distance from the center to each apex along Y"),
        arg("uvs", "bool").default(|| Value::Bool(false)).doc(
          "Generate UVs: one planar chart per face, in world units.  Every edge becomes a UV seam \
           with duplicated vertices, so the mesh is no longer a single welded surface."
        ),
      ]
    ),]),
  def("cylinder")
    .imp(imp!(cylinder_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["cyl"])
    .sigs(sigs![sig(
      "mesh",
      "Generates a cylinder mesh",
      args![
        arg("radius", "num"),
        arg("height", "num"),
        arg("radial_segments", "int"),
        arg("height_segments", "int").default(|| Value::Int(1)),
        arg("uvs", "bool").default(|| Value::Bool(false)).doc(
          "Generate UVs: U wraps the axis once, V runs along the surface in circumferences \
           (square texels); flat caps get a planar disk at the same density.  Duplicates the \
           vertices along one meridian and around cap rims, so the mesh is no longer a single \
           welded surface."
        ),
      ]
    ),]),
  def("capsule")
    .imp(imp!(capsule_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Generates a capsule mesh (cylinder with hemispherical caps)",
      args![
        arg("radius", "num")
          .default(|| Value::Float(1.))
          .doc("Radius of the capsule"),
        arg("height", "num").default(|| Value::Float(1.)).doc(
          "Height of the cylindrical middle section.  The total height of the capsule is `height \
           + 2 * radius`."
        ),
        arg("cap_segments", "int")
          .default(|| Value::Int(4))
          .doc("Number of curve segments used to build each hemispherical cap"),
        arg("radial_segments", "int")
          .default(|| Value::Int(8))
          .doc("Number of segmented faces around the circumference"),
        arg("height_segments", "int")
          .default(|| Value::Int(1))
          .doc("Number of rows of faces along the height of the middle section"),
        arg("uvs", "bool").default(|| Value::Bool(false)).doc(
          "Generate UVs: U wraps the axis once, V runs along the surface in circumferences \
           (square texels); flat caps get a planar disk at the same density.  Duplicates the \
           vertices along one meridian and around cap rims, so the mesh is no longer a single \
           welded surface."
        ),
      ]
    ),]),
  def("cone")
    .imp(imp!(cone_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Generates a cone mesh.  The base of the cone is centered at the origin, and the cone \
       extends upwards along the positive Y axis.",
      args![
        arg("radius", "num"),
        arg("height", "num"),
        arg("radial_segments", "int"),
        arg("height_segments", "int").default(|| Value::Int(1)),
        arg("uvs", "bool").default(|| Value::Bool(false)).doc(
          "Generate UVs: U wraps the axis once, V runs along the surface in circumferences \
           (square texels); flat caps get a planar disk at the same density.  Duplicates the \
           vertices along one meridian and around cap rims, so the mesh is no longer a single \
           welded surface."
        ),
      ]
    ),]),
  def("grid")
    .imp(imp!(grid_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Generates a flat grid mesh in the XZ plane centered at the origin with the specified size \
       and number of subdivisions..  Carries planar `uv`s in world units; a plane needs no seams, \
       so they come for free",
      args![
        arg("size", "vec2 | num").doc(
          "Size of the grid along the X and Z axes (providing a number will set the same size for \
           both axes).  The grid is centered at the origin, so a size of `vec2(1, 1)` will \
           produce a grid that extends from -0.5 to +0.5 along both axes."
        ),
        arg("divisions", "vec2 | int")
          .default(|| Value::Vec2(Vec2::new(1., 1.)))
          .doc(
            "Number of subdivisions along each axis.  If an integer is provided, it will be used \
             for both axes."
          ),
        arg("flipped", "bool").default(|| Value::Bool(false)).doc(
          "If true, the winding order of the triangles will be flipped - making the front side \
           face downwards (negative Y)."
        ),
      ]
    ),]),
  def("utah_teapot")
    .imp(builtin_fn!(utah_teapot, |c| { utah_teapot_impl(c.def_ix) }))
    .aliases(&["teapot"])
    .examples(&[ex(37)])
    .sigs(sigs![sig(
      "mesh",
      "Generates a Utah teapot mesh, a well-known 3D model often used in computer graphics as a \
       test object.\n\nNote that the teapot is NOT manifold, so it cannot be used with functions \
       that require a manifold mesh such as mesh boolean ops, `trace_geodesic_path`, and others.",
      args![]
    ),]),
  def("stanford_bunny")
    .imp(builtin_fn!(stanford_bunny, |c| {
      stanford_bunny_impl(c.def_ix)
    }))
    .aliases(&["bunny"])
    .examples(&[ex(38)])
    .sigs(sigs![sig(
      "mesh",
      "Generates a Stanford bunny mesh, a well-known 3D model often used in computer graphics as \
       a test object.\n\nThis mesh IS manifold, so it can be used with functions that require a \
       manifold mesh such as mesh boolean ops, `trace_geodesic_path`, and others.",
      args![]
    ),]),
  def("mesh")
    .imp(imp!(mesh_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(32)])
    .sigs(sigs![
      sig(
        "mesh",
        "Creates a mesh from a sequence of vertices and indices",
        args![
          arg("verts", "seq<vec3>").doc("Sequence of Vec3 vertices, pointed into by `faces`"),
          arg("indices", "seq<int>").doc(
            "A flag sequence of integer indices corresponding to triangles.  Must have `length % \
             3 == 0`"
          ),
        ]
      ),
      sig(
        "mesh",
        "Creates an empty mesh with no vertices or indices.  This can be useful as the initial \
         value for `fold` or and other situations like that.",
        args![]
      ),
    ]),
  def("set_attr")
    .imp(imp!(vertex_attrs::set_attr_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "mesh",
      "Returns a copy of `mesh` with per-vertex attribute `name` set, replacing any existing \
       attribute of that name.  Attributes ride along through warps, transforms, seam splits, \
       `extrude`, `join`/`+`, CSG booleans (interpolated at the cut, operand attribute sets \
       unioned), `simplify`, and `split_by_plane`; are resampled by nearest point through \
       re-tessellating ops (see `transfer_attrs`); are interpolated when vertices are split; can \
       be read inside per-vertex callbacks via the attribute bag; and are exported to the GPU as \
       vertex attributes (well-known names always, custom names via `render(attrs=)`).",
      args![
        arg("name", "str").doc(
          "Attribute name (letters, digits, underscores).  Well-known names carry fixed types and \
           export rules: `uv` (vec2), `tangent` (vec4), `color` (vec3 or vec4, linear RGB).  Any \
           other name defines a custom attribute.  `pos`, `normal`, and `ix` are reserved."
        ),
        arg(
          "value",
          "<|pos: vec3, normal: vec3|: <num | vec2 | vec3 | vec4>> | seq<num | vec2 | vec3 | vec4>"
        )
        .cb(&["Position of the vertex", "Normal of the vertex"])
        .doc(
          "Either a callable `|pos: vec3, normal: vec3, {...attrs}|: num | vec2 | vec3 | vec4` \
           invoked once per vertex (see `warp` for the attribute bag), or a sequence with one \
           value per vertex in `verts` order.  The value type sets the attribute's arity and must \
           be the same for every vertex.  Without `refine`, a callable body is auto-vectorized \
           like a `texture_zip` body whenever it stays inside the supported set; reading `ix` or \
           calling mesh queries such as `sdf` falls back to the per-vertex interpreter."
        ),
        arg("mesh", "mesh"),
        arg("spatial", "str | nil").default(|| Value::Nil).doc(
          "How the attribute responds to transforms baked into the mesh: `\"none\"` (default; \
           colors, weights, uvs) or `\"direction\"` (a unit direction lying in the surface: \
           rotated with the mesh, negated when it is mirrored, and renormalized wherever vertices \
           are blended)."
        ),
        arg("refine", "num | nil").default(|| Value::Nil).doc(
          "Tolerance for adaptive tessellation (callable values only).\n\n- The callback is also \
           evaluated at each face's edge midpoints and centroid (plus quarter points on edges \
           whose ends differ by more than this); where that differs from the corners' linear \
           interpolation by more than `refine` (max over components), the face is bisected \
           longest-edge-first and the new vertices take the probed values.\n- Puts resolution \
           exactly where the field bends — a sharp mask edge crossing a big triangle becomes a \
           crisp line of small ones — while flat regions stay untouched. Existing attributes are \
           interpolated at the splits; the surface is unchanged.\n- Requires a callback of `pos` \
           / `normal` only (no `ix` or attribute bag), since probes land between vertices. For \
           hard edges consider `split_by_field` instead."
        ),
        arg("min_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges shorter than this (world units) are never split; defaults to 1% \
           of the mesh's bounding diagonal."
        ),
        arg("max_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges longer than this (world units) are always split, even where the \
           field looks flat.  Probes only see the field at edge midpoints and centroids, so a \
           feature smaller than the surrounding triangles can be missed entirely; set this to \
           about the feature's size on coarse meshes.  `nil` = no forced splitting."
        ),
      ]
    ),]),
  def("attr")
    .imp(imp!(vertex_attrs::attr_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<oneof<float | vec2 | vec3 | vec4 | nil>>",
      "Returns the values of per-vertex attribute `name` as a sequence in `verts` order (`nil` \
       for vertices lacking a value).  Errors if the mesh has no such attribute.",
      args![arg("name", "str"), arg("mesh", "mesh"),]
    ),]),
  def("attrs")
    .imp(imp!(vertex_attrs::attrs_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<str>",
      "Returns the names of the mesh's per-vertex attributes, sorted.",
      args![arg("mesh", "mesh"),]
    ),]),
  def("drop_attr")
    .imp(imp!(vertex_attrs::drop_attr_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Returns a copy of `mesh` without per-vertex attribute `name`.  Errors if the mesh has no \
       such attribute.",
      args![arg("name", "str"), arg("mesh", "mesh"),]
    ),]),
  def("transfer_attrs")
    .imp(imp!(vertex_attrs::transfer_attrs_impl(
      arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "mesh",
      "Returns a copy of `mesh` carrying every per-vertex attribute of `src`, sampled by nearest \
       point: each vertex takes the barycentric blend of the closest `src` triangle (in world \
       space).  Exact wherever `mesh` lies on `src`'s surface, e.g. after remeshing; also the way \
       to paint attributes on a low-poly proxy and carry them onto detailed geometry.  Attribute \
       seams (UV cuts) can't survive re-tessellation, so recompute UVs rather than transferring \
       them.  `smooth`, `isotropic_remesh`, `delaunay_remesh`, `remesh_planar_patches`, \
       `alpha_wrap`, and `convex_hull` apply this automatically.",
      args![
        arg("src", "mesh").doc("Mesh whose per-vertex attributes are sampled."),
        arg("mesh", "mesh"),
      ]
    ),]),
  def("faces")
    .imp(imp!(vertex_attrs::faces_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<seq<int>>",
      "Returns the mesh's triangles as `[i, j, k]` sequences of vertex indices into `verts` \
       order, CCW winding.  Together with `verts` this is the raw indexed mesh; `mesh(verts, \
       indices)` rebuilds one.",
      args![arg("mesh", "mesh"),]
    ),]),
  def("smooth_attr")
    .imp(imp!(vertex_attrs::smooth_attr_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Returns a copy of `mesh` with attribute `name` blurred over the mesh's own connectivity: \
       each vertex relaxes toward the weighted mean of its one-ring, repeated `iterations` times.  \
       Direction attributes stay unit length.  Use it to denoise `bake_ao` output, feather \
       weights, or spread any painted attribute across the surface.",
      args![
        arg("name", "str").doc("Attribute to smooth."),
        arg("mesh", "mesh"),
        arg("iterations", "int")
          .default(|| Value::Int(1))
          .doc("Relaxation passes."),
        arg("lambda", "num")
          .default(|| Value::Float(0.5))
          .doc("How far each vertex moves toward its neighbours' mean per pass, 0..1."),
        arg("weights", "str")
          .default(|| Value::String("uniform".to_owned()))
          .doc(
            "`\"uniform\"` weights every neighbour equally; `\"cotan\"` uses cotangent \
             (geometry-aware) weights that don't bias toward densely tessellated regions."
          ),
        arg("pin", "str | nil").default(|| Value::Nil).doc(
          "Name of a scalar attribute; vertices where it is nonzero keep their value (feathering \
           toward painted regions)."
        ),
      ]
    ),]),
  def("bake_ao")
    .imp(imp!(vertex_attrs::bake_ao_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "mesh",
      "Bakes ambient occlusion per vertex into a scalar attribute: the fraction of \
       cosine-weighted hemisphere rays from each vertex (around its smooth normal) that escape \
       `mesh` and `occluders`; 1 = open, 0 = buried.  Sampling is deterministic, so re-evaluation \
       is stable.  Resolution is the mesh's own: a large triangle gets a linear ramp between its \
       corners, so either `tessellate` first where occlusion detail matters or pass `refine` to \
       split edges only where the ramp is wrong, and `smooth_attr` the result to soften noise \
       (typically `smooth_attr(\"ao\", iterations=2, weights=\"cotan\")`).  Read it in shaders \
       via the material's `vertexAttrs`, or write it into `color`, which every material \
       multiplies in by default.",
      args![
        arg("mesh", "mesh"),
        arg("samples", "int | nil").default(|| Value::Nil).doc(
          "Rays per vertex; `nil` = 32, or 256 with `refine`.  Cost is vertices x samples; 16 is \
           fine while iterating, 64+ for a final bake.  Estimator noise falls as \
           ~0.34/samples^0.75 (RMS 0.025 at 32, 0.005 at 256), which is also what bounds how \
           finely `refine` can resolve."
        ),
        arg("max_dist", "num | nil").default(|| Value::Nil).doc(
          "Ignore hits farther than this (world units) for local occlusion; `nil` = unlimited."
        ),
        arg("occluders", "seq<mesh> | mesh | nil")
          .default(|| Value::Nil)
          .doc("Other meshes that block rays in addition to `mesh` itself (world space)."),
        arg("bias", "num | nil").default(|| Value::Nil).doc(
          "Ray-origin offset along the normal to avoid self-hits; defaults to 1e-4 of the mesh's \
           bounding diagonal."
        ),
        arg("into", "str")
          .default(|| Value::String("ao".to_owned()))
          .doc("Name of the scalar attribute written."),
        arg("refine", "num | nil").default(|| Value::Nil).doc(
          "AO tolerance for adaptive tessellation.  Each face's edge midpoints and centroid are \
           sampled (quarter points too on edges whose ends differ by more than this); where a \
           sample differs from the linear interpolation of the corners by more than this, the \
           face is bisected (longest edge first, Rivara-style, so triangles stay well-shaped; \
           seam twins split together) and the new faces tested in turn, so vertices land only \
           where a linear ramp would be wrong.  Costs roughly one extra sample per edge and per \
           face of the output.  Clamped to the sampling noise floor, ~1.3/samples^0.75 (0.095 at \
           32 samples, 0.02 at 256, 0.012 at 512), with a printed notice; below it noise would \
           refine every penumbra down to `min_edge`.  So `samples` sets the finest resolvable \
           feature and `refine` the accepted interpolation error.  `nil` leaves the mesh as is."
        ),
        arg("min_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges shorter than this (world units) are never split; defaults to 1% \
           of the mesh's bounding diagonal."
        ),
        arg("split_seams", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "Split the mesh along sharp edges and recompute shading normals first, exactly like \
             `compute_normals` with the runtime sharp-angle threshold, so each side of a crease \
             bakes with its own normal and holds its own AO (and `smooth_attr` can't bleed across \
             it).  Off, a crease vertex gets one value blended over both sides.  Leaves the mesh \
             open along creases like the exported mesh already is, so bake last; already-split \
             meshes are unaffected."
          ),
        arg("max_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges longer than this (world units) are always split, even where the \
           field looks flat.  Probes only see the field at edge midpoints and centroids, so a \
           feature smaller than the surrounding triangles can be missed entirely; set this to \
           about the feature's size on coarse meshes.  `nil` = no forced splitting."
        ),
        arg("intensity", "num").default(|| Value::Float(1.)).doc(
          "Exponent on the result, `ao^intensity`: above 1 deepens partially occluded areas \
           toward black while fully open surfaces stay exactly 1 (a flat bias or `lerp(ao, lo, \
           1.)` also darkens open areas); below 1 softens, 0 disables.  Equivalent to requiring \
           `intensity` independent rays to all escape."
        ),
      ]
    ),]),
  def("sdf")
    .imp(builtin_fn!(sdf, |c| match c.def_ix {
      sdf2d::SDF_PATH_DEF_IX => sdf2d::sdf_impl(c.ctx, c.arg_refs, c.args, c.kwargs),
      _ => vertex_attrs::sdf_impl(c.arg_refs, c.args, c.kwargs),
    }))
    .sigs(sigs![
      sig(
        "float",
        "Signed distance from `pos` to the surface of `mesh`: negative inside, positive outside, \
         zero on the surface.  Turns any mesh into a spatial field, so regions of another mesh \
         can be selected by modeling them — `set_attr(\"t\", |p| 1 - smoothstep(0, 0.3, sdf(band, \
         p)))` is 1 inside `band`, fading to 0 over 0.3 units outside it; combine fields with \
         `min` (union) / `max` (intersection) / `-sdf` (complement), and pair with \
         `set_attr(refine=)` so a hard edge crossing a big triangle still resolves.  Each call is \
         one BVH closest-point query plus (when signed) three ray casts.",
        args![
          arg("mesh", "mesh").doc(
            "Mesh to measure against, in world space (its transform applies).  Closed meshes get \
             a sign; for open ones use `signed=false`."
          ),
          arg("pos", "vec3").doc(
            "Query point.  Note that per-vertex callbacks (`set_attr`, `warp`) receive positions \
             in their own mesh's local space, so build a mesh at the origin (or \
             `apply_transforms` it) before masking it against a world-placed mesh."
          ),
          arg("signed", "bool").default(|| Value::Bool(true)).doc(
            "Negate the distance for points inside (crossing parity along three rays, majority \
             vote).  `false` returns the plain distance to the surface, which is also what open \
             meshes need."
          ),
        ]
      ),
      sig(
        "sdf2d",
        "Signed distance field of a 2D path as an `sdf2d`: a function of position that is \
         negative inside the path's filled area, positive outside, and zero on its outline. Open \
         subpaths have no inside, so they contribute plain (unsigned) distance; subtract a radius \
         to give them a thickness (`sdf(p) - 0.1` is a round-capped stroke).\n\nAn `sdf2d` is \
         called like a function, `f(v2(x, y))`, and can be passed anywhere a `|p: vec2|: float` \
         function is expected. Fields combine into new fields: `min(a, b)` / `union(a, b)`, \
         `max(a, b)` / `intersect(a, b)`, `a - b` / `difference(a, b)`, `xor(a, b)`, `-f` \
         (complement), `f - r` / `f + r` (grow / shrink by `r`), `abs(f)` (unsigned; `abs(f) - t` \
         is a shell), `smin` / `smax` and `smooth=` on the booleans (filleted joins), `lerp(t, a, \
         b)` (blend one shape into another), `symmetrize`, `elongate`, and `translate` / `rot` / \
         `scale` / `reflect`. A combined field is exact outside a union and inside an \
         intersection, and elsewhere never overstates the distance to the outline. `sdf_to_path` \
         turns the result back into a path with sharp corners intact.\n\nWriting `|p| min(a(p), \
         b(p))` instead gives an ordinary function: usable for textures or masks, but it can no \
         longer be turned back into a path.",
        args![
          arg("path", "path").doc(
            "Path to measure against. Lines, arcs and Bézier curves are measured exactly; lazy \
             paths (closures, `lerp_paths`, ...) are discretized first."
          ),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Which regions count as inside: evenodd, nonzero, positive, negative (or numeric \
               enum 0-3). Defaults to the path's own fill rule, else `nonzero`."
            ),
          arg("curve_angle_degrees", "num | nil")
            .default(|| Value::Nil)
            .doc(
              "Max turning angle (degrees) per segment when discretizing a lazy path; defaults to \
               the ambient curve angle. Unused for concrete paths."
            ),
        ]
      ),
    ]),
  def("closest_point")
    .imp(imp!(vertex_attrs::closest_point_impl(
      arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "vec3",
      "The point on the surface of `mesh` closest to `pos`: `pos` projected onto the mesh.  \
       `distance(pos, closest_point(mesh, pos))` is the unsigned `sdf`.  Map it over a sequence \
       to snap a path back onto a surface, e.g. `path | smooth_path_3d(0.3) -> \
       closest_point(mesh)`.  Each call is one BVH closest-point query.",
      args![
        arg("mesh", "mesh").doc("Mesh to project onto, in world space (its transform applies)."),
        arg("pos", "vec3").doc("Query point, in world space."),
      ]
    ),]),
  def("bake_texture")
    .imp(imp!(bake::bake_texture_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Bakes a 3D field into a texture over the mesh's UV atlas: for every texel, the covering \
       triangle's interpolated position and normal are passed to `fn`.\n\n- Texture synthesis \
       with mesh-space feedback: a pattern evaluated from `pos` behaves like triplanar projection \
       but is baked once; `sdf` masks, height, curvature, or baked attributes (`bake_attr` + \
       `texture_zip`) can drive the look.\n- The result is a plain texture (clamp wrap, \
       background 0): publish it with `render_texture` and assign it to a material that samples \
       mesh UVs (`useTriplanarMapping: false`).\n- Unique per mesh, so budget resolution per \
       asset. For masks prefer `bake_sdf`, for tiling textures `bake_triplanar`, for AO \
       `bake_ao_texture`.",
      args![
        arg("width", "int"),
        arg("height", "int"),
        arg(
          "fn",
          "|pos: vec3, normal: vec3, uv: vec2, x_ix: int, y_ix: int|: <num | vec2 | vec3 | vec4>"
        )
        .cb(&[
          "Surface point the texel maps to",
          "Surface normal there, interpolated across the covering triangle",
          "UV coordinate of the texel's center",
          "Column index of the texel",
          "Row index of the texel"
        ])
        .doc(
          "`|pos: vec3, normal: vec3, uv: vec2, x_ix: int, y_ix: int|: num | vec2 | vec3 | vec4`, \
           evaluated once per texel with the surface point the texel maps to (`pos` and `normal` \
           interpolated across the covering triangle; `uv` is the texel center).  Trailing params \
           may be omitted; `|pos, uv|` also works (`uv` is recognized by name).  The return type \
           sets the channel count.  The body is auto-vectorized like a `texture_zip` body \
           whenever it stays inside the supported set; mesh queries such as `sdf` fall back to \
           the per-texel interpreter."
        ),
        arg("mesh", "mesh").doc(
          "Mesh with a `uv` attribute laid out as an atlas in [0,1]² (`compute_uvs` with type \
           \"auto\"/\"unwrap\"/\"planar\"/\"cylinder\"/\"tube\" — a `strip` layout with `layout: \
           'stack'` runs past 1 and is clipped).  Texels no triangle covers are background (zero) \
           beyond the `dilate` ring."
        ),
        arg("dilate", "int").default(|| Value::Int(4)).doc(
          "Texels of edge padding around every UV island: each ring copies the nearest covered \
           texel's surface point before the callback runs, so bilinear filtering and mips at \
           island borders never pull in background.  Use ~4 for a 512-1024 atlas, more if mips go \
           deep."
        ),
        arg("transformed", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When true, `pos`/`normal` are in world space (the mesh's transform applied); default \
             local space, matching `set_attr`/`warp` callbacks."
          ),
      ]
    ),]),
  def("bake_attr")
    .imp(imp!(bake::bake_attr_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Rasterizes a per-vertex attribute over the mesh's UV atlas, linearly interpolated across \
       each triangle (direction attributes renormalized) — the companion to `bake_texture` for \
       feeding vertex data (baked AO, painted weights) into texture synthesis: `[mesh | \
       bake_texture(1024, 1024, |p| ...), mesh | bake_attr(1024, 1024, \"ao\")] | texture_zip(|c, \
       ao| c * ao)`.",
      args![
        arg("width", "int"),
        arg("height", "int"),
        arg("name", "str").doc(
          "Per-vertex attribute to rasterize (`ao` from `bake_ao`, `color`, any `set_attr` name); \
           the texture's channel count is the attribute's arity."
        ),
        arg("mesh", "mesh").doc("Mesh with a `uv` atlas, as for `bake_texture`."),
        arg("dilate", "int")
          .default(|| Value::Int(4))
          .doc("Edge padding in texels, as for `bake_texture`."),
      ]
    ),]),
  def("split_by_field")
    .imp(imp!(vertex_attrs::split_by_field_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "seq<mesh>",
      "Cuts a mesh along the `threshold` contour of a scalar field and returns `[inside, \
       outside]` — `split_by_plane` for any field.\n\n- Edges the contour crosses are split where \
       the linearly interpolated field crosses it; crossings within 2% of an endpoint snap that \
       vertex onto the contour instead of leaving a sliver. No triangle ends up on both sides.\n- \
       Pass a mask mesh as the field to carve out exactly the region it encloses, then give each \
       piece its own material or a constant `set_attr`: no transition band, no ghosting, far \
       fewer triangles than refining a step function.\n- Attributes (UVs included) ride through \
       the cut; both pieces keep the input's transform.\n- Soft, organic fields still belong with \
       `set_attr(refine=)`.",
      args![
        arg("field", "<|pos: vec3, normal: vec3|: num> | mesh")
          .cb(&[
            "Position of the surface point",
            "Surface normal at that point"
          ])
          .doc(
            "Scalar field to cut by: a callable `|pos: vec3, normal: vec3|: num` (same \
             conventions as `set_attr`), or a closed mesh, which stands for `sdf(mesh, pos)` so \
             the cut lands exactly on its surface."
          ),
        arg("mesh", "mesh"),
        arg("threshold", "num").default(|| Value::Float(0.)).doc(
          "Contour value to cut at.  Vertices with `field < threshold` are inside; 0 is the \
           surface of an `sdf` field."
        ),
        arg("refine", "num | nil").default(|| Value::Nil).doc(
          "Tolerance (in field units — world units for an `sdf`) for adaptive refinement of the \
           faces the contour crosses before cutting, so a curved boundary is followed by a \
           polyline of that accuracy instead of one chord per original triangle.  Only straddling \
           faces are refined; the rest of the mesh is untouched.  Requires a `pos`/`normal`-only \
           callback."
        ),
        arg("min_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges shorter than this (world units) are never split; defaults to 1% \
           of the mesh's bounding diagonal."
        ),
        arg("max_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges longer than this are always split first, so a region smaller than \
           the surrounding triangles can't be missed by the probes."
        ),
        arg("transformed", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When true, surface points are taken in world space (the mesh's transform applied); \
             default local space, matching `set_attr`/`warp` callbacks."
          ),
      ]
    ),]),
  def("displace")
    .imp(imp!(displace::displace_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Moves the surface along its normals by a height field — displacement mapping baked into \
       geometry, with the field given as code over 3D position rather than as a texture.\n\n- \
       Offset directions are mitered: at a crease the direction is the one that moves every \
       adjoining face out by exactly `height`, so a constant height is a true offset (a box stays \
       a box with sharp corners) and fields carry across sharp edges without tearing.\n- Vertices \
       that coincide (split UV seams, `split_seams` creases) are treated as one surface point and \
       move together, so closed meshes stay closed.\n- With `refine`, tessellation adapts to the \
       field; without it the mesh's own vertices are all the resolution there is (`tessellate` \
       first, or use `refine`).\n- A height field can't make overhangs, and where the height \
       exceeds the radius of a concave feature the surface passes through itself.  Steps in the \
       field become slopes one `min_edge` wide; use `emboss` for hard-edged raised or cut \
       regions.\n- Connectivity is preserved: closed 2-manifold in, closed 2-manifold out (unless \
       `split_seams`).\n- Attributes ride along (interpolated at splits); UVs are not re-relaxed, \
       so steep displaced slopes stretch a UV-mapped texture.",
      args![
        arg("height", "<|pos: vec3, normal: vec3|: num> | num")
          .cb(&[
            "Position of the surface point",
            "Direction the point moves along, normalized"
          ])
          .doc(
            "Height field: a callable `|pos: vec3, normal: vec3|: num` giving the distance to \
             move each surface point along its offset direction (negative cuts in), or a number \
             for a uniform offset.  `normal` is that direction, normalized.  Without `refine` the \
             callback may also take an attribute bag (`|pos, normal, {uv}|`)."
          ),
        arg("mesh", "mesh"),
        arg("refine", "num | nil").default(|| Value::Nil).doc(
          "Height tolerance (world units) for adaptive tessellation.  The field is also evaluated \
           at edge midpoints, quarter points and face centroids; wherever that differs from the \
           corners' linear interpolation by more than this, the face is bisected (longest edge \
           first, seam twins together) before anything moves.  Triangles land only where the \
           height field bends, so the output's distance from the ideal displaced surface is about \
           `refine`.  Then, as in `embed_path`, every edge crossing a crease of the height (a \
           kink or step from `abs`/`min`/`max`/`clamp`/`floor`/a conditional in the callback's \
           top level) is split exactly on it, so creases come out as crisp mesh edges, marked \
           sharp.  Requires a `pos`/`normal`-only callback."
        ),
        arg("min_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges shorter than this (world units) are never split; defaults to 1% \
           of the mesh's bounding diagonal.  This is the floor on feature size: a step or crease \
           in the field is chased down to triangles this small."
        ),
        arg("max_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges longer than this (world units) are always split first.  Probes \
           only see the field at edge midpoints, quarter points and centroids, so set this to \
           about the field's feature size on coarse meshes."
        ),
        arg("split_seams", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "As `embed_path`'s `split_seams`: when true, authors shading normals from the height \
             field itself (the base surface's normal tilted by the field's slope), so shading \
             doesn't depend on how the faces are triangulated; this removes the streaks \
             sliver-heavy input (CSG output) shows.  That needs a normal per side at creases, so \
             vertices are duplicated along the base mesh's sharp edges and the height's creases \
             and the result is NO LONGER 2-manifold (NO_WELD); intended for final render meshes.  \
             Default false: connectivity is unchanged, the height's creases are marked as sharp \
             edges, and shading is left to the render path's auto-smooth.  Requires a \
             `pos`/`normal`-only callback."
          ),
      ]
    ),]),
  def("emboss")
    .imp(imp!(displace::emboss_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Raises (or, with a negative height, sinks) the part of a surface selected by a field and \
       joins it back to the rest with walls — panels, inlays, grooves, engraved or stamped \
       shapes.\n\n- The mesh is cut exactly along the field's contour as in `split_by_field`, the \
       selected faces move along mitered normals (a region wrapping a sharp edge stays flat on \
       both faces), and each boundary edge gets a wall quad.  A closed input stays closed and \
       2-manifold; regions that only touch at a point rise separately.\n- Unlike a stepped \
       `displace` field the walls are exact and cost two triangles per boundary edge regardless \
       of height.\n- **Mask solid on a solid** (closed manifold `field` mesh, closed manifold \
       `mesh`, default `threshold`): the region is the part of the surface inside the mask, \
       bounded by the exact intersection curve, with no `refine` needed.  Only that patch is \
       moved; it is joined on with booleans, so the rest of the mesh keeps its triangulation and \
       raised regions that run into each other merge.  `refine`/`min_edge`/`max_edge` then only \
       apply to a callable height.\n- **2D path**: `mesh | surface_chart(origin) | emboss(path, \
       height, refine=…)` stamps a path drawn in flat coordinates around `origin`.  The region is \
       whatever part of the surface maps inside the path, so it can't self-overlap; its shape \
       distorts with the curvature between it and `origin`.\n- Chain calls for multi-level \
       detail; each call sees the previous result's surface.\n- Wall vertices copy the attributes \
       of the boundary they rose from, so UV-mapped textures smear down walls (triplanar \
       materials are unaffected).",
      args![
        arg("field", "<|pos: vec3, normal: vec3|: num> | mesh | path")
          .cb(&[
            "Position of the surface point",
            "Surface normal at that point"
          ])
          .doc(
            "Region to raise, as in `split_by_field`: a callable `|pos: vec3, normal: vec3|: num` \
             or a closed mask mesh standing for its `sdf`, or a filled 2D path read in the \
             surface coordinates of the `chart` attribute (signed distance to its outline).  The \
             region is where `field < threshold`."
          ),
        arg(
          "height",
          "<|pos: vec3, normal: vec3, dist: float|: num> | num"
        )
        .cb(&[
          "Position of the surface point being raised",
          "Surface normal at that point",
          "The field's value there minus `threshold`.  For a mask mesh or a path this is minus \
           the distance in from the region's edge: 0 on the edge, more negative further inside"
        ])
        .doc(
          "How far the region moves along its normals; negative cuts a recess.  A callable `|pos: \
           vec3, normal: vec3, dist: num|: num` (attribute bag allowed after those) varies it \
           over the region.  `dist` is the field's value at the point minus `threshold`: for a \
           mask mesh or a path, minus the distance in from the region's edge, so `|p, n, d| 0.2 * \
           smoothstep(0, 0.3, -d)` domes the middle and leaves the edge attached; where it \
           returns 0 on the boundary the region stays attached there, giving a ramp instead of a \
           wall."
        ),
        arg("mesh", "mesh"),
        arg("threshold", "num")
          .default(|| Value::Float(0.))
          .doc("Contour value bounding the region."),
        arg("refine", "num | nil").default(|| Value::Nil).doc(
          "Tolerance for adaptive tessellation, as `embed_path`'s `tolerance`.  The faces the \
           region's boundary crosses are refined until the boundary is followed to this accuracy \
           (field units), and with a callable `height` the region is refined until the height is \
           matched to it (world units), then every edge crossing a crease of the height (a kink \
           or step from `abs`/`min`/`max`/`clamp`/`floor`/a conditional) is split exactly on it, \
           so creases come out as crisp mesh edges.  Requires `pos`/`normal`(/`dist`)-only \
           callbacks."
        ),
        arg("min_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges shorter than this (world units) are never split; defaults to 1% \
           of the mesh's bounding diagonal.  This is the floor on feature size: a step or crease \
           in the field is chased down to triangles this small."
        ),
        arg("max_edge", "num | nil").default(|| Value::Nil).doc(
          "With `refine`, edges longer than this (world units) are always split first.  Probes \
           only see the field at edge midpoints, quarter points and centroids, so set this to \
           about the field's feature size on coarse meshes."
        ),
        arg("transformed", "bool")
          .default(|| Value::Bool(false))
          .doc("When true, the field sees world-space points (the mesh's transform applied)."),
        arg("tag", "str | nil").default(|| Value::Nil).doc(
          "Name of a scalar vertex attribute to write: 1 on the moved region, 0 on the rest.  \
           Walls run 0 at the base to 1 at the top; in the mask-solid form they are 1 throughout \
           and only the base contour sits at 0.5.  Use it to give the region its own look: \
           `split_by_field(|p, n, {tag}| 0.5 - tag)` for a separate material, or `stackIndexAttr` \
           on a texture stack."
        ),
        arg("chart", "str")
          .default(|| Value::String("chart".to_owned()))
          .doc(
            "Vec2 vertex attribute a path `field` is read in: `surface_chart`'s by default, or \
             any other 2D parameterization such as `\"uv\"`."
          ),
      ]
    ),]),
  def("surface_chart")
    .imp(imp!(displace::surface_chart_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "mesh",
      "Gives every vertex flat 2D coordinates measured along the surface from `origin`, as if the \
       surface around it were unrolled onto a plane: distance from (0, 0) is roughly the walking \
       distance from `origin`, direction is the heading you'd set out in.\n\n- A local \
       alternative to UV unwrapping: no seams or islands to manage, exact on flat and developable \
       regions, and increasingly distorted the more curvature lies between a point and `origin`.  \
       Good for stamps and decals a few feature-sizes across; not a global parameterization (far \
       sides of a closed shape get folded, overlapping coordinates).\n- Coordinates are in the \
       mesh's own units, so a path drawn 1 unit wide lands 1 unit wide near `origin`.\n- Vertices \
       not connected to `origin` get a far-away coordinate.\n- Use with `emboss(path, …)`, or \
       read it in any attribute-bag callback: `|p, n, {chart}|`.",
      args![
        arg("origin", "vec3")
          .doc("Point (local space) that maps to (0, 0); the nearest vertex's surface is used."),
        arg("mesh", "mesh"),
        arg("up", "vec3")
          .default(|| Value::Vec3(Vec3::new(0., 1., 0.)))
          .doc(
            "Direction whose projection onto the surface at `origin` becomes +y; +x is to its \
             right seen from outside."
          ),
        arg("name", "str")
          .default(|| Value::String("chart".to_owned()))
          .doc("Vec2 vertex attribute to write."),
      ]
    ),]),
  def("bake_sdf")
    .imp(imp!(bake::bake_sdf_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Signed distance to `mask` at every texel of the mesh's UV atlas, as a 1-channel texture \
       clamped to ±`max_dist`.\n\n- The fast way to get a mask map: follow with `smoothstep` / \
       `texture_invert` instead of calling `sdf` inside a `bake_texture` closure (which can't \
       vectorize).\n- Exploits the field being 1-Lipschitz: blocks of texels far from the surface \
       are filled without a query, blocks off the surface take the centre's sign, so cost scales \
       with the contour length rather than the atlas area.\n- Distances upsample cleanly, so bake \
       at half resolution and `resize` up.",
      args![
        arg("width", "int"),
        arg("height", "int"),
        arg("mask", "mesh").doc("Mesh to measure distance to (world space; closed for a sign)."),
        arg("mesh", "mesh").doc("Mesh with a `uv` atlas to bake over, as for `bake_texture`."),
        arg("max_dist", "num").default(|| Value::Float(1.)).doc(
          "Distances are clamped to ±`max_dist`, and texels provably farther than that are filled \
           without a query — keep it near the widest falloff you'll derive from the result."
        ),
        arg("signed", "bool")
          .default(|| Value::Bool(true))
          .doc("Negative inside `mask`, as `sdf`; `false` for open masks."),
        arg("dilate", "int")
          .default(|| Value::Int(4))
          .doc("Texels of edge padding around every UV island, as for `bake_texture`."),
        arg("transformed", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When true, surface points are taken in world space (the mesh's transform applied); \
             default local space, matching `set_attr`/`warp` callbacks."
          ),
      ]
    ),]),
  def("bake_triplanar")
    .imp(imp!(bake::bake_triplanar_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Bakes a tiling texture onto the mesh's UV atlas with the same triplanar projection the \
       runtime triplanar material uses (in local space unless `transformed` is set, where the \
       material defaults to world space) — but once, into a unique texture the material then \
       reads with plain mesh UVs (`useTriplanarMapping: false`).\n\n- Per texel: taps on the yz / \
       zx / xy planes through the surface point at `pos * scale`, blended by the normal raised to \
       `sharpness`; the mip level follows each face's texel footprint.\n- Patterns stay seamless \
       and world-aligned on any unwrap, and the result composes with `texture_zip` / `composite` \
       / masks like any other texture.\n- Author the tiling texture in texture mode; this is just \
       how it meets the mesh.",
      args![
        arg("width", "int"),
        arg("height", "int"),
        arg("texture", "texture").doc(
          "Tiling texture to project (its own wrap mode applies; mips are built for minified \
           footprints)."
        ),
        arg("mesh", "mesh").doc("Mesh with a `uv` atlas to bake over, as for `bake_texture`."),
        arg("scale", "num").default(|| Value::Float(1.)).doc(
          "Texture repeats per world unit — the same meaning as a triplanar material's `uvScale`."
        ),
        arg("sharpness", "num").default(|| Value::Float(4.)).doc(
          "Exponent on the per-axis normal weights; higher = narrower blend bands between the \
           three projections."
        ),
        arg("dilate", "int")
          .default(|| Value::Int(4))
          .doc("Texels of edge padding around every UV island, as for `bake_texture`."),
        arg("transformed", "bool")
          .default(|| Value::Bool(false))
          .doc(
            "When true, surface points are taken in world space (the mesh's transform applied); \
             default local space, matching `set_attr`/`warp` callbacks."
          ),
      ]
    ),]),
  def("bake_decal")
    .imp(imp!(bake::bake_decal_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Projects a stamp texture onto the mesh's UV atlas through a world-space transform, \
       returning a texture with an alpha channel (coverage × the stamp's own alpha) ready for \
       `composite(decal, base)`.\n\n- Places an emblem, sign, or wear mark at a spot on a \
       surface, independent of the base texture and of any mask fields.\n- Texels outside the \
       stamp's footprint, beyond `depth`, or on back-facing surfaces stay transparent.",
      args![
        arg("width", "int"),
        arg("height", "int"),
        arg("stamp", "texture")
          .doc("Texture to project: 1, 3, or 4 channels; a 4th channel is used as alpha."),
        arg("mesh", "mesh").doc("Mesh with a `uv` atlas to bake over, as for `bake_texture`."),
        arg("transform", "mat4 | nil").default(|| Value::Nil).doc(
          "Placement of the stamp in WORLD space: maps its centred unit square in the local XY \
           plane (normal +Z) to the scene, e.g. `mat4() | trans(3, 0.3, -2) | rot(-pi / 2, 0, \
           0.3) | scale(4)` lays a 4-unit stamp on a floor at (3, -2).  Composes with gizmos.  \
           `nil` = identity."
        ),
        arg("depth", "num | nil").default(|| Value::Nil).doc(
          "Only surfaces within this distance of the stamp plane along its normal receive it; \
           `nil` = unlimited."
        ),
        arg("two_sided", "bool")
          .default(|| Value::Bool(false))
          .doc("Also project onto surfaces facing away from the stamp normal."),
        arg("dilate", "int")
          .default(|| Value::Int(4))
          .doc("Texels of edge padding around every UV island, as for `bake_texture`."),
      ]
    ),]),
  def("bake_ao_texture")
    .imp(imp!(bake::bake_ao_texture_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "texture",
      "Ambient occlusion baked per TEXEL of the mesh's UV atlas, as a 1-channel texture (1 = \
       open, 0 = buried): the same cosine-weighted hemisphere rays as `bake_ao`, cast from every \
       texel's interpolated position and normal, so crevices narrower than a triangle resolve — \
       which rasterizing a per-vertex `bake_ao` with `bake_attr` never can.\n\nSampling is \
       adaptive and unbiased:\n- texels with nothing above their tangent plane cast no rays;\n- a \
       strided probe of max(8, samples/4) rays runs everywhere else;\n- the remaining rays are \
       spent only where the probe's 3×3 neighbourhood is neither all-open nor all-buried, and \
       every ray counts toward the estimate;\n- per-texel rotations follow a low-discrepancy \
       sequence, so the residual noise is high-frequency.\n\nFinish with `blur_atlas(2, mesh)` \
       (seam-safe) and bake at a quarter of the albedo's resolution, then `resize` up — the field \
       is smooth.",
      args![
        arg("width", "int"),
        arg("height", "int"),
        arg("mesh", "mesh").doc("Mesh with a `uv` atlas to bake over, as for `bake_texture`."),
        arg("samples", "int").default(|| Value::Int(32)).doc(
          "Rays per texel.  Estimator noise falls as ~0.34/samples^0.75 (RMS 0.025 at 32, 0.009 \
           at 128); for a smooth map prefer fewer samples at a lower resolution plus \
           `blur`/`resize`, since AO is low-frequency."
        ),
        arg("max_dist", "num | nil").default(|| Value::Nil).doc(
          "Ignore hits farther than this (world units) for local occlusion; `nil` = unlimited.  A \
           finite value also lets texels with nothing above their tangent plane skip their rays \
           entirely."
        ),
        arg("occluders", "seq<mesh> | mesh | nil")
          .default(|| Value::Nil)
          .doc("Other meshes that block rays in addition to `mesh` itself (world space)."),
        arg("bias", "num | nil").default(|| Value::Nil).doc(
          "Ray-origin offset along the normal to avoid self-hits; defaults to 1e-4 of the mesh's \
           bounding diagonal."
        ),
        arg("dilate", "int")
          .default(|| Value::Int(4))
          .doc("Texels of edge padding around every UV island, as for `bake_texture`."),
        arg("intensity", "num").default(|| Value::Float(1.)).doc(
          "Exponent on the result, `ao^intensity`: above 1 deepens partially occluded areas \
           toward black while fully open surfaces stay exactly 1 (a flat bias or `lerp(ao, lo, \
           1.)` also darkens open areas); below 1 softens, 0 disables.  Equivalent to requiring \
           `intensity` independent rays to all escape."
        ),
      ]
    ),]),
  def("blur_atlas")
    .imp(imp!(bake::blur_atlas_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Blurs an atlas texture along the SURFACE instead of across the image.\n\n- Each texel \
       averages its window weighted by a Gaussian of 3D distance (from the baked position buffer) \
       and by normal agreement, so texels on the far side of a UV seam (adjacent in the atlas, \
       distant on the mesh), across a crease, or in the background contribute nothing.\n- The \
       denoiser for `bake_ao_texture` (`ao | blur_atlas(2, mesh)`), and a seam-safe smoothing for \
       any baked map.\n- Cost is texels × (2·radius+1)².",
      args![
        arg("radius", "num").doc(
          "Blur radius in texels of the atlas; the Gaussian's width is this many texels of \
           surface distance, so it stays consistent across islands of different texel density."
        ),
        arg("mesh", "mesh").doc(
          "The mesh whose `uv` atlas the texture was baked over (dims must match the texture)."
        ),
        arg("texture", "texture")
          .doc("A texture baked over that atlas (`bake_ao_texture`, `bake_sdf`, any `bake_*`)."),
        arg("dilate", "int")
          .default(|| Value::Int(4))
          .doc("Edge padding used when the texture was baked, as for `bake_texture`."),
      ]
    ),]),
  def("set_material")
    .imp(imp!(set_material_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(30)])
    .sigs(sigs![sig(
      "mesh",
      "Sets the material for a mesh",
      args![
        arg("material", "material | str | map").doc(
          "A `Material` value, the name of a material defined in the material editor, or a map of \
           properties as accepted by `material`"
        ),
        arg("mesh", "mesh"),
      ]
    ),]),
  def("set_default_material")
    .imp(imp!(set_default_material_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "nil",
      "Sets the default material for all meshes that do not have a specific material set",
      args![arg("material", "material | str | map").doc(
        "A `Material` value, the name of a material defined in the material editor, or a map of \
         properties as accepted by `material`"
      ),]
    ),]),
  def("library_texture")
    .imp(builtin_fn!(library_texture, |c| {
      let id = c.arg(0).as_int().unwrap();
      let id =
        u32::try_from(id).map_err(|_| ErrorStack::new(format!("Invalid texture id: {id}")))?;
      Ok(Value::Sampler(Rc::new(Sampler::Library(id))))
    }))
    .sigs(sigs![sig(
      "sampler",
      "References a texture from the texture library as a `sampler` for use in material texture \
       slots.  The pixels aren't loaded.",
      args![arg("id", "int").doc("Numeric ID of a texture in the texture library"),]
    ),]),
  def("material")
    .imp(builtin_fn!(material, |c| {
      let props = c.arg(0).as_map().unwrap();
      Ok(Value::Material(Rc::new(Material::define(c.ctx, props)?)))
    }))
    .sigs(sigs![sig(
      "material",
      "Defines a material entirely in code; unspecified properties take their defaults.\n\nTo \
       adjust a material from the material editor instead, import it and use `with`.",
      args![arg("props", "map").doc(
        "Material properties, using the same names as the material editor (`color`, `roughness`, \
         `metalness`, `colorShader`, ...).  `type` is \"physical\" (default) or \"basic\".  \
         Colors are linear vec3s (e.g. from `srgb`) or `0xRRGGBB` sRGB ints."
      ),]
    ),]),
  def("with")
    .imp(builtin_fn!(with, |c| {
      let overrides = c.arg(0).as_map().unwrap();
      let material = c.arg_refs[1]
        .resolve(c.args, c.kwargs)
        .as_material(c.ctx)
        .unwrap()?;
      Ok(Value::Material(Rc::new(material.with(c.ctx, overrides)?)))
    }))
    .sigs(sigs![sig(
      "material",
      "Returns a copy of a material with some properties overridden.  The result stays linked to \
       its base, so edits made in the material editor still apply live.\n\n`import { default } \
       from \"materials\"` then `default | with({ metalness: 0.9 })`.",
      args![
        arg("overrides", "map").doc(
          "Properties to override, as accepted by `material`.  A `nil` value removes an earlier \
           override."
        ),
        arg("material", "material | str"),
      ]
    ),]),
  def("set_sharp_angle_threshold")
    .imp(builtin_fn!(set_sharp_angle_threshold, |_c| {
      threshold_directive_impl("set_sharp_angle_threshold")
    }))
    .sigs(sigs![sig(
      "nil",
      "Sets the sharp angle threshold for computing auto-smooth-shaded normals (specified in \
       degrees).  If the angle between two adjacent faces is greater than this angle, the edge \
       will be considered sharp.\n\nThis is a composition-wide directive, not a runtime call: it \
       is read before anything evaluates and applies to every node and tab, wherever it appears \
       in the source.  It must be a top-level statement in the root node of the main tab, take a \
       single literal number, and appear at most once; anything else is an error.  Use per-call \
       kwargs like `compute_normals(mesh, angle)` for finer-grained control.",
      args![arg("angle_degrees", "num")
        .doc("The angle at which edges are considered sharp, in degrees"),]
    ),]),
];

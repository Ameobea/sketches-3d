use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[
  def("vec2")
    .imp(imp!(vec2_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["v2"])
    .sigs(sigs![
      sig(
        "vec2",
        "Creates a Vec2 given x, y",
        args![arg("x", "num"), arg("y", "num"),]
      ),
      sig(
        "vec2",
        "Creates a Vec2 with both components set to `value`",
        args![arg("value", "num"),]
      ),
      sig(
        "texture",
        "Builds a 2-channel texture from 1-channel textures and/or constants",
        args![arg("x", "texture | num"), arg("y", "texture | num"),]
      ),
      sig(
        "texture",
        "Splats a 1-channel texture into a 2-channel texture (zero-copy)",
        args![arg("x", "texture"),]
      ),
    ]),
  def("vec3")
    .imp(imp!(vec3_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["v3"])
    .sigs(sigs![
      sig(
        "vec3",
        "Creates a Vec3 given x, y, z",
        args![arg("x", "num"), arg("y", "num"), arg("z", "num"),]
      ),
      sig(
        "vec3",
        "Creates a Vec3 from a Vec2 and a z component",
        args![arg("xy", "vec2"), arg("z", "num"),]
      ),
      sig(
        "vec3",
        "Creates a Vec3 from an x component and a Vec2",
        args![arg("x", "num"), arg("yz", "vec2"),]
      ),
      sig(
        "vec3",
        "Creates a Vec3 with all components set to `value`",
        args![arg("value", "num"),]
      ),
      sig(
        "texture",
        "Builds a 3-channel texture from 1-channel textures and/or constants",
        args![
          arg("x", "texture | num"),
          arg("y", "texture | num"),
          arg("z", "texture | num"),
        ]
      ),
      sig(
        "texture",
        "Splats a 1-channel texture into a 3-channel texture (zero-copy)",
        args![arg("x", "texture"),]
      ),
    ]),
  def("vec4")
    .imp(imp!(vec4_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["v4"])
    .sigs(sigs![
      sig(
        "vec4",
        "Creates a Vec4 given x, y, z, w",
        args![
          arg("x", "num"),
          arg("y", "num"),
          arg("z", "num"),
          arg("w", "num"),
        ]
      ),
      sig(
        "vec4",
        "Creates a Vec4 from a Vec3 and a w component",
        args![arg("xyz", "vec3"), arg("w", "num"),]
      ),
      sig(
        "vec4",
        "Creates a Vec4 from two Vec2s",
        args![arg("xy", "vec2"), arg("zw", "vec2"),]
      ),
      sig(
        "vec4",
        "Creates a Vec4 with all components set to `value`",
        args![arg("value", "num"),]
      ),
      sig(
        "texture",
        "Builds a 4-channel texture from 1-channel textures and/or constants",
        args![
          arg("x", "texture | num"),
          arg("y", "texture | num"),
          arg("z", "texture | num"),
          arg("w", "texture | num"),
        ]
      ),
      sig(
        "texture",
        "Splats a 1-channel texture into a 4-channel texture (zero-copy)",
        args![arg("x", "texture"),]
      ),
      sig(
        "vec4",
        "Creates a Vec4 from an x component and a Vec3",
        args![arg("x", "num"), arg("yzw", "vec3"),]
      ),
      sig(
        "vec4",
        "Creates a Vec4 from a Vec2 and z, w components",
        args![arg("xy", "vec2"), arg("z", "num"), arg("w", "num"),]
      ),
      sig(
        "vec4",
        "Creates a Vec4 from an x component, a Vec2 and a w component",
        args![arg("x", "num"), arg("yz", "vec2"), arg("w", "num"),]
      ),
      sig(
        "vec4",
        "Creates a Vec4 from x, y components and a Vec2",
        args![arg("x", "num"), arg("y", "num"), arg("zw", "vec2"),]
      ),
    ]),
  def("float")
    .imp(imp!(float_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "float",
      "Converts a value to a float; a bool gives `1.` or `0.`",
      args![arg("value", "num | bool | str"),]
    ),]),
  def("int")
    .imp(imp!(int_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "int",
      "Converts a value to an int",
      args![arg("value", "num | str"),]
    ),]),
  def("str")
    .imp(imp!(str_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["string"])
    .sigs(sigs![sig(
      "str",
      "Converts a value to a string.\n\nFor simple types like numbers and booleans, this performs \
       the basic conversion as you'd expect.  For more complicated or internal types like meshes, \
       lights, sequences, etc., the format is not defined and may change at a later time.",
      args![arg("value", "any"),]
    ),]),
  def("print")
    .imp(builtin_fn!(print, |c| {
      print_impl(c.ctx, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "nil",
      "Prints all provided args and kwargs to the console",
      args![arg("", "any"),]
    ),]),
  def("render")
    .imp(imp!(render_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "nil",
        "Renders a mesh to the scene",
        args![
          arg("mesh", "mesh"),
          arg("attrs", "seq<str> | nil").default(|| Value::Nil).doc(
            "Names of custom per-vertex attributes (see `set_attr`) to export as GPU vertex \
             attributes, in addition to the well-known `uv`, `tangent`, and `color` which always \
             export.  Each named attribute must exist on the mesh.  Rarely needed: attributes \
             declared in the vertex attrs of the mesh's material export automatically and are \
             readable in its shader slots as `v_<name>`."
          ),
        ]
      ),
      sig(
        "nil",
        "Renders a light to the scene",
        args![arg("light", "light"),]
      ),
      sig(
        "nil",
        "Renders a sequence of entities to the scene.  The sequence can contain a heterogeneous \
         mix of meshes, lights, and paths (`Seq<Vec3>` or `Seq<Vec2>`).  `Vec2` paths are \
         rendered in the XZ plane.  Each entity will be rendered separately.",
        args![
          arg("meshes", "seq").doc(
            "Either:\n - `Seq<Mesh | Light | Seq<Vec3 | Vec2>>` of objects to render to the \
             scene, or\n - `Seq<Vec3>` of points representing a path to render, or\n - \
             `Seq<Vec2>` of 2D points representing a path to render in the XZ plane"
          ),
          arg("attrs", "seq<str> | nil").default(|| Value::Nil).doc(
            "Names of custom per-vertex attributes (see `set_attr`) to export as GPU vertex \
             attributes, in addition to the well-known `uv`, `tangent`, and `color` which always \
             export.  Each named attribute must exist on the mesh.  Rarely needed: attributes \
             declared in the vertex attrs of the mesh's material export automatically and are \
             readable in its shader slots as `v_<name>`."
          ),
        ]
      ),
      sig(
        "nil",
        "Renders a path in the XZ plane, one polyline per subpath, flattened at the ambient curve \
         tolerance. The resulting 2D positions are projected onto the XZ plane (y=0).",
        args![arg("path", "path").doc("A path to render as a closed path in the XZ plane"),]
      ),
    ]),
  def("gizmo")
    .imp(imp!(gizmo_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .aliases(&["giz"])
    .sigs(sigs![sig(
      "vec3",
      "A viewport-draggable `vec3` handle. Interactive only inside the Geotoy editor; everywhere \
       else (level loader, tests) it returns the stored baked value, or the `default`/zero when \
       unset.",
      args![
        arg("name", "str")
          .default(|| Value::Nil)
          .doc("Stable handle id, scoped to the node. Omit for a positional `@N` id."),
        arg("origin", "vec3")
          .default(|| Value::Vec3(Vec3::zeros()))
          .doc("Node-local anchor where the handle is drawn in the viewport."),
        arg("absolute", "bool").default(|| Value::Bool(false)).doc(
          "If true the returned value is the handle position itself; otherwise it's the drag \
           offset from `origin` (zero until dragged)."
        ),
        arg("default", "vec3")
          .default(|| Value::Nil)
          .doc("Value to return when no value has been stored for this handle."),
        arg("ghost", "bool").default(|| Value::Nil).doc(
          "Override ghost rendering for this handle: `nil` follows the global Geotoy setting; \
           `true`/`false` force it on/off."
        ),
      ]
    ),]),
  def("gizmo2d")
    .imp(imp!(gizmo2d_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .aliases(&["giz2d"])
    .sigs(sigs![sig(
      "vec2",
      "A viewport-draggable `vec2` handle restricted to two axes (default XZ, the ground plane). \
       Like `gizmo` but the live gizmo only exposes the two chosen axes.",
      args![
        arg("name", "str")
          .default(|| Value::Nil)
          .doc("Stable handle id, scoped to the node. Omit for a positional `@N` id."),
        arg("origin", "vec3")
          .default(|| Value::Vec3(Vec3::zeros()))
          .doc("Node-local anchor where the handle is drawn in the viewport."),
        arg("absolute", "bool").default(|| Value::Bool(false)).doc(
          "If true the returned value is the handle position itself; otherwise it's the drag \
           offset from `origin` (zero until dragged)."
        ),
        arg("default", "vec2")
          .default(|| Value::Nil)
          .doc("Value to return when no value has been stored for this handle."),
        arg("axes", "str").default(|| Value::Nil).doc(
          "Which two axes are draggable, e.g. \"xz\" (default), \"xy\", \"yz\". The returned \
           `vec2` maps to these axes in order."
        ),
        arg("ghost", "bool").default(|| Value::Nil).doc(
          "Override ghost rendering for this handle: `nil` follows the global Geotoy setting; \
           `true`/`false` force it on/off."
        ),
      ]
    ),]),
  def("gizmo1d")
    .imp(imp!(gizmo1d_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .aliases(&["giz1d"])
    .sigs(sigs![sig(
      "float",
      "A viewport-draggable `num` handle restricted to a single axis (default Y). Like `gizmo` \
       but the live gizmo only exposes one axis.",
      args![
        arg("name", "str")
          .default(|| Value::Nil)
          .doc("Stable handle id, scoped to the node. Omit for a positional `@N` id."),
        arg("origin", "vec3")
          .default(|| Value::Vec3(Vec3::zeros()))
          .doc("Node-local anchor where the handle is drawn in the viewport."),
        arg("absolute", "bool").default(|| Value::Bool(false)).doc(
          "If true the returned value is the handle position itself; otherwise it's the drag \
           offset from `origin` (zero until dragged)."
        ),
        arg("default", "num")
          .default(|| Value::Nil)
          .doc("Value to return when no value has been stored for this handle."),
        arg("axis", "str")
          .default(|| Value::Nil)
          .doc("Which axis is draggable: \"x\", \"y\" (default), or \"z\"."),
        arg("ghost", "bool").default(|| Value::Nil).doc(
          "Override ghost rendering for this handle: `nil` follows the global Geotoy setting; \
           `true`/`false` force it on/off."
        ),
      ]
    ),]),
  def("gizmo_transform")
    .imp(imp!(gizmo_transform_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .aliases(&["transform_gizmo", "giz_tfn"])
    .sigs(sigs![sig(
      "mat4",
      "A viewport-draggable `mat4` transform handle (absolute). Consume it with `apply_mat4`. \
       Returns the stored baked transform, or the `default`/identity when unset.",
      args![
        arg("name", "str")
          .default(|| Value::Nil)
          .doc("Stable handle id, scoped to the node. Omit for a positional `@N` id."),
        arg("default", "mat4")
          .default(|| Value::Nil)
          .doc("Transform to return when no value has been stored for this handle."),
        arg("ghost", "bool").default(|| Value::Nil).doc(
          "Override ghost rendering for this handle: `nil` follows the global Geotoy setting; \
           `true`/`false` force it on/off."
        ),
      ]
    ),]),
  def("input_float")
    .imp(builtin_fn!(input_float, |c| {
      input_numeric_impl(c.ctx, c.arg_refs, c.args, c.kwargs, false)
    }))
    .sigs(sigs![sig(
      "float",
      "A panel-driven `num` control (slider by default). Interactive in the Geotoy editor and \
       injectable from level defs; elsewhere returns the stored value, or `default`/zero when \
       unset.",
      args![
        arg("name", "str")
          .doc("Stable control id, scoped to the node. Also the default panel label."),
        arg("min", "num")
          .default(|| Value::Nil)
          .doc("Slider minimum."),
        arg("max", "num")
          .default(|| Value::Nil)
          .doc("Slider maximum."),
        arg("step", "num")
          .default(|| Value::Nil)
          .doc("Slider step; omit for continuous."),
        arg("default", "num")
          .default(|| Value::Nil)
          .doc("Value returned when the control is unset."),
        arg("label", "str")
          .default(|| Value::Nil)
          .doc("Display label override; defaults to `name`."),
        arg("style", "str")
          .default(|| Value::Nil)
          .doc("Widget style: \"slider\" (default), \"entry\", or \"knob\"."),
      ]
    ),]),
  def("input_int")
    .imp(builtin_fn!(input_int, |c| {
      input_numeric_impl(c.ctx, c.arg_refs, c.args, c.kwargs, true)
    }))
    .sigs(sigs![sig(
      "int",
      "A panel-driven integer control (rounded slider). Injectable from level defs; returns the \
       stored value, or `default`/zero when unset.",
      args![
        arg("name", "str")
          .doc("Stable control id, scoped to the node. Also the default panel label."),
        arg("min", "num")
          .default(|| Value::Nil)
          .doc("Slider minimum."),
        arg("max", "num")
          .default(|| Value::Nil)
          .doc("Slider maximum."),
        arg("step", "num")
          .default(|| Value::Nil)
          .doc("Slider step; defaults to 1 in the panel."),
        arg("default", "num")
          .default(|| Value::Nil)
          .doc("Value returned when the control is unset."),
        arg("label", "str")
          .default(|| Value::Nil)
          .doc("Display label override; defaults to `name`."),
        arg("style", "str")
          .default(|| Value::Nil)
          .doc("Widget style: \"slider\" (default), \"entry\", or \"knob\"."),
      ]
    ),]),
  def("input_bool")
    .imp(imp!(input_bool_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "bool",
      "A panel-driven checkbox `bool` control. Returns the stored value, or `default`/false when \
       unset.",
      args![
        arg("name", "str")
          .doc("Stable control id, scoped to the node. Also the default panel label."),
        arg("default", "bool")
          .default(|| Value::Nil)
          .doc("Value returned when the control is unset."),
        arg("label", "str")
          .default(|| Value::Nil)
          .doc("Display label override; defaults to `name`."),
      ]
    ),]),
  def("input_color")
    .imp(imp!(input_color_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "vec3",
      "A panel-driven color picker; returns the chosen color as an RGB `vec3`. Returns the stored \
       value, or `default`/black when unset.",
      args![
        arg("name", "str")
          .doc("Stable control id, scoped to the node. Also the default panel label."),
        arg("default", "vec3")
          .default(|| Value::Nil)
          .doc("RGB color returned when the control is unset."),
        arg("label", "str")
          .default(|| Value::Nil)
          .doc("Display label override; defaults to `name`."),
      ]
    ),]),
  def("input_select")
    .imp(imp!(input_select_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "str",
      "A panel-driven dropdown; returns the chosen option as a `string`. An injected/stored value \
       not in `options` falls back to `default` or the first option.",
      args![
        arg("name", "str")
          .doc("Stable control id, scoped to the node. Also the default panel label."),
        arg("options", "seq").doc("The selectable string options."),
        arg("default", "str")
          .default(|| Value::Nil)
          .doc("Option returned when unset; defaults to the first option."),
        arg("label", "str")
          .default(|| Value::Nil)
          .doc("Display label override; defaults to `name`."),
      ]
    ),]),
  def("input_spline")
    .imp(imp!(input_spline_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<vec3>",
      "An interactively-editable sequence of vec3 control points (a polyline/spline). Edited in \
       the viewport in Geotoy and the level editor; injectable from level defs. Returns the \
       stored points, or `default`/empty when unset. Feed into `extrude_pipe`, `fillet_path_3d`, \
       `catmull_rom_3d`, etc.",
      args![
        arg("name", "str")
          .doc("Stable control id, scoped to the node. Also the default panel label."),
        arg("default", "seq")
          .default(|| Value::Nil)
          .doc("Sequence of vec3 control points returned when the control is unset."),
        arg("label", "str")
          .default(|| Value::Nil)
          .doc("Display label override; defaults to `name`."),
      ]
    ),]),
  def("input_ramp")
    .imp(builtin_fn!(input_ramp, |c| {
      ramp::input_ramp_impl(c.ctx, c.arg_refs, c.args, c.kwargs, false)
    }))
    .sigs(sigs![sig(
      "fn",
      "An interactively-editable scalar transfer function; returns the same callable `|x: float|: \
       float` that `ramp` builds. Edited as a curve/stop list in the controls panel.",
      args![
        arg("name", "str")
          .doc("Stable control id, scoped to the node. Also the default panel label."),
        arg("default", "seq | fn").doc(
          "A `ramp` stop list (any of its forms) or a built `ramp(...)` value. Named easings only \
           — closures can't be edited in the panel."
        ),
        arg("label", "str")
          .default(|| Value::Nil)
          .doc("Display label override; defaults to `name`."),
      ]
    ),]),
  def("input_color_ramp")
    .imp(builtin_fn!(input_color_ramp, |c| {
      ramp::input_ramp_impl(c.ctx, c.arg_refs, c.args, c.kwargs, true)
    }))
    .sigs(sigs![sig(
      "fn",
      "An interactively-editable color gradient; returns the same callable `|x: float|: vec3` \
       that `color_ramp` builds. Edited via a gradient bar with draggable stops in the controls \
       panel.",
      args![
        arg("name", "str")
          .doc("Stable control id, scoped to the node. Also the default panel label."),
        arg("default", "seq | fn").doc(
          "A `color_ramp` stop list (vec3 linear-RGB values; any of its forms) or a built \
           `color_ramp(...)` value. Stop-list defaults get `color_ramp`'s defaults (oklab, \
           clamp). Named easings only."
        ),
        arg("label", "str")
          .default(|| Value::Nil)
          .doc("Display label override; defaults to `name`."),
      ]
    ),]),
  def("render_path")
    .imp(imp!(render_path_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .aliases(&["path_render"])
    .sigs(sigs![sig(
      "nil",
      "Renders a path in the XZ plane, one polyline per subpath. Both concrete and lazy paths use \
       the ambient curve-angle tolerance; `resolution` controls initial probe density for lazy \
       paths.",
      args![
        arg("path", "path").doc("The path to render."),
        arg("resolution", "int").default(|| Value::Int(1000)).doc(
          "Initial uniform probe count for lazy paths; known boundaries and adaptive refinement \
           add samples as needed."
        ),
      ]
    ),]),
  def("len")
    .imp(imp!(len_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .aliases(&["length", "mag", "magnitude"])
    .sigs(sigs![
      sig(
        "float",
        "Returns the length/magnitude of a Vec3",
        args![arg("v", "vec3"),]
      ),
      sig(
        "float",
        "Returns the length/magnitude of a Vec2",
        args![arg("v", "vec2"),]
      ),
      sig(
        "int",
        "Returns the number of unicode characters in a string",
        args![arg("v", "str"),]
      ),
      sig(
        "int",
        "Returns the number of elements in a sequence.  This will fully evaluate the sequence \
         unless its length is known up front, in which case `map` callbacks are not run (so their \
         side effects are skipped).  Calling this with an infinite sequence will result in the \
         program hanging or crashing.",
        args![arg("v", "seq"),]
      ),
      sig(
        "int",
        "Returns the number of vertices in a mesh",
        args![arg("m", "mesh"),]
      ),
      sig(
        "texture",
        "Per-texel length/magnitude of a texture's channel vector, producing a 1-channel texture",
        args![arg("v", "texture"),]
      ),
      sig(
        "float",
        "Returns the length/magnitude of a Vec4",
        args![arg("v", "vec4"),]
      ),
      sig(
        "int",
        "Returns the number of entries in a map",
        args![arg("m", "map"),]
      ),
      sig(
        "float",
        "Total arc length of a path over all its subpaths. Lazy paths are measured by sampling.",
        args![arg("path", "path")
          .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),]
      ),
    ]),
  def("assert")
    .imp(imp!(assert_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "nil",
      "Raises an error if `condition` is false, optionally including `message` in the error",
      args![
        arg("condition", "bool"),
        arg("message", "str")
          .default(|| Value::String("Assertion failed".to_string()))
          .doc("Optional message to include in the error if the assertion fails"),
      ]
    ),]),
];

use std::f32::consts::PI;

use super::prelude::*;
use crate::builtins::*;

const ALPHA_WRAP_2D_DOC_1: &str = "Computes a 2D alpha-wrap of a path: a simple, hole-aware outline that strictly encloses every segment of the input, roughly `offset` away from it, with concavities narrower than `alpha` filled in.  Think of it as a concave hull of the strokes and filled regions of the path.  Overlapping or self-intersecting subpaths and open strokes are all fine as input.  The output is a polyline path (no continuous curve detail) with holes represented as nested subpaths under even-odd filling.\n\nFor more details, see here: https://doc.cgal.org/latest/Alpha_wrap_2/index.html";

const ALPHA_WRAP_2D_DOC_2: &str = "Computes a 2D alpha-wrap of a set of points: a simple, hole-aware outline enclosing all of them, roughly `offset` away from the outermost points, with gaps narrower than `alpha` closed over.  Useful for blob-like silhouettes around scattered points.  The output is a polyline path with holes represented as nested subpaths under even-odd filling.\n\nFor more details, see here: https://doc.cgal.org/latest/Alpha_wrap_2/index.html";

pub const DEFS: &[FnDef] = &[
  def("fit_path")
    .imp(imp!(path_raster::fit_path_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "path",
      "Uniformly scales and translates a 2D path so its bounding box fits inside `[pad, 1-pad]²`, \
       filling the longer axis and centering the shorter one.  Aspect ratio is preserved.  The \
       usual first step before `rasterize_path` / `path_sdf` / `path_uv` for glyphs, traced SVGs, \
       or anything authored in arbitrary units.\n\nUses the exact analytic bounding box when \
       available (see `path_aabb`), falling back to the discretized outline for black-box \
       samplers or arcs under non-uniform transforms.",
      args![
        arg("path", "path").doc("A 2D path."),
        arg("pad", "num")
          .default(|| Value::Float(0.))
          .doc("Padding on every side as a fraction of the unit square, in [0, 0.5)."),
      ]
    ),]),
  def("path_aabb")
    .imp(imp!(path_aabb_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<vec2>",
      "Returns the exact axis-aligned bounding box of a 2D path as a 2-element sequence `[mins, \
       maxs]` of Vec2 corners.\n\nThe bound is computed analytically from the path's line \
       segments, beziers, and arcs (exact modulo floating-point rounding), not from a polyline \
       discretization. Any transforms applied to the path are baked in. Errors if the path is \
       empty, or if it contains arc segments under a non-uniform transform (skew or non-uniform \
       scale), since transformed arcs are conics with no closed-form axis-aligned bound; bake the \
       transform with `apply_transforms` first in that case.",
      args![arg("path", "path").doc(
        "A path with analytic segment topology (e.g. from `circle`, `rect`, `path()` pen ops, \
         `trace_svg_path`, `text_to_path`)."
      ),]
    ),]),
  def("bezier3d")
    .imp(imp!(bezier3d_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["bezier"])
    .sigs(sigs![sig(
      "seq<vec3>",
      "Generates a sequence of `count` evenly-spaced points along a cubic Bezier curve defined by \
       four control points",
      args![
        arg("p0", "vec3"),
        arg("p1", "vec3"),
        arg("p2", "vec3"),
        arg("p3", "vec3"),
        arg("count", "int"),
      ]
    ),]),
  def("superellipse")
    .imp(imp!(superellipse_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "vec2",
      "Returns the `Vec2` position at parameter `t` along the perimeter of a superellipse",
      args![
        arg("t", "num")
          .doc("Parameter in [0, 1] specifying the position along the superellipse perimeter"),
        arg("n", "num").doc(
          "Exponent that controls the shape of the superellipse.  A value of 2 produces an \
           ellipse, higher values produce more rectangular shapes, and lower values produce \
           diamond and star-like shapes."
        ),
        arg("width", "num").default(|| Value::Float(1.)),
        arg("height", "num").default(|| Value::Float(1.)),
      ]
    ),]),
  def("superellipse_path")
    .imp(imp!(superellipse_path_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["rounded_rectangle", "rounded_rect"])
    .sigs(sigs![sig(
      "seq<vec2>",
      "Generates a sequence of points defining a superellipse, or rounded rectangle.  Returns a \
       sequence of `point_count` `Vec2` points",
      args![
        arg("n", "num").doc(
          "Exponent that controls the shape of the superellipse.  A value of 2 produces an \
           ellipse, higher values produce more rectangular shapes, and lower values produce \
           diamond and star-like shapes."
        ),
        arg("point_count", "int").doc("Number of points to generate along the path"),
        arg("width", "num").default(|| Value::Float(1.)),
        arg("height", "num").default(|| Value::Float(1.)),
      ]
    ),]),
  def("torus_knot_path")
    .imp(imp!(torus_knot_path_impl(def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(13)])
    .sigs(sigs![sig(
      "seq<vec3>",
      "Generates a sequence of points defining a torus knot path",
      args![
        arg("radius", "num"),
        arg("tube_radius", "num"),
        arg("p", "int")
          .doc("Number of times the knot wraps around the torus in the longitudinal direction"),
        arg("q", "int")
          .doc("Number of times the knot wraps around the torus in the meridional direction"),
        arg("point_count", "int").doc("Number of points to generate along the path"),
      ]
    ),]),
  def("lissajous_knot_path")
    .imp(imp!(lissajous_knot_path_impl(
      def_ix, arg_refs, args, kwargs
    )))
    .examples(&[ex(35)])
    .sigs(sigs![sig(
      "seq<vec3>",
      "Generates a sequence of points defining a Lissajous knot path",
      args![
        arg("amp", "vec3")
          .default(|| Value::Vec3(Vec3::new(1., 1., 1.)))
          .doc("Amplitude of the Lissajous curve in each axis"),
        arg("freq", "vec3")
          .default(|| Value::Vec3(Vec3::new(3., 5., 7.)))
          .doc(
            "Frequency of the Lissajous curve in each axis.  These should be \"pairwise-coprime\" \
             integers, meaning that the ratio of any two frequencies should not be reducible to a \
             simpler fraction."
          ),
        arg("phase", "vec3")
          .default(|| Value::Vec3(Vec3::new(0., PI / 2., PI / 5.)))
          .doc("Phase offset of the Lissajous curve in each axis"),
        arg("count", "int").doc("Number of points to sample along the path"),
      ]
    ),]),
  def("text_to_svg")
    .imp(imp!(text_to_svg_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "str",
      "Fetches the SVG path data string for the given text in the specified font. Requires an \
       internet connection to fetch from the font server.",
      args![
        arg("text", "str"),
        arg("font_family", "str")
          .default(|| Value::String("IBM Plex Sans".to_string()))
          .doc("Font family to use for the text. Must exist on Google Fonts."),
        arg("font_size", "num").default(|| Value::Float(24.)),
        arg("font_weight", "num | nil | str").default(|| Value::Nil),
        arg("font_style", "str | nil").default(|| Value::Nil).doc(
          "Must be one of \"normal\", \"italic\", or \"oblique\". If nil, defaults to \"normal\"."
        ),
        arg("letter_spacing", "num | nil").default(|| Value::Nil),
      ]
    ),]),
  def("text_to_path")
    .imp(imp!(trace_path::text_to_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "path",
      "Fetches SVG path data for the given text and returns a path. Suitable for use with \
       `tessellate_path`, `render_path`, `subpaths`, etc.",
      args![
        arg("text", "str"),
        arg("font_family", "str")
          .default(|| Value::String("IBM Plex Sans".to_string()))
          .doc("Font family to use for the text. Must exist on Google Fonts."),
        arg("font_size", "num").default(|| Value::Float(24.)),
        arg("font_weight", "num | nil | str").default(|| Value::Nil),
        arg("font_style", "str | nil").default(|| Value::Nil).doc(
          "Must be one of \"normal\", \"italic\", or \"oblique\". If nil, defaults to \"normal\"."
        ),
        arg("letter_spacing", "num | nil").default(|| Value::Nil),
      ]
    ),]),
  def("alpha_wrap_2d")
    .imp(imp!(alpha_wrap_2d::alpha_wrap_2d_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "path",
        ALPHA_WRAP_2D_DOC_1,
        args![
          arg("path", "path").doc(
            "A path.  Every subpath is discretized into line segments; closed subpaths are \
             sealed, open ones are treated as strokes."
          ),
          arg("alpha", "num").default(|| Value::Float(1. / 30.)).doc(
            "Controls the feature size of the computed wrapping: the wrap can only enter gaps and \
             concavities wider than about `alpha`.  Smaller values follow the input more closely \
             and produce more vertices.\n\nThis value is relative to the bounding box of the \
             input.  Values should be in the range (0, 1)."
          ),
          arg("offset", "num").default(|| Value::Float(0.03)).doc(
            "Distance between the input and the output boundary.  Larger values give simpler, \
             rounder outlines at the cost of sharp corners and fine detail.\n\nThis value is \
             relative to the bounding box of the input.  Values should be in the range (0, 1)."
          ),
          arg("manifold", "bool").default(|| Value::Bool(true)).doc(
            "Post-processes the wrap so its boundary is geometrically 1-manifold as well as \
             combinatorially (no separate loops touching at a vertex).  Disable for a slightly \
             faster wrap that may contain such pinches."
          ),
          arg("seeds", "seq<vec2> | nil").default(|| Value::Nil).doc(
            "Optional sequence of Vec2 points from which the wrap starts instead of from the \
             outside.  Each seed must sit inside an enclosed region of the input with room for a \
             disk of radius `alpha` around it; the result is then the wrap of that enclosed space \
             (an inset of the region's boundary) rather than of the outside."
          ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc("Max turning angle (degrees) per segment when discretizing curves."),
          arg("sample_count", "int").default(|| Value::Int(128)).doc(
            "Initial uniform probe count for lazy paths. Critical points and structural \
             boundaries are also sampled, then refined adaptively per curve_angle_degrees; this \
             is not an output cap."
          ),
        ]
      ),
      sig(
        "path",
        ALPHA_WRAP_2D_DOC_2,
        args![
          arg("points", "seq<vec2>").doc("A sequence of Vec2 points"),
          arg("alpha", "num").default(|| Value::Float(1. / 30.)).doc(
            "Controls the feature size of the computed wrapping: the wrap can only enter gaps \
             between points wider than about `alpha`, so larger values merge nearby points into \
             one blob.  Smaller values produce tighter outlines around each cluster.\n\nThis \
             value is relative to the bounding box of the input points.  Values should be in the \
             range (0, 1)."
          ),
          arg("offset", "num").default(|| Value::Float(0.03)).doc(
            "Distance between the input points and the output boundary.  Larger values give \
             simpler, rounder outlines.\n\nThis value is relative to the bounding box of the \
             input points.  Values should be in the range (0, 1)."
          ),
          arg("manifold", "bool").default(|| Value::Bool(true)).doc(
            "Post-processes the wrap so its boundary is geometrically 1-manifold as well as \
             combinatorially (no separate loops touching at a vertex).  Disable for a slightly \
             faster wrap that may contain such pinches."
          ),
          arg("seeds", "seq<vec2> | nil").default(|| Value::Nil).doc(
            "Optional sequence of Vec2 points from which the wrap starts instead of from the \
             outside.  Each seed must sit inside an enclosed region of the input with room for a \
             disk of radius `alpha` around it; the result is then the wrap of that enclosed space \
             rather than of the outside."
          ),
        ]
      ),
    ]),
  def("set_curve_angle_threshold")
    .imp(builtin_fn!(set_curve_angle_threshold, |_c| {
      threshold_directive_impl("set_curve_angle_threshold")
    }))
    .sigs(sigs![sig(
      "nil",
      "Sets the default `curve_angle_degrees` used when discretizing continuous path features \
       (Clipper2/CGAL boundaries, `tessellate_path`, `extrude_path`, etc.) and the kwarg is \
       omitted.  Builtins that take an explicit `curve_angle_degrees` override this \
       per-call.\n\nThis is a composition-wide directive, not a runtime call: it is read before \
       anything evaluates and applies to every node and tab, wherever it appears in the source.  \
       It must be a top-level statement in the root node of the main tab, take a single literal \
       number, and appear at most once; anything else is an error.",
      args![arg("angle_degrees", "num")
        .doc("Maximum angular deviation per segment, in degrees; smaller is finer."),]
    ),]),
  // TODO
  def("trace_svg_path")
    .imp(imp!(trace_path::trace_svg_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "path",
      "Parses SVG path data (`M`, `L`, `H`, `V`, `C`, `S`, `Q`, `T`, `A`, `Z`, absolute or \
       relative) into a path.",
      args![arg("svg_path", "str").doc(
        "An SVG path data string using move, line, cubic/quadratic, smooth, and arc commands."
      ),]
    ),]),
  def("subpaths")
    .imp(builtin_fn!(subpaths, |c| { subpaths_impl(c.args) }))
    .sigs(sigs![sig(
      "seq<path>",
      "Returns a lazy sequence of paths, one for each disconnected subpath in the input \
       path.\n\nFor example, if a path is created with multiple `move` commands, each segment \
       between moves becomes a separate subpath. Each returned sampler works like the original, \
       with `t` in [0,1] sampling along that particular subpath.",
      args![arg("path", "path").doc("A path to split"),]
    ),]),
  def("offset_path")
    .imp(imp!(offset_path::offset_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "path",
      "Offsets a 2D path using Clipper2 and returns a new path.  Note: continuous curve detail is \
       lost; the output is a polyline representation.",
      args![
        arg("path", "path").doc("A path."),
        arg("delta", "num").doc("Offset distance (positive inflates, negative deflates)."),
        arg("join_type", "str | num")
          .default(|| Value::String("round".to_string()))
          .doc(
            "Join type at corners: square, bevel, round, miter, superellipse, knob, step, spike \
             (or numeric enum)."
          ),
        arg("end_type", "str | num")
          .default(|| Value::String("round".to_string()))
          .doc(
            "End cap type for open paths: polygon, joined, butt, square, round, superellipse, \
             triangle, arrow, teardrop (or numeric enum)."
          ),
        arg("miter_limit", "num")
          .default(|| Value::Float(2.0))
          .doc("Miter limit for sharp corners."),
        arg("arc_tolerance", "num")
          .default(|| Value::Float(0.0))
          .doc("Arc tolerance for round joins."),
        arg("preserve_collinear", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, preserve collinear vertices during offset."),
        arg("reverse_solution", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, reverse output path orientation."),
        arg("step_count", "int")
          .default(|| Value::Int(0))
          .doc("Number of steps for stepped joins/caps."),
        arg("superellipse_exponent", "num")
          .default(|| Value::Float(2.5))
          .doc("Superellipse exponent for superellipse joins/caps."),
        arg("end_extension_scale", "num")
          .default(|| Value::Float(1.0))
          .doc("Scale for open end caps."),
        arg("arrow_back_sweep", "num")
          .default(|| Value::Float(0.0))
          .doc("Arrow back sweep for arrow end caps."),
        arg("teardrop_pinch", "num")
          .default(|| Value::Float(0.5))
          .doc("Teardrop pinch amount for teardrop end caps."),
        // TODO: better description
        arg("join_angle_threshold", "num")
          .default(|| Value::Float(0.0))
          .doc("Angle threshold used by some join types."),
        arg("chebyshev_spacing", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, use Chebyshev spacing for round joins."),
        arg("simplify_epsilon", "num")
          .default(|| Value::Float(0.0001))
          .doc("Epsilon for pre-offset simplification (0 disables)."),
        arg("curve_angle_degrees", "num")
          .default(|| Value::Nil)
          .doc("Max turning angle (degrees) per segment when discretizing curves."),
        arg("sample_count", "int").default(|| Value::Int(128)).doc(
          "Initial uniform probe count for lazy paths. Critical points and structural boundaries \
           are also sampled, then refined adaptively per curve_angle_degrees; this is not an \
           output cap."
        ),
      ]
    ),]),
  def("lerp_paths")
    .imp(imp!(lerp_path::lerp_paths_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "path",
      "Interpolates between two paths, returning a new path. At each `t`, the output point is \
       `lerp(path_a(t), path_b(t), mix)`. Critical points from both input paths are merged to \
       preserve sharp features during interpolation. Multi-subpath inputs are lerped pairwise, \
       subpath by subpath, into a group; their subpath counts must match.",
      args![
        arg("path_a", "path").doc("First path."),
        arg("path_b", "path").doc("Second path."),
        arg("mix", "num").doc("Interpolation factor [0, 1]. 0 returns path_a, 1 returns path_b."),
        arg("sample_count", "int")
          .default(|| Value::Int(64))
          .doc("Fallback critical point resolution when inputs lack topology data."),
      ]
    ),]),
  def("align_start")
    .imp(imp!(lerp_path::align_start_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "path",
      "Returns `path` with its start point (`t = 0`) moved to wherever it best lines up with \
       `reference`: the cyclic shift minimizing the squared distance between `path(t)` and \
       `reference(t)`. The shape is unchanged; only its parameterization moves.\n\nUse it before \
       `lerp_paths`, which pairs points at equal `t`: two closed paths that start at unrelated \
       points (a `circle` vs. the output of `offset_path` or a boolean) otherwise fold over \
       themselves partway through the blend. For a chain of keyframes align each to the previous \
       one (`b = b | align_start(a)`, `c = c | align_start(b)`) so every pair agrees on where `b` \
       starts.\n\nThe new start snaps to a nearby corner (critical point) when there is one; \
       otherwise one segment is split there and the new joint is not a critical point. Concrete \
       paths keep their exact segments; lazy paths get a `t`-offset wrapper. Paths are compared \
       as placed, so winding direction matters: `reverse` one first if they wind opposite ways. \
       Multi-subpath inputs are aligned pairwise and their subpath counts must match.",
      args![
        arg("reference", "path").doc("Path to align against. Only sampled; it is not modified."),
        arg("path", "path")
          .doc("Closed path whose start point is moved. Open subpaths are returned unchanged."),
      ]
    ),]),
  def("sdf_to_path")
    .imp(imp!(sdf2d::sdf_to_path_impl(ctx, arg_refs, args, kwargs)))
    .aliases(&["sdf2path"])
    .sigs(sigs![sig(
      "path",
      "Outline of an `sdf2d` as a path: the curve where the field is zero. The outline is \
       followed directly rather than sampled on a grid, so corners land exactly where they are \
       and become critical points.\n\nThe result has one closed subpath per loop, largest first, \
       outer boundaries counter-clockwise and holes clockwise; use `subpaths` to pick one. Each \
       loop starts at an arbitrary point, so pipe through `align_start` when several results need \
       consistent start points (e.g. one per ring of a `rail_sweep`).\n\nErrors when there is no \
       outline (the field is never negative), when the inside is unbounded (a bare complement), \
       or when the outline touches itself, which happens at the exact value where a shape splits \
       in two or merges.",
      args![
        arg("sdf", "sdf2d").doc("Field whose outline to extract."),
        arg("crease_angle_degrees", "num")
          .default(|| Value::Float(8.))
          .doc(
            "Turns sharper than this become corners (critical points) of the result; gentler ones \
             are treated as smooth."
          ),
        arg("curve_angle_degrees", "num | nil")
          .default(|| Value::Nil)
          .doc(
            "Max turning angle (degrees) per segment along smooth stretches; defaults to the \
             ambient curve angle."
          ),
      ]
    ),]),
  def("symmetrize")
    .imp(imp!(sdf2d::symmetrize_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "sdf2d",
      "Makes a field mirror-symmetric: the half on the side `normal` points to is kept and \
       reflected across the line through the origin perpendicular to `normal`, replacing the \
       other half.  `symmetrize(v2(1, 0), f)` evaluates `f` at `v2(abs(p.x), p.y)`.  Compose with \
       `translate` to move the mirror line.",
      args![
        arg("normal", "vec2").doc("Points into the half that is kept; need not be normalized."),
        arg("sdf", "sdf2d"),
      ]
    ),]),
  def("elongate")
    .imp(imp!(sdf2d::elongate_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "sdf2d",
      "Stretches a field about the origin: it is cut along the axes and the halves are pulled \
       apart by `2 * h`, the gap bridged by straight runs (`f(p - clamp(p, -h, h))`).  A circle \
       becomes a stadium or rounded rectangle.",
      args![
        arg("h", "num | vec2").doc("Half the added length along each axis; signs are ignored."),
        arg("sdf", "sdf2d"),
      ]
    ),]),
  def("catmull_rom")
    .imp(imp!(catmull_rom::catmull_rom_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "path",
      "Returns a path `|t: float|: vec2` that evaluates a Catmull-Rom spline through the given 2D \
       control points. The spline passes through every control point. All interior joints are C1 \
       smooth; only the endpoints of an open spline are non-smooth. `tension` generalises to the \
       full cardinal spline family (`0.5` = standard Catmull-Rom).",
      args![
        arg("points", "seq<vec2>")
          .doc("Sequence of `vec2` control points the spline passes through."),
        arg("tension", "num").default(|| Value::Float(0.5)).doc(
          "Tangent scale factor. `0.5` (default) gives standard Catmull-Rom. Higher values \
           produce more pronounced curves; `0.0` produces a linear interpolation between points."
        ),
        arg("closed", "bool").default(|| Value::Bool(false)).doc(
          "If true, the spline wraps from the last control point back to the first, forming a \
           closed loop."
        ),
      ]
    ),]),
  def("catmull_rom_3d")
    .imp(imp!(catmull_rom::catmull_rom_3d_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "|t: num|: vec3",
      "Returns a callable `|t: float|: vec3` that evaluates a Catmull-Rom spline through the \
       given 3D control points. The spline passes through every control point. All interior \
       joints are C1 smooth; only the endpoints of an open spline are non-smooth. `tension` \
       generalises to the full cardinal spline family (`0.5` = standard Catmull-Rom).",
      args![
        arg("points", "seq<vec3>")
          .doc("Sequence of `vec3` control points the spline passes through."),
        arg("tension", "num").default(|| Value::Float(0.5)).doc(
          "Tangent scale factor. `0.5` (default) gives standard Catmull-Rom. Higher values \
           produce more pronounced curves; `0.0` produces a linear interpolation between points."
        ),
        arg("closed", "bool").default(|| Value::Bool(false)).doc(
          "If true, the spline wraps from the last control point back to the first, forming a \
           closed loop."
        ),
      ]
    ),]),
  def("fillet_path")
    .imp(imp!(fillet_path::fillet_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "seq<vec2>",
      "Smooths the interior corners of a 2D polyline by replacing each corner with a circular-arc \
       fillet of the requested radius.  Collinear vertices, U-turns, and zero-length segments \
       pass through unmodified.  Returns a new sequence of `vec2` points (the original endpoints \
       are preserved when `closed=false`).",
      args![
        arg("path", "seq<vec2>").doc(
          "Sequence of `vec2` points defining a polyline whose interior corners will be smoothed."
        ),
        arg("radius", "num | <|ix: int, pt: vec2|: num>")
          .cb(&["Index of the corner", "Position of the corner's vertex"])
          .doc(
            "Target radius of the inscribed circle at each corner. Either a number (constant for \
             every corner) or a callable `|corner_ix: int, vertex: vec2|: float` that returns a \
             per-corner radius."
          ),
        arg("resolution", "int").default(|| Value::Int(8)).doc(
          "Number of arc segments generated per filleted corner.  Higher values produce smoother \
           bends.  Each corner replaces 1 input vertex with `resolution + 1` output vertices."
        ),
        arg("clamp_radius", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "When true, automatically reduces the per-corner radius so that the fillet's tangent \
             points never cross the midpoint of an adjacent segment.  When false, an error is \
             raised if the requested radius is too large for a given corner."
          ),
        arg("closed", "bool").default(|| Value::Bool(false)).doc(
          "If true, the path is treated as a closed loop and the wrap-around corner between the \
           last and first points is also filleted."
        ),
      ]
    ),]),
  def("fillet_path_3d")
    .imp(imp!(fillet_path::fillet_path_3d_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "seq<vec3>",
      "Smooths the interior corners of a 3D polyline by replacing each corner with a true \
       circular-arc fillet of the requested radius (lying in the plane of the bend).  Collinear \
       vertices, U-turns, and zero-length segments pass through unmodified.  Returns a new \
       sequence of `vec3` points (the original endpoints are preserved when `closed=false`).  \
       Designed to be piped directly into `extrude_pipe` or other path-consuming builtins.",
      args![
      arg("path", "seq<vec3>").doc(
        "Sequence of `vec3` points defining a polyline whose interior corners will be smoothed.  \
         Often piped directly into `extrude_pipe`."
      ),
      arg("radius", "num | <|ix: int, pt: vec3|: num>")
        .cb(&["Index of the corner", "Position of the corner's vertex"])
        .doc(
          "Target radius of the inscribed circle at each corner. Either a number (constant for \
           every corner) or a callable `|corner_ix: int, vertex: vec3|: float` that returns a \
           per-corner radius."
        ),
      arg("resolution", "int").default(|| Value::Int(8)).doc(
        "Number of arc segments generated per filleted corner.  Higher values produce smoother \
         bends.  Each corner replaces 1 input vertex with `resolution + 1` output vertices."
      ),
      arg("clamp_radius", "bool")
        .default(|| Value::Bool(true))
        .doc(
          "When true, automatically reduces the per-corner radius so that the fillet's tangent \
           points never cross the midpoint of an adjacent segment.  When false, an error is \
           raised if the requested radius is too large for a given corner."
        ),
      arg("closed", "bool").default(|| Value::Bool(false)).doc(
        "If true, the path is treated as a closed loop and the wrap-around corner between the \
         last and first points is also filleted."
      ),
    ]
    ),]),
  def("smooth_path_3d")
    .imp(imp!(smooth_path::smooth_path_3d_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "seq<vec3>",
      "Cleans up a noisy polyline of `vec3` points: resamples it to evenly spaced points (which \
       removes tiny segments and duplicate points), low-pass filters it along its length, and \
       optionally limits how tightly it may bend.  Returns a new sequence of `vec3` \
       points.\n\nMeant for paths such as the output of `trace_geodesic_path`, which kink at \
       every face of the mesh they cross and so make `extrude_pipe` fold over itself.  Smoothing \
       pulls the path toward the inside of curves; map `closest_point(mesh)` over the result to \
       put it back on the surface.",
      args![
        arg("radius", "num").doc(
          "Strength of the smoothing, as a distance along the path: detail smaller than roughly \
           this (kinks, zigzags, wobble) is averaged away while larger shapes are kept.  `0` \
           disables the smoothing and only resamples."
        ),
        arg("path", "seq<vec3>").doc("Sequence of `vec3` points defining a polyline."),
        arg("spacing", "num | nil").default(|| Value::Nil).doc(
          "Distance between output points, measured along the path.  Defaults to half of the \
           larger of `radius` and `min_bend_radius`."
        ),
        arg("min_bend_radius", "num")
          .default(|| Value::Float(0.))
          .doc(
            "If non-zero, bends tighter than this radius are relaxed until none remain.  Set it \
             to the radius of a pipe (or half the width of a stroke) that will follow the path to \
             keep it from folding over itself on the inside of bends."
          ),
        arg("amount", "num")
          .default(|| Value::Float(1.))
          .doc("Blend between the resampled input (`0`) and the fully smoothed path (`1`)."),
        arg("closed", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, the path is treated as a closed loop."),
        arg("pin_ends", "bool").default(|| Value::Bool(true)).doc(
          "For open paths: if true, the two endpoints stay exactly where they are; if false, they \
           are smoothed along with the rest and the path gets slightly shorter."
        ),
      ]
    ),]),
  def("smooth_path")
    .imp(imp!(smooth_path::smooth_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "seq<vec2>",
      "Cleans up a noisy polyline of `vec2` points: resamples it to evenly spaced points (which \
       removes tiny segments and duplicate points), low-pass filters it along its length, and \
       optionally limits how tightly it may bend.  Returns a new sequence of `vec2` points.  See \
       `smooth_path_3d` for the 3D version.",
      args![
        arg("radius", "num").doc(
          "Strength of the smoothing, as a distance along the path: detail smaller than roughly \
           this (kinks, zigzags, wobble) is averaged away while larger shapes are kept.  `0` \
           disables the smoothing and only resamples."
        ),
        arg("path", "seq<vec2>").doc("Sequence of `vec2` points defining a polyline."),
        arg("spacing", "num | nil").default(|| Value::Nil).doc(
          "Distance between output points, measured along the path.  Defaults to half of the \
           larger of `radius` and `min_bend_radius`."
        ),
        arg("min_bend_radius", "num")
          .default(|| Value::Float(0.))
          .doc(
            "If non-zero, bends tighter than this radius are relaxed until none remain.  Set it \
             to the radius of a pipe (or half the width of a stroke) that will follow the path to \
             keep it from folding over itself on the inside of bends."
          ),
        arg("amount", "num")
          .default(|| Value::Float(1.))
          .doc("Blend between the resampled input (`0`) and the fully smoothed path (`1`)."),
        arg("closed", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, the path is treated as a closed loop."),
        arg("pin_ends", "bool").default(|| Value::Bool(true)).doc(
          "For open paths: if true, the two endpoints stay exactly where they are; if false, they \
           are smoothed along with the rest and the path gets slightly shorter."
        ),
      ]
    ),]),
  def("resample_path_3d")
    .imp(imp!(smooth_path::resample_path_3d_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "seq<vec3>",
      "Resamples a polyline of `vec3` points to evenly spaced points along its length, dropping \
       duplicate points.  The first and last points of an open path are kept.  Corners between \
       the new sample points are cut, so pick a `spacing` smaller than the detail that should \
       survive.",
      args![
        arg("spacing", "num").doc(
          "Target distance between output points, measured along the path.  Adjusted slightly so \
           a whole number of steps fits its length."
        ),
        arg("path", "seq<vec3>").doc("Sequence of `vec3` points defining a polyline."),
        arg("closed", "bool").default(|| Value::Bool(false)).doc(
          "If true, the path is treated as a closed loop and the closing segment is resampled too."
        ),
      ]
    ),]),
  def("resample_path")
    .imp(imp!(smooth_path::resample_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "seq<vec2>",
      "Resamples a polyline of `vec2` points to evenly spaced points along its length, dropping \
       duplicate points.  The first and last points of an open path are kept.  Corners between \
       the new sample points are cut, so pick a `spacing` smaller than the detail that should \
       survive.",
      args![
        arg("spacing", "num").doc(
          "Target distance between output points, measured along the path.  Adjusted slightly so \
           a whole number of steps fits its length."
        ),
        arg("path", "seq<vec2>").doc("Sequence of `vec2` points defining a polyline."),
        arg("closed", "bool").default(|| Value::Bool(false)).doc(
          "If true, the path is treated as a closed loop and the closing segment is resampled too."
        ),
      ]
    ),]),
  def("critical_points")
    .imp(imp!(lerp_path::critical_points_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "seq<float>",
      "Returns the critical t values of a path as a sequence of floats. Critical points are \
       parameter values where sharp features (corners, segment boundaries) occur. Only works with \
       paths that have topology information.",
      args![arg("path", "path").doc("A path (e.g. from trace_path, offset_path, lerp_paths)."),]
    ),]),
  def("path_union")
    .imp(imp!(path_boolean::path_union_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "path",
        "Computes the union of two 2D paths. The union contains all areas inside either \
         path.\n\nWhich regions count as \"inside\" depends on `fill_rule` (default \
         `nonzero`):\n- `nonzero`: a point is inside if the signed-crossing count of a ray from \
         it to infinity is non-zero.  Inner subpaths must wind opposite to outer subpaths to \
         register as holes.\n- `evenodd`: a point is inside if the unsigned crossing count is \
         odd.  Winding direction is ignored; holes arise purely from nesting.\n- `positive` / \
         `negative`: like `nonzero` but keep only regions with positive or negative winding \
         number respectively.\n\n**Engine selection** (`engine` kwarg, default `clipper`):\n- \
         `clipper`: Clipper2, fast but operates in fixed-point internally so float coordinates \
         are quantized and exact-coincident points may shift slightly.  This can cause \
         T-junctions and tiny gaps in the output topology that break downstream operations like \
         2-manifold extrusion.\n- `cgal`: CGAL `Polygon_set_2` over \
         `Exact_predicates_exact_constructions_kernel`; exact arithmetic preserves coincident \
         edges precisely.  Slower (often 10–100×) but produces clean topology suitable for \
         `extrude` / `tessellate_path`.  Only `evenodd` fill rule is supported; within each \
         input, subpaths combine under XOR (matching the nesting-based fill model).\n\nFor paths \
         built procedurally as non-overlapping subpaths (e.g. an outer shape plus enclosed \
         holes), skip the boolean op entirely and pass the multi-subpath path directly to \
         downstream consumers; they will treat nested subpaths as holes under their own fill rule.",
        args![
          arg("subject", "path").doc("The first path."),
          arg("clip", "path").doc("The second path."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
               numeric enum 0-3).  Defaults to `nonzero` for the `clipper` engine and `evenodd` \
               for `cgal` (the only rule `cgal` accepts)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc("Max turning angle (degrees) per segment when discretizing curves."),
          arg("sample_count", "int").default(|| Value::Int(64)).doc(
            "Initial uniform probe count for lazy paths. Critical points and structural \
             boundaries are also sampled, then refined adaptively per curve_angle_degrees; this \
             is not an output cap."
          ),
          arg("engine", "str | nil").default(|| Value::Nil).doc(
            "Backend: `clipper` (default; fast, fixed-point) or `cgal` (slower, exact-arithmetic \
             via `Polygon_set_2` over EPECK)."
          ),
        ]
      ),
      sig(
        "path",
        "Computes the union of every path in a sequence in a single boolean pass.  Much faster \
         than chaining pairwise unions (`reduce(path_union)` and `fold(init, path_union)` route \
         here automatically), since each pairwise step would re-sample and re-analyze the growing \
         result.  Options and engines behave as for the two-path form; with `engine=\"cgal\"` the \
         inputs are combined pairwise internally.",
        args![
          arg("paths", "seq<path>").doc("Sequence of paths to union together."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
               numeric enum 0-3).  Defaults to `nonzero` for the `clipper` engine and `evenodd` \
               for `cgal` (the only rule `cgal` accepts)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc("Max turning angle (degrees) per segment when discretizing curves."),
          arg("sample_count", "int").default(|| Value::Int(64)).doc(
            "Initial uniform probe count for lazy paths. Critical points and structural \
             boundaries are also sampled, then refined adaptively per curve_angle_degrees; this \
             is not an output cap."
          ),
          arg("engine", "str | nil").default(|| Value::Nil).doc(
            "Backend: `clipper` (default; fast, fixed-point) or `cgal` (slower, exact-arithmetic \
             via `Polygon_set_2` over EPECK)."
          ),
        ]
      ),
    ]),
  def("path_intersect")
    .imp(imp!(path_boolean::path_intersect_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "path",
        "Computes the intersection of two 2D paths. The intersection contains only areas inside \
         both paths.\n\nSee `path_union` for the full fill-rule and engine reference; the same \
         conventions apply here.",
        args![
          arg("subject", "path").doc("The first path."),
          arg("clip", "path").doc("The second path."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
               numeric enum 0-3).  Defaults to `nonzero` for the `clipper` engine and `evenodd` \
               for `cgal` (the only rule `cgal` accepts)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc("Max turning angle (degrees) per segment when discretizing curves."),
          arg("sample_count", "int").default(|| Value::Int(64)).doc(
            "Initial uniform probe count for lazy paths. Critical points and structural \
             boundaries are also sampled, then refined adaptively per curve_angle_degrees; this \
             is not an output cap."
          ),
          arg("engine", "str | nil").default(|| Value::Nil).doc(
            "Backend: `clipper` (default; fast, fixed-point) or `cgal` (slower, exact-arithmetic)."
          ),
        ]
      ),
      sig(
        "path",
        "Computes the intersection of every path in a sequence (`reduce(path_intersect)` and \
         `fold(init, path_intersect)` route here automatically).  Cheaper than chaining pairwise \
         calls, which rebuild and re-sample the intermediate path at every step.",
        args![
          arg("paths", "seq<path>").doc("Sequence of paths to intersect."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
               numeric enum 0-3).  Defaults to `nonzero` for the `clipper` engine and `evenodd` \
               for `cgal` (the only rule `cgal` accepts)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc("Max turning angle (degrees) per segment when discretizing curves."),
          arg("sample_count", "int").default(|| Value::Int(64)).doc(
            "Initial uniform probe count for lazy paths. Critical points and structural \
             boundaries are also sampled, then refined adaptively per curve_angle_degrees; this \
             is not an output cap."
          ),
          arg("engine", "str | nil").default(|| Value::Nil).doc(
            "Backend: `clipper` (default; fast, fixed-point) or `cgal` (slower, exact-arithmetic)."
          ),
        ]
      ),
    ]),
  def("path_intersects")
    .imp(imp!(path_boolean::path_intersects_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "bool",
      "Returns `true` if the two 2D path regions overlap under the given fill rule, `false` \
       otherwise.\n\nDetects both cases where path segments cross and cases where one path is \
       fully contained inside the other. Uses Clipper2's region intersection internally, so \
       winding order and the chosen fill rule determine what counts as interior.\n\nOnly \
       supported for paths with known topology (e.g. from `trace_svg_path`, `text_to_path`, \
       `lerp_path`, `catmull_rom`); generic black-box `|t|: vec2` callables raise an error.",
      args![
        arg("a", "path").doc("The first path."),
        arg("b", "path").doc("The second path. Same restriction as `a`."),
        arg("fill_rule", "str | num")
          .default(|| Value::String("nonzero".to_owned()))
          .doc(
            "Fill rule used to determine the interior of each path when checking for overlap: \
             evenodd, nonzero, positive, negative (or numeric enum 0-3)."
          ),
        arg("curve_angle_degrees", "num")
          .default(|| Value::Nil)
          .doc("Max turning angle (degrees) per segment when discretizing curves."),
        arg("sample_count", "int").default(|| Value::Int(64)).doc(
          "Initial uniform probe count for lazy paths, augmented by critical points and adaptive \
           refinement; not an output cap."
        ),
      ]
    ),]),
  def("path_difference")
    .imp(imp!(path_boolean::path_difference_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .aliases(&["path_sub"])
    .sigs(sigs![
      sig(
        "path",
        "Computes the difference of two 2D paths (subject minus clip). The result contains areas \
         inside subject but not inside clip.\n\nSee `path_union` for the full fill-rule and \
         engine reference; the same conventions apply here.",
        args![
          arg("subject", "path").doc("The first path."),
          arg("clip", "path").doc("The second path."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
               numeric enum 0-3).  Defaults to `nonzero` for the `clipper` engine and `evenodd` \
               for `cgal` (the only rule `cgal` accepts)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc("Max turning angle (degrees) per segment when discretizing curves."),
          arg("sample_count", "int").default(|| Value::Int(64)).doc(
            "Initial uniform probe count for lazy paths. Critical points and structural \
             boundaries are also sampled, then refined adaptively per curve_angle_degrees; this \
             is not an output cap."
          ),
          arg("engine", "str | nil").default(|| Value::Nil).doc(
            "Backend: `clipper` (default; fast, fixed-point) or `cgal` (slower, exact-arithmetic)."
          ),
        ]
      ),
      sig(
        "path",
        "Subtracts every subsequent path in a sequence from the first (`reduce(path_difference)` \
         and `fold(init, path_difference)` route here automatically).  With the `clipper` engine \
         all of the clips are applied in a single boolean pass, which is much faster than \
         chaining pairwise differences.",
        args![
          arg("paths", "seq<path>")
            .doc("Sequence of paths; every path after the first is subtracted from the first."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
               numeric enum 0-3).  Defaults to `nonzero` for the `clipper` engine and `evenodd` \
               for `cgal` (the only rule `cgal` accepts)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc("Max turning angle (degrees) per segment when discretizing curves."),
          arg("sample_count", "int").default(|| Value::Int(64)).doc(
            "Initial uniform probe count for lazy paths. Critical points and structural \
             boundaries are also sampled, then refined adaptively per curve_angle_degrees; this \
             is not an output cap."
          ),
          arg("engine", "str | nil").default(|| Value::Nil).doc(
            "Backend: `clipper` (default; fast, fixed-point) or `cgal` (slower, exact-arithmetic)."
          ),
        ]
      ),
    ]),
  def("path_xor")
    .imp(imp!(path_boolean::path_xor_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "path",
        "Computes the exclusive-or (XOR) of two 2D paths. The result contains areas inside either \
         path but not both.\n\nSee `path_union` for the full fill-rule and engine reference; the \
         same conventions apply here.",
        args![
          arg("subject", "path").doc("The first path."),
          arg("clip", "path").doc("The second path."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
               numeric enum 0-3).  Defaults to `nonzero` for the `clipper` engine and `evenodd` \
               for `cgal` (the only rule `cgal` accepts)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc("Max turning angle (degrees) per segment when discretizing curves."),
          arg("sample_count", "int").default(|| Value::Int(64)).doc(
            "Initial uniform probe count for lazy paths. Critical points and structural \
             boundaries are also sampled, then refined adaptively per curve_angle_degrees; this \
             is not an output cap."
          ),
          arg("engine", "str | nil").default(|| Value::Nil).doc(
            "Backend: `clipper` (default; fast, fixed-point) or `cgal` (slower, exact-arithmetic)."
          ),
        ]
      ),
      sig(
        "path",
        "Computes the XOR of every path in a sequence, left to right (`reduce(path_xor)` and \
         `fold(init, path_xor)` route here automatically).  Cheaper than chaining pairwise calls, \
         which rebuild and re-sample the intermediate path at every step.",
        args![
          arg("paths", "seq<path>").doc("Sequence of paths to XOR together."),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
               numeric enum 0-3).  Defaults to `nonzero` for the `clipper` engine and `evenodd` \
               for `cgal` (the only rule `cgal` accepts)."
            ),
          arg("curve_angle_degrees", "num")
            .default(|| Value::Nil)
            .doc("Max turning angle (degrees) per segment when discretizing curves."),
          arg("sample_count", "int").default(|| Value::Int(64)).doc(
            "Initial uniform probe count for lazy paths. Critical points and structural \
             boundaries are also sampled, then refined adaptively per curve_angle_degrees; this \
             is not an output cap."
          ),
          arg("engine", "str | nil").default(|| Value::Nil).doc(
            "Backend: `clipper` (default; fast, fixed-point) or `cgal` (slower, exact-arithmetic)."
          ),
        ]
      ),
    ]),
  def("simplify_path")
    .imp(imp!(simplify_path::simplify_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "path",
        "Removes vertices from the straight runs of a path (Ramer–Douglas–Peucker) while keeping \
         every remaining point of the original within `tolerance` of the result. Curve segments \
         are kept verbatim, and critical points marked by producers (`path_union`, `offset_path`, \
         `alpha_wrap_2d`, `discretize_path`, …) are never removed, so `critical_points` survive; \
         authored joints from pen ops / `polygon` are all candidates. Use it to thin dense \
         polylines (boolean/wrap output, traced text, SVG) before sweeping, lerping, or further \
         booleans.",
        args![
          arg("path", "path").doc(
            "A path. Lazy paths (e.g. `lerp_paths`) are discretized first at the ambient curve \
             angle."
          ),
          arg("tolerance", "num").default(|| Value::Float(0.01)).doc(
            "Max distance (in path units) any removed vertex may lie from the simplified outline. \
             0 only removes collinear vertices."
          ),
        ]
      ),
      sig(
        "path",
        "Tolerance-first form for pipelines: `path | simplify_path(0.02)`.",
        args![
          arg("tolerance", "num").doc(
            "Max distance (in path units) any removed vertex may lie from the simplified outline."
          ),
          arg("path", "path").doc("A path."),
        ]
      ),
    ]),
  def("contour")
    .imp(imp!(contour::contour_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "path",
        "Traces the level set `field(uv) == level` inside `bounds` as polylines: closed loops \
         where the curve stays inside, open runs ending exactly on the bounds where it leaves.  \
         The field is a black box sampled on an adaptive grid (64 cells across the bounds, \
         subdivided where a crossing could hide, down to ~0.03% of the bounds' diagonal); \
         features thinner than that, or invisible to the sampled slope (e.g. a spike between \
         samples), can be missed.  Crossings are bisected onto the curve, so every vertex lies on \
         it to float precision.  Where the field is exactly `level` over an area, the boundary of \
         that area (seen from the `< level` side) is traced.",
        args![
          arg("field", "|uv: vec2|: num").doc("Scalar field over the plane."),
          arg("bounds", "path | seq<vec2 | seq<vec2>>")
            .doc("Closed region to trace inside (subpaths combine even-odd)."),
          arg("level", "num")
            .default(|| Value::Float(0.))
            .doc("Iso-value to trace."),
          arg("tolerance", "num | nil").default(|| Value::Nil).doc(
            "Max distance between the polylines and the true curve; segments are subdivided onto \
             the curve until within it.  Defaults to 0.1% of the bounds' diagonal."
          ),
        ]
      ),
      sig(
        "path",
        "Bounds-first form for pipelines: `rect(v2(0), v2(1)) | contour(|p| len(p) - 0.5)`.",
        args![
          arg("bounds", "path | seq<vec2 | seq<vec2>>").doc("Closed region to trace inside."),
          arg("field", "|uv: vec2|: num").doc("Scalar field over the plane."),
          arg("level", "num")
            .default(|| Value::Float(0.))
            .doc("Iso-value to trace."),
          arg("tolerance", "num | nil")
            .default(|| Value::Nil)
            .doc("Max distance between the polylines and the true curve."),
        ]
      ),
    ]),
  def("contour_region")
    .imp(imp!(contour::contour_region_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "path",
        "The part of `bounds` where `field(uv)` is below `level` (or above it, with `side`), as \
         closed loops: `contour`'s curves joined along the stretches of the bounds on that side, \
         so the result fills, booleans and extrudes like any closed path.  Outer loops wind \
         counter-clockwise and holes clockwise.  Where the whole of `bounds` is on that side it \
         comes back as it is; where none is, the path is empty.  Tracing limits are `contour`'s.",
        args![
          arg("field", "|uv: vec2|: num").doc("Scalar field over the plane."),
          arg("bounds", "path | seq<vec2 | seq<vec2>>")
            .doc("Closed region to trace inside (subpaths combine even-odd)."),
          arg("level", "num")
            .default(|| Value::Float(0.))
            .doc("Iso-value separating the two sides."),
          arg("tolerance", "num | nil").default(|| Value::Nil).doc(
            "Max distance between the loops and the true curve.  Defaults to 0.1% of the bounds' \
             diagonal."
          ),
          arg("side", "str")
            .default(|| Value::String("below".into()))
            .doc("Which side to keep: `\"below\"` (`field < level`) or `\"above\"`."),
        ]
      ),
      sig(
        "path",
        "Bounds-first form for pipelines: `rect(v2(0), v2(1)) | contour_region(|p| len(p) - 0.5)`.",
        args![
          arg("bounds", "path | seq<vec2 | seq<vec2>>").doc("Closed region to trace inside."),
          arg("field", "|uv: vec2|: num").doc("Scalar field over the plane."),
          arg("level", "num")
            .default(|| Value::Float(0.))
            .doc("Iso-value separating the two sides."),
          arg("tolerance", "num | nil")
            .default(|| Value::Nil)
            .doc("Max distance between the loops and the true curve."),
          arg("side", "str")
            .default(|| Value::String("below".into()))
            .doc("Which side to keep: `\"below\"` (`field < level`) or `\"above\"`."),
        ]
      ),
    ]),
  def("discretize_path")
    .imp(imp!(trace_path::discretize_path_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "path",
      "Replaces every continuous curve in the input path with a polyline of straight line \
       segments, returning a new path.\n\nThis is the same discretization step that `path_union` \
       / `offset_path` apply internally before handing geometry to Clipper2; running it \
       explicitly is useful for inspecting the polyline that those operations would see, or for \
       paths where polyline-only consumers need a guaranteed-segment-only input.\n\nUses adaptive \
       sampling driven by the global or explicit `curve_angle_degrees`, including lazy paths. \
       Lazy sampling starts from `sample_count` uniform probes plus known critical points and \
       segment boundaries, then refines between them. Existing anchors are retained; additional \
       refinement vertices are not marked as creases. Finite probes can miss arbitrary black-box \
       oscillations; increase `sample_count` if needed.",
      args![
        arg("path", "path").doc(
          "A path. Concrete and lazy paths both use adaptive sampling and preserve existing \
           critical points."
        ),
        arg("curve_angle_degrees", "num")
          .default(|| Value::Nil)
          .doc("Max turning angle (degrees) per segment when discretizing curves."),
        arg("sample_count", "int").default(|| Value::Int(128)).doc(
          "Initial uniform probe count for lazy paths, augmented by critical points and adaptive \
           refinement; not an output cap."
        ),
      ]
    ),]),
  def("path_segments")
    .imp(imp!(path_segments_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<map>",
      "Returns a sequence of tagged dicts, one per segment of the path, in subpath traversal \
       order with the path's transform applied.\n\nEvery segment dict has these common fields:\n- \
       `type`: `\"line\"` | `\"quad\"` | `\"cubic\"` | `\"arc\"`\n- `start`, `end`: vec2 \
       endpoints\n- `length`: arc length of the segment\n- `subpath`: int - index of the parent \
       subpath\n- `closed`: bool - whether the parent subpath is closed\n- `t_start`, `t_end`: \
       floats in [0, 1] - arc-length parameters within the parent subpath\n- `t_start_global`, \
       `t_end_global`: floats in [0, 1] - arc-length parameters across the full path\n\nPer-type \
       extras:\n- `quad`: `ctrl: vec2`\n- `cubic`: `ctrl1: vec2`, `ctrl2: vec2`\n- `arc`: \
       `center: vec2`, `rx: num`, `ry: num`, `x_axis_rotation: num` (radians), `large_arc: bool`, \
       `sweep: bool`, `theta_start: num`, `theta_delta: num`\n\nThe path's `reverse` flag is a \
       sampling-order concern and is intentionally not honoured here; segments are always emitted \
       in their as-built order.\n\nOnly works with paths that expose segment topology (i.e. those \
       backed by a path tracer); paths from `catmull_rom` / `lerp_paths` are not supported.",
      args![arg("path", "path").doc("path from any path constructor or op / boolean ops."),]
    ),]),
  def("path")
    .imp(imp!(path_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "path",
        "Groups paths into one path whose subpaths run in order. Concrete inputs are merged into \
         a single flat list of subpaths; lazy inputs (`lerp_paths`, `catmull_rom`, `path(fn)`) \
         are kept as they are. `path()` is the empty path, the usual start of a pen-op chain: \
         `path() | move(0, 0) | line(1, 1) | close`.",
        args![
          arg("items", "seq<path | seq | nil> | path | nil")
            .default(|| Value::Nil)
            .doc(
              "A path, a sequence of paths, or nested sequences of them; `nil` entries are \
               skipped."
            ),
          arg("fill_rule", "str | num | nil")
            .default(|| Value::Nil)
            .doc(
              "Fill rule for the grouped path (`\"nonzero\"`, `\"evenodd\"`, `\"positive\"`, \
               `\"negative\"`). When omitted it is inherited if every item agrees; conflicting \
               rules are an error."
            ),
        ]
      ),
      sig(
        "path",
        "Wraps a `|t: num|: vec2` callable as a lazy path. It has no draw commands, so pen ops \
         and `path_segments` need `discretize_path` first; everything else samples it.",
        args![
          arg("f", "|t: float|: vec2")
            .cb(&["Parameter along the path, from 0 to 1"])
            .doc("A `|t: num|: vec2` callable sampled over `t` in [0, 1]."),
          arg("closed", "bool | nil").default(|| Value::Nil).doc(
            "Whether the sampled curve is a closed loop. When nil it is inferred from whether \
             `f(0)` and `f(1)` coincide."
          ),
        ]
      ),
    ]),
  def("circle")
    .imp(imp!(circle_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "path",
        "Closed circular path built from two arcs, starting at the rightmost point and running \
         counter-clockwise.",
        args![
          arg("center", "vec2").doc("Center of the circle."),
          arg("radius", "num").doc("Radius of the circle."),
        ]
      ),
      sig(
        "path",
        "Closed circular path built from two arcs, starting at the rightmost point and running \
         counter-clockwise.",
        args![
          arg("cx", "num").doc("Center x."),
          arg("cy", "num").doc("Center y."),
          arg("radius", "num").doc("Radius of the circle."),
        ]
      ),
    ]),
  def("rect")
    .imp(imp!(rect_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "path",
        "Closed rectangular path traced counter-clockwise from the top-right corner.",
        args![
          arg("center", "vec2").doc("Center of the rectangle."),
          arg("size", "vec2 | num")
            .doc("Width and height as a `vec2`, or one number for a square."),
        ]
      ),
      sig(
        "path",
        "Closed rectangular path traced counter-clockwise from the top-right corner.",
        args![
          arg("cx", "num").doc("Center x."),
          arg("cy", "num").doc("Center y."),
          arg("width", "num").doc("Width."),
          arg("height", "num").doc("Height."),
        ]
      ),
    ]),
  def("polygon")
    .imp(imp!(polygon_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "path",
      "Closed path through `points`, joined by straight segments and closed back to the first \
       point.",
      args![arg("points", "seq<vec2>").doc("Sequence of `vec2` vertices (at least 3 distinct)."),]
    ),]),
  def("polyline")
    .imp(imp!(polyline_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "path",
      "Open path through `points`, joined by straight segments.",
      args![arg("points", "seq<vec2>").doc("Sequence of `vec2` vertices (at least 2)."),]
    ),]),
  def("move")
    .imp(imp!(move_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "path",
        "Pen op: starts a new subpath at the given point. Pen ops append to the open last \
         subpath; on a closed or empty path they start a new subpath from the current point (the \
         last subpath's end, its start if it is closed, or the origin when the path is empty). \
         Chain them with `|`: `path() | move(0, 0) | line(1, 0) | close`.",
        args![
          arg("x", "num").doc("X of the new subpath start."),
          arg("y", "num").doc("Y of the new subpath start."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Pen op: starts a new subpath at the given point. Pen ops append to the open last \
         subpath; on a closed or empty path they start a new subpath from the current point (the \
         last subpath's end, its start if it is closed, or the origin when the path is empty). \
         Chain them with `|`: `path() | move(0, 0) | line(1, 0) | close`.",
        args![
          arg("to", "vec2").doc("Start of the new subpath."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
    ]),
  def("line")
    .imp(imp!(line_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "path",
        "Pen op: straight segment from the current point. Pen ops append to the open last \
         subpath; on a closed or empty path they start a new subpath from the current point (the \
         last subpath's end, its start if it is closed, or the origin when the path is empty). \
         Chain them with `|`: `path() | move(0, 0) | line(1, 0) | close`.",
        args![
          arg("x", "num").doc("X of the segment end."),
          arg("y", "num").doc("Y of the segment end."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Pen op: straight segment from the current point. Pen ops append to the open last \
         subpath; on a closed or empty path they start a new subpath from the current point (the \
         last subpath's end, its start if it is closed, or the origin when the path is empty). \
         Chain them with `|`: `path() | move(0, 0) | line(1, 0) | close`.",
        args![
          arg("to", "vec2").doc("End of the segment."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
    ]),
  def("quadratic_bezier")
    .imp(imp!(quadratic_bezier_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["quad", "quad_bezier"])
    .sigs(sigs![
      sig(
        "path",
        "Pen op: quadratic Bézier from the current point through `ctrl` to `to`.",
        args![
          arg("ctrl", "vec2").doc("Control point."),
          arg("to", "vec2").doc("End point."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Pen op: quadratic Bézier from the current point through `(cx, cy)` to `(x, y)`.",
        args![
          arg("cx", "num").doc("Control point x."),
          arg("cy", "num").doc("Control point y."),
          arg("x", "num").doc("End x."),
          arg("y", "num").doc("End y."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
    ]),
  def("smooth_quadratic_bezier")
    .imp(imp!(smooth_quadratic_bezier_impl(
      def_ix, arg_refs, args, kwargs
    )))
    .aliases(&["smooth_quad", "smooth_quad_bezier"])
    .sigs(sigs![
      sig(
        "path",
        "Pen op: quadratic Bézier whose control point mirrors the previous quadratic's across the \
         current point (the current point itself when there is none), like SVG `T`.",
        args![
          arg("to", "vec2").doc("End point."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Pen op: quadratic Bézier whose control point mirrors the previous quadratic's across the \
         current point (the current point itself when there is none), like SVG `T`.",
        args![
          arg("x", "num").doc("End x."),
          arg("y", "num").doc("End y."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
    ]),
  def("cubic_bezier")
    .imp(imp!(cubic_bezier_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["cubic"])
    .sigs(sigs![
      sig(
        "path",
        "Pen op: cubic Bézier from the current point with control points `ctrl1` and `ctrl2` to \
         `to`.",
        args![
          arg("ctrl1", "vec2").doc("First control point."),
          arg("ctrl2", "vec2").doc("Second control point."),
          arg("to", "vec2").doc("End point."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Pen op: cubic Bézier from the current point with control points `(c1x, c1y)` and `(c2x, \
         c2y)` to `(x, y)`.",
        args![
          arg("c1x", "num").doc("First control point x."),
          arg("c1y", "num").doc("First control point y."),
          arg("c2x", "num").doc("Second control point x."),
          arg("c2y", "num").doc("Second control point y."),
          arg("x", "num").doc("End x."),
          arg("y", "num").doc("End y."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
    ]),
  def("smooth_cubic_bezier")
    .imp(imp!(smooth_cubic_bezier_impl(
      def_ix, arg_refs, args, kwargs
    )))
    .aliases(&["smooth_cubic", "smooth_bezier"])
    .sigs(sigs![
      sig(
        "path",
        "Pen op: cubic Bézier whose first control point mirrors the previous cubic's second \
         across the current point (the current point itself when there is none), like SVG `S`.",
        args![
          arg("ctrl2", "vec2").doc("Second control point."),
          arg("to", "vec2").doc("End point."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Pen op: cubic Bézier whose first control point mirrors the previous cubic's second \
         across the current point (the current point itself when there is none), like SVG `S`.",
        args![
          arg("c2x", "num").doc("Second control point x."),
          arg("c2y", "num").doc("Second control point y."),
          arg("x", "num").doc("End x."),
          arg("y", "num").doc("End y."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
    ]),
  def("arc")
    .imp(imp!(arc_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "path",
        "Pen op: elliptical arc from the current point to the end point with radii `rx`, `ry` and \
         x-axis rotation `x_axis_rotation` (degrees), following SVG's arc parameterization. \
         `large_arc` picks the longer of the two candidate arcs; `sweep` picks the \
         counter-clockwise one. The short forms use `large_arc=false, sweep=true`.",
        args![
          arg("rx", "num").doc("X radius."),
          arg("ry", "num").doc("Y radius."),
          arg("x_axis_rotation", "num").doc("Rotation of the ellipse's x axis in degrees."),
          arg("large_arc", "bool").doc("Take the larger of the two arcs."),
          arg("sweep", "bool").doc("Sweep counter-clockwise."),
          arg("to", "vec2").doc("End point."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Pen op: elliptical arc from the current point to the end point with radii `rx`, `ry` and \
         x-axis rotation `x_axis_rotation` (degrees), following SVG's arc parameterization. \
         `large_arc` picks the longer of the two candidate arcs; `sweep` picks the \
         counter-clockwise one. The short forms use `large_arc=false, sweep=true`.",
        args![
          arg("rx", "num").doc("X radius."),
          arg("ry", "num").doc("Y radius."),
          arg("x_axis_rotation", "num").doc("Rotation of the ellipse's x axis in degrees."),
          arg("large_arc", "bool").doc("Take the larger of the two arcs."),
          arg("sweep", "bool").doc("Sweep counter-clockwise."),
          arg("x", "num").doc("End x."),
          arg("y", "num").doc("End y."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Pen op: elliptical arc from the current point to the end point with radii `rx`, `ry` and \
         x-axis rotation `x_axis_rotation` (degrees), following SVG's arc parameterization. \
         `large_arc` picks the longer of the two candidate arcs; `sweep` picks the \
         counter-clockwise one. The short forms use `large_arc=false, sweep=true`.",
        args![
          arg("rx", "num").doc("X radius."),
          arg("ry", "num").doc("Y radius."),
          arg("x_axis_rotation", "num").doc("Rotation of the ellipse's x axis in degrees."),
          arg("to", "vec2").doc("End point."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
      sig(
        "path",
        "Pen op: elliptical arc from the current point to the end point with radii `rx`, `ry` and \
         x-axis rotation `x_axis_rotation` (degrees), following SVG's arc parameterization. \
         `large_arc` picks the longer of the two candidate arcs; `sweep` picks the \
         counter-clockwise one. The short forms use `large_arc=false, sweep=true`.",
        args![
          arg("rx", "num").doc("X radius."),
          arg("ry", "num").doc("Y radius."),
          arg("x_axis_rotation", "num").doc("Rotation of the ellipse's x axis in degrees."),
          arg("x", "num").doc("End x."),
          arg("y", "num").doc("End y."),
          arg("path", "path")
            .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
        ]
      ),
    ]),
  def("close")
    .imp(builtin_fn!(close, |c| {
      pen(c.arg_refs, c.args, c.kwargs, 0, "close", DrawCommand::Close)
    }))
    .sigs(sigs![sig(
      "path",
      "Pen op: closes the open last subpath with a straight segment back to its start. No-op when \
       the last subpath is already closed or empty.",
      args![arg("path", "path")
        .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),]
    ),]),
  def("close_all")
    .imp(builtin_fn!(close_all, |c| {
      let path = c.arg(0).as_path().unwrap();
      Ok(Value::Path(Rc::new(path.close_all()?)))
    }))
    .sigs(sigs![sig(
      "path",
      "Closes every open subpath of the path.",
      args![arg("path", "path")
        .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),]
    ),]),
  def("fill_rule")
    .imp(imp!(fill_rule_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "path",
      "Returns the path with the given fill rule, which tessellation, rasterization and boolean \
       ops read from the path when they are not given one explicitly.",
      args![
        arg("rule", "str | num").doc(
          "One of `\"nonzero\"`, `\"evenodd\"`, `\"positive\"`, `\"negative\"` (or the Clipper2 \
           numeric code)."
        ),
        arg("path", "path")
          .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),
      ]
    ),]),
  def("trim_path")
    .imp(imp!(trim_path_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .aliases(&["path_trim"])
    .sigs(sigs![sig(
      "path",
      "Returns a new path covering the portion of `path` between `start` and `end`.\n\nTrimming \
       is done in the global arc-length parameterization that spans all subpaths, so \
       `start`/`end` cut across the concatenated subpaths; iterate `path_subpaths` first to trim \
       an individual subpath. Negative bounds count back from the end (e.g. `trim_path(p, \
       start=4, end=-4, unit='distance')` drops 4 units from each end).\n\nFor tracer-backed \
       paths the result is a real sliced path: lines, beziers and arcs keep their exact geometry \
       and every sharp corner inside the range is preserved. Black-box callables are wrapped and \
       resampled, with `distance` bounds resolved against a sampling-based length estimate.",
      args![
        arg("path", "path").doc(
          "A path. Concrete paths are sliced geometrically (curves and sharp corners preserved \
           exactly); lazy paths are wrapped and resampled over the trimmed range."
        ),
        arg("start", "num | nil").default(|| Value::Nil).doc(
          "Start of the kept range. Negative values count back from the end. `nil` keeps from the \
           path start."
        ),
        arg("end", "num | nil").default(|| Value::Nil).doc(
          "End of the kept range. Negative values count back from the end. `nil` keeps to the \
           path end."
        ),
        arg("unit", "str")
          .default(|| Value::String("t".to_owned()))
          .doc(
            "`\"t\"` (default) treats `start`/`end` as normalized arc-length parameters in [0, \
             1]; `\"distance\"` treats them as arc-length distances."
          ),
      ]
    ),]),
  def("path_frame")
    .imp(imp!(path_frame_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "map",
      "Samples a path at parameter `t` and returns a frame dict `{pos: vec2, tangent: vec2, \
       normal: vec2}`.\n\n- `pos`: the path point `p(t)`.\n- `tangent`: a unit vector along the \
       path direction, computed via central finite difference (with one-sided fallback at t=0 and \
       t=1).\n- `normal`: a unit vector perpendicular to the tangent. By default it's the \
       left-perpendicular (counter-clockwise rotation by 90°). For closed subpaths whose \
       orientation can be determined, it is flipped to consistently point inward when \
       `inward_normal` is true.\n\nUseful for sweeps, ribbons, offset constructions, or any \
       procedural geometry that needs to follow a path with a consistent local frame.",
      args![
        arg("t", "num").doc("Arc-length parameter in [0, 1]; clamped if out of range."),
        arg("path", "path").doc("path."),
        arg("inward_normal", "bool")
          .default(|| Value::Bool(true))
          .doc(
            "When true and `t` lies inside a closed subpath whose orientation can be determined, \
             the normal is flipped to point inward (toward the interior of the closed shape) \
             regardless of CW/CCW winding. For open subpaths or paths without topology, has no \
             effect; the normal is the left-perpendicular of the tangent."
          ),
      ]
    ),]),
  def("polyline_frames")
    .imp(imp!(polyline_frames::polyline_frames_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "seq<map>",
        "Samples a polyline (a `Seq<Vec2>` or `Seq<Vec3>` of points) at a set of positions and \
         returns a `Seq` of frame dicts.\n\nvec2 polylines yield `{t, pos, tangent, normal}`; \
         vec3 polylines additionally yield `binormal`.  `t` is normalized arc length in [0, 1], \
         so evenly-spaced `t` gives evenly-spaced points no matter how the input vertices are \
         distributed.  Values outside [0, 1] are clamped.\n\nFrames are piecewise constant per \
         segment: a sample lands on a segment and takes that segment's direction, with `pos` \
         interpolated along it.  Pass `smooth` to blend orientation across corners instead of \
         snapping.\n\nThis is the polyline counterpart to `path_frame`, which works on continuous \
         2D paths.  Every call walks the whole point sequence to build its arc-length table, so \
         it's built for short static point lists (tens of points) sampled in one shot — not for \
         repeated random access into long paths.  Consecutive duplicate points are dropped.",
        args![
          arg("points", "seq<vec2 | vec3>").doc(
            "Sequence of `vec2` or `vec3` points defining the polyline.  All points must be the \
             same type.  At least 2 distinct points are required (3 when `closed=true`)."
          ),
          arg("n", "int").doc(
            "Number of evenly-spaced (in arc length) samples.  Open polylines sample inclusively, \
             `t = i / (n - 1)`, so the first and last samples land exactly on the endpoints.  \
             Closed polylines sample half-open, `t = i / n`, so the wrap-around sample doesn't \
             duplicate the first."
          ),
          arg("closed", "bool").default(|| Value::Bool(false)).doc(
            "When true the polyline is treated as a loop: a closing segment from the last point \
             back to the first is added, and frames stay coherent across the seam."
          ),
          arg("smooth", "num").default(|| Value::Float(0.)).doc(
            "Turn-smoothing band half-width, in world units of arc length.  `0` (the default) \
             gives the exact per-segment frame, so orientation snaps at each vertex.  Otherwise \
             the frame blends from the incoming to the outgoing segment's frame over `smooth` \
             units either side of the corner.  Automatically clamped per-corner to half the \
             shorter adjacent segment, so bands never overlap and no value is ever \"too large\"."
          ),
          arg("up", "vec3 | nil").default(|| Value::Nil).doc(
            "vec3 polylines only.  When set, `normal` is `tangent × up`, giving a fixed-reference \
             frame that never rolls — usually what you want when placing upright objects like \
             pillars along a ground path.  When nil (the default), normals are \
             parallel-transported segment to segment (rotation-minimizing), which stays coherent \
             on spines that turn out of any single plane.  Errors if passed for a vec2 polyline."
          ),
          arg("inward_normal", "bool")
            .default(|| Value::Bool(true))
            .doc(
              "vec2 polylines only.  When true and the polyline is closed, the normal is flipped \
               to point into the interior regardless of CW/CCW winding, matching `path_frame`.  \
               No effect on open or vec3 polylines."
            ),
        ]
      ),
      sig(
        "seq<map>",
        "Samples a polyline (a `Seq<Vec2>` or `Seq<Vec3>` of points) at a set of positions and \
         returns a `Seq` of frame dicts.\n\nvec2 polylines yield `{t, pos, tangent, normal}`; \
         vec3 polylines additionally yield `binormal`.  `t` is normalized arc length in [0, 1], \
         so evenly-spaced `t` gives evenly-spaced points no matter how the input vertices are \
         distributed.  Values outside [0, 1] are clamped.\n\nFrames are piecewise constant per \
         segment: a sample lands on a segment and takes that segment's direction, with `pos` \
         interpolated along it.  Pass `smooth` to blend orientation across corners instead of \
         snapping.\n\nThis is the polyline counterpart to `path_frame`, which works on continuous \
         2D paths.  Every call walks the whole point sequence to build its arc-length table, so \
         it's built for short static point lists (tens of points) sampled in one shot — not for \
         repeated random access into long paths.  Consecutive duplicate points are dropped.",
        args![
          arg("points", "seq<vec2 | vec3>").doc(
            "Sequence of `vec2` or `vec3` points defining the polyline.  All points must be the \
             same type.  At least 2 distinct points are required (3 when `closed=true`)."
          ),
          arg("t", "seq<num>").doc(
            "Explicit sample positions as a sequence of numbers, each a normalized arc-length \
             parameter in [0, 1] (clamped if out of range).  Order is arbitrary; output frames \
             are returned in the order given."
          ),
          arg("closed", "bool").default(|| Value::Bool(false)).doc(
            "When true the polyline is treated as a loop: a closing segment from the last point \
             back to the first is added, and frames stay coherent across the seam."
          ),
          arg("smooth", "num").default(|| Value::Float(0.)).doc(
            "Turn-smoothing band half-width, in world units of arc length.  `0` (the default) \
             gives the exact per-segment frame, so orientation snaps at each vertex.  Otherwise \
             the frame blends from the incoming to the outgoing segment's frame over `smooth` \
             units either side of the corner.  Automatically clamped per-corner to half the \
             shorter adjacent segment, so bands never overlap and no value is ever \"too large\"."
          ),
          arg("up", "vec3 | nil").default(|| Value::Nil).doc(
            "vec3 polylines only.  When set, `normal` is `tangent × up`, giving a fixed-reference \
             frame that never rolls — usually what you want when placing upright objects like \
             pillars along a ground path.  When nil (the default), normals are \
             parallel-transported segment to segment (rotation-minimizing), which stays coherent \
             on spines that turn out of any single plane.  Errors if passed for a vec2 polyline."
          ),
          arg("inward_normal", "bool")
            .default(|| Value::Bool(true))
            .doc(
              "vec2 polylines only.  When true and the polyline is closed, the normal is flipped \
               to point into the interior regardless of CW/CCW winding, matching `path_frame`.  \
               No effect on open or vec3 polylines."
            ),
        ]
      ),
    ]),
];

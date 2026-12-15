use super::prelude::*;
use crate::builtins::*;

const CONCAT_CHANNELS_DESC: &str =
  "Joins the channels of several same-sized textures into one texture, in argument order (numpy \
   `concatenate(axis=-1)`).  A numeric argument contributes one channel filled with that \
   constant.  At least one argument must be a texture; it fixes the output dims, wrap mode, and \
   placement transform.  Total channels must be <= 4.\n\nThe idiom for compositing with a mask \
   sourced from an unrelated texture: `concat_channels(rgb, mask)` builds an RGBA stamp for \
   `blit`.";

const CONCAT_CHANNELS_ARG_DESC: &str =
  "Texture whose channels are appended in order, or a constant filling a single channel";

const MORPH_RADIUS_DESC: &str = "Box structuring-element radius in pixels; the window is \
                                 (2r+1)x(2r+1).  <= 0 is a no-op for `morph_open`/`morph_close` \
                                 and yields an all-zero result for the difference forms.";

pub const DEFS: &[FnDef] = &[
  def("texture_levels")
    .imp(imp!(img_ops::texture_levels_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Photoshop-style levels: `out_lo + (out_hi - out_lo) * clamp((x - in_lo) / (in_hi - in_lo), \
       0, 1)^(1/gamma)` on color channels; alpha is preserved on 4-channel textures.",
      args![
        arg("in_lo", "num").doc("Input black point"),
        arg("in_hi", "num").doc("Input white point"),
        arg("out_lo", "num").doc("Output level for the black point (swap with `out_hi` to invert)"),
        arg("out_hi", "num").doc("Output level for the white point"),
        arg("gamma", "num").doc("Midtone gamma; > 1 brightens midtones, < 1 darkens"),
        arg("texture", "texture"),
      ]
    ),]),
  def("input_image_levels")
    .imp(imp!(img_ops::input_image_levels_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "texture",
      "An interactively-editable levels adjustment (`texture_levels` with UI-configured params \
       over a histogram); returns the adjusted texture.",
      args![
        arg("name", "str")
          .doc("Stable control id, scoped to the node. Also the default panel label."),
        arg("texture", "texture").doc(
          "Input texture; also sources the histogram shown behind the control.  Put this \
           downstream of expensive synthesis so scrubbing stays cheap."
        ),
        arg("default", "map | nil").default(|| Value::Nil).doc(
          "Optional map with any of the keys in_lo/in_hi/out_lo/out_hi/gamma; missing keys use \
           identity values."
        ),
        arg("label", "str")
          .default(|| Value::Nil)
          .doc("Display label override; defaults to `name`."),
      ]
    ),]),
  def("resize")
    .imp(imp!(img_ops::resize_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Resamples a texture to new dimensions via a separable filter.  Downsampling is \
       area-correct (the kernel widens with the minification ratio); boundaries respect the \
       texture's wrap mode.",
      args![
        arg("width", "int").doc("Output width in pixels"),
        arg("height", "int").doc("Output height in pixels"),
        arg("texture", "texture"),
        arg("filter", "str")
          .default(|| Value::String("mitchell".to_owned()))
          .doc("\"nearest\", \"box\", \"triangle\", \"mitchell\" (the default), or \"lanczos3\""),
      ]
    ),]),
  def("dilate")
    .imp(builtin_fn!(dilate, |c| {
      img_ops::dilate_erode_impl(true, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "texture",
      "Morphological dilation (per-channel running max over a box window), wrap-aware at \
       boundaries.  O(1) per pixel at any radius.",
      args![
        arg("radius", "int").doc(
          "Box structuring-element radius in pixels; the window is (2r+1)x(2r+1).  <= 0 returns \
           the input unchanged."
        ),
        arg("texture", "texture"),
      ]
    ),]),
  def("erode")
    .imp(builtin_fn!(erode, |c| {
      img_ops::dilate_erode_impl(false, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "texture",
      "Morphological erosion (per-channel running min over a box window), wrap-aware at \
       boundaries.  O(1) per pixel at any radius.",
      args![
        arg("radius", "int").doc(
          "Box structuring-element radius in pixels; the window is (2r+1)x(2r+1).  <= 0 returns \
           the input unchanged."
        ),
        arg("texture", "texture"),
      ]
    ),]),
  def("texture_std")
    .imp(imp!(texture::texture_std_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "oneof<float | vec2 | vec3 | vec4>",
      "Per-channel population standard deviation over all pixels; returns a float for 1-channel \
       textures, vec2/vec3/vec4 otherwise",
      args![arg("texture", "texture"),]
    ),]),
  def("texture_quantile")
    .imp(imp!(texture::texture_quantile_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "oneof<float | vec2 | vec3 | vec4>",
      "Per-channel value at quantile `q` (e.g. `texture_quantile(t, 0.7)` is the threshold above \
       which 30% of pixels lie); returns a float for 1-channel textures, vec2/vec3/vec4 \
       otherwise.  Exact for textures up to 64k pixels, estimated from a 64k stride-sample above \
       that.",
      args![
        arg("texture", "texture"),
        arg("q", "num").doc("Quantile in [0, 1]: 0 = min, 0.5 = median, 1 = max"),
      ]
    ),]),
  def("texture_standardize")
    .imp(imp!(img_ops::texture_standardize_impl(
      arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "texture",
      "Per-channel `(x - mean) / std`, so every channel has mean 0 and std 1 (the convention \
       `spectral_noise` emits; makes any roughly-Gaussian field interchangeable with it and \
       usable with z-score ramp stops).  A constant channel maps to 0.",
      args![arg("texture", "texture"),]
    ),]),
  def("texture_equalize")
    .imp(imp!(img_ops::texture_equalize_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Per-channel histogram equalization: maps each value to its empirical CDF, so the output is \
       uniformly distributed on [0, 1] whatever the input's distribution (min -> 0, median -> \
       0.5, max -> 1).  Thresholding the result at `p` covers exactly `1 - p` of the pixels.",
      args![arg("texture", "texture"),]
    ),]),
  def("texture_min")
    .imp(builtin_fn!(texture_min, |c| {
      texture::texture_reduce_impl(texture::ReduceKind::Min, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "oneof<float | vec2 | vec3 | vec4>",
      "Per-channel minimum over all pixels; returns a float for 1-channel textures, \
       vec2/vec3/vec4 otherwise",
      args![arg("texture", "texture"),]
    ),]),
  def("texture_max")
    .imp(builtin_fn!(texture_max, |c| {
      texture::texture_reduce_impl(texture::ReduceKind::Max, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "oneof<float | vec2 | vec3 | vec4>",
      "Per-channel maximum over all pixels; returns a float for 1-channel textures, \
       vec2/vec3/vec4 otherwise",
      args![arg("texture", "texture"),]
    ),]),
  def("texture_mean")
    .imp(builtin_fn!(texture_mean, |c| {
      texture::texture_reduce_impl(texture::ReduceKind::Mean, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "oneof<float | vec2 | vec3 | vec4>",
      "Per-channel mean over all pixels; returns a float for 1-channel textures, vec2/vec3/vec4 \
       otherwise",
      args![arg("texture", "texture"),]
    ),]),
  def("texture_zip")
    .imp(imp!(texture::texture_zip_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Combines two or more textures into a new one by invoking a callable once per pixel with \
       the corresponding texel of each input.  \n\nAll inputs must have identical dimensions; \
       channel counts are independent.  The result inherits its dimensions, wrap mode, transform, \
       filters, and format from the FIRST input; the others contribute pixels only.  \n\nA \
       single-element seq is allowed and behaves like `map` over that texture.  \n\nLike `map` \
       over a texture and `texture` generators, the body is auto-vectorized into whole-texture \
       kernel passes when it stays inside the supported set; conditionals lower to an exact \
       per-texel select, so masked/conditional blends are as fast as dedicated builtins would be.  \
       Watch the usual fallback triggers: conditional arms must have matching arity, an int arm \
       (`if c { v } else { 0 }`) falls back (write `0.`), and an `if` without `else` or an early \
       `return` falls back.",
      args![
        arg("fn", "fn").doc(
          "Callable with signature `|in0, in1, ..., uv: vec2, x_ix: int, y_ix: int|: float | vec2 \
           | vec3 | vec4`, invoked once per pixel.  One leading param per input texture, each \
           typed by that texture\'s channel count (1ch -> float, 2ch -> vec2, ...); channel \
           counts may differ freely between inputs.  Trailing params may be omitted.  The return \
           type sets the output\'s channel count."
        ),
        arg("textures", "seq<texture>").doc(
          "Seq of one or more textures with matching dims (channel counts may differ), zipped \
           per-texel and bound to the callable\'s leading params in order"
        ),
      ]
    ),]),
  // Longest-first: `get_args` returns the first signature that validates without
  // checking that every positional was consumed, so a shorter arity listed first
  // would shadow the longer ones and silently drop the trailing args.
  def("concat_channels")
    .imp(imp!(img_ops::concat_channels_impl(arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "texture",
        CONCAT_CHANNELS_DESC,
        args![
          arg("a", "texture | num").doc(CONCAT_CHANNELS_ARG_DESC),
          arg("b", "texture | num").doc(CONCAT_CHANNELS_ARG_DESC),
          arg("c", "texture | num").doc(CONCAT_CHANNELS_ARG_DESC),
          arg("d", "texture | num").doc(CONCAT_CHANNELS_ARG_DESC),
        ]
      ),
      sig(
        "texture",
        CONCAT_CHANNELS_DESC,
        args![
          arg("a", "texture | num").doc(CONCAT_CHANNELS_ARG_DESC),
          arg("b", "texture | num").doc(CONCAT_CHANNELS_ARG_DESC),
          arg("c", "texture | num").doc(CONCAT_CHANNELS_ARG_DESC),
        ]
      ),
      sig(
        "texture",
        CONCAT_CHANNELS_DESC,
        args![
          arg("a", "texture | num").doc(CONCAT_CHANNELS_ARG_DESC),
          arg("b", "texture | num").doc(CONCAT_CHANNELS_ARG_DESC),
        ]
      ),
    ]),
  def("crop")
    .imp(imp!(img_ops::crop_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "O(1) rectangular crop view; no pixels are copied.  Equivalent to `t[y..y+h, x..x+w]`.  \
       `wrap` applies in view space, so a repeat-wrapped crop tiles the crop.",
      args![
        arg("x", "int").doc("Left edge of the crop, in pixels"),
        arg("y", "int").doc("Top edge of the crop, in pixels"),
        arg("w", "int").doc("Crop width in pixels; must be >= 1 and fit within the texture"),
        arg("h", "int").doc("Crop height in pixels; must be >= 1 and fit within the texture"),
        arg("texture", "texture"),
      ]
    ),]),
  def("sharpen")
    .imp(imp!(img_ops::sharpen_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Unsharp mask: `t + (t - blur(sigma, t)) * amt`.  The texture is the first arg so pipelines \
       partially apply: `t | sharpen(amt=0.3)`.",
      args![
        arg("texture", "texture"),
        arg("amt", "num").default(|| Value::Float(0.5)).doc(
          "Strength of the re-added high-frequency detail.  0 is a no-op; negative values soften."
        ),
        arg("sigma", "num").default(|| Value::Float(2.)).doc(
          "Gaussian radius of the blur subtracted to isolate detail; larger picks up coarser \
           features."
        ),
      ]
    ),]),
  def("texture_invert")
    .imp(builtin_fn!(texture_invert, |c| {
      let t = c.arg_refs[0]
        .resolve(c.args, c.kwargs)
        .as_texture()
        .unwrap();
      texture::texture_map_unary(t, |x| 1. - x)
    }))
    .sigs(sigs![sig(
      "texture",
      "Inverts every channel (`1 - x`), alpha included.",
      args![arg("texture", "texture"),]
    ),]),
  def("texture_normalize")
    .imp(imp!(img_ops::texture_normalize_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "texture",
      "Per-channel linear stretch of a window onto [0, 1], clamped: by default the exact [min, \
       max] (a constant channel maps to 0), or a mean/std-relative window via `sigmas`.  Useful \
       ahead of `texture_levels` / `input_image_levels` when a synthesis step's output range is \
       unknown; see `texture_standardize` / `texture_equalize` for the other normal forms.",
      args![
        arg("texture", "texture"),
        arg("sigmas", "num | seq<num> | vec2 | nil")
          .default(|| Value::Nil)
          .doc(
            "Window to stretch instead of the exact [min, max]: a number `k` maps `mean ± k*std` \
             to [0, 1] (2.5 covers ~99% of a Gaussian field; the tails clip instead of washing \
             out the contrast), or a signed `[lo, hi]` pair of z-positions (`[0., 2.]` maps \
             `mean..mean + 2*std`, everything below the mean to 0)."
          ),
      ]
    ),]),
  def("morph_open")
    .imp(builtin_fn!(morph_open, |c| {
      img_ops::morph_composite_impl(img_ops::MorphOp::Open, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "texture",
      "Morphological opening (erode then dilate): removes bright specks smaller than the \
       structuring element, leaving larger shapes at their original size.",
      args![
        arg("radius", "int").doc(MORPH_RADIUS_DESC),
        arg("texture", "texture"),
      ]
    ),]),
  def("morph_close")
    .imp(builtin_fn!(morph_close, |c| {
      img_ops::morph_composite_impl(img_ops::MorphOp::Close, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "texture",
      "Morphological closing (dilate then erode): fills dark pinholes and gaps smaller than the \
       structuring element.  Dual of `morph_open`.",
      args![
        arg("radius", "int").doc(MORPH_RADIUS_DESC),
        arg("texture", "texture"),
      ]
    ),]),
  def("morph_outline")
    .imp(builtin_fn!(morph_outline, |c| {
      img_ops::morph_composite_impl(img_ops::MorphOp::Outline, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "texture",
      "Morphological gradient (`dilate - erode`): a band straddling every edge, 2r+1 px wide.",
      args![
        arg("radius", "int").doc(MORPH_RADIUS_DESC),
        arg("texture", "texture"),
      ]
    ),]),
  def("morph_tophat")
    .imp(builtin_fn!(morph_tophat, |c| {
      img_ops::morph_composite_impl(img_ops::MorphOp::Tophat, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "texture",
      "White top-hat (`t - morph_open(t)`): isolates bright features smaller than the structuring \
       element.",
      args![
        arg("radius", "int").doc(MORPH_RADIUS_DESC),
        arg("texture", "texture"),
      ]
    ),]),
  def("morph_blackhat")
    .imp(builtin_fn!(morph_blackhat, |c| {
      img_ops::morph_composite_impl(img_ops::MorphOp::Blackhat, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "texture",
      "Black top-hat (`morph_close(t) - t`): isolates dark features smaller than the structuring \
       element.",
      args![
        arg("radius", "int").doc(MORPH_RADIUS_DESC),
        arg("texture", "texture"),
      ]
    ),]),
  def("materialize")
    .imp(builtin_fn!(materialize, |c| {
      let t = c.arg_refs[0]
        .resolve(c.args, c.kwargs)
        .as_texture()
        .unwrap();
      Ok(Value::Texture(texture::dense_rc(t)))
    }))
    .sigs(sigs![sig(
      "texture",
      "Copies a strided texture view (crop/swizzle/flip) into dense storage; no-op on \
       already-dense textures.  A perf hint only — every op accepts views directly.",
      args![arg("texture", "texture"),]
    ),]),
  def("flip_x")
    .imp(builtin_fn!(flip_x, |c| {
      let t = c.arg_refs[0]
        .resolve(c.args, c.kwargs)
        .as_texture()
        .unwrap();
      Ok(Value::Texture(Rc::new(t.flip_view(true, false))))
    }))
    .sigs(sigs![sig(
      "texture",
      "Mirrors a texture horizontally.  O(1): returns a view of the same pixel data.",
      args![arg("texture", "texture"),]
    ),]),
  def("flip_y")
    .imp(builtin_fn!(flip_y, |c| {
      let t = c.arg_refs[0]
        .resolve(c.args, c.kwargs)
        .as_texture()
        .unwrap();
      Ok(Value::Texture(Rc::new(t.flip_view(false, true))))
    }))
    .sigs(sigs![sig(
      "texture",
      "Mirrors a texture vertically.  O(1): returns a view of the same pixel data.",
      args![arg("texture", "texture"),]
    ),]),
  def("texture_transpose")
    .imp(builtin_fn!(texture_transpose, |c| {
      let t = c.arg_refs[0]
        .resolve(c.args, c.kwargs)
        .as_texture()
        .unwrap();
      Ok(Value::Texture(Rc::new(t.transpose_view())))
    }))
    .sigs(sigs![sig(
      "texture",
      "Swaps a texture's axes (`out[x, y] = in[y, x]`, so a WxH input yields HxW).  O(1): returns \
       a view of the same pixel data.  Column-wise versions of row-wise ops come from `transpose \
       | op | transpose`.",
      args![arg("texture", "texture"),]
    ),]),
  def("texture_roll")
    .imp(imp!(texture::roll_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Circularly shifts a texture by whole pixels: `out[x, y] = in[(x - dx) mod w, (y - dy) mod \
       h]`.  Always toroidal regardless of the texture's wrap mode; exact (no resampling).  For \
       fractional or per-pixel offsets use `sample`.",
      args![
        arg("dx", "int").doc(
          "Horizontal shift in pixels; positive moves content toward +x (right).  Any int; taken \
           modulo the width."
        ),
        arg("dy", "int").doc(
          "Vertical shift in pixels; positive moves content toward +y (down).  Any int; taken \
           modulo the height."
        ),
        arg("texture", "texture"),
      ]
    ),]),
  def("sample")
    .imp(imp!(texture::sample_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "oneof<float | vec2 | vec3 | vec4>",
      "Reads one texel-space value from a texture at a continuous coordinate, like a GPU texture \
       fetch: returns a float for 1-channel textures, vec2/vec3/vec4 otherwise.  All channels are \
       filtered independently (no alpha premultiplication).  \n\nThe main use is inside texel \
       closures, where it is the gather primitive that expresses warps, stretches, offsets, \
       displacement maps, polar remaps, and so on: `texture(w, h, |uv| sample(src, uv + v2(.05 * \
       sin(uv.y * tau), 0.)))`.  Such bodies auto-vectorize into a single gather pass over the \
       coordinate field.  The output stays tileable whenever the coordinate function is periodic \
       up to whole-texture translations.  Coordinates are floats, so exact pixel-index gathers \
       are written as `sample(src, (v2(x, y) + .5) / dims, filter=\"nearest\")`.",
      args![
        arg("texture", "texture"),
        arg("uv", "vec2").doc(
          "Continuous coordinate in the same space as texel-closure `uv` params: texel (x, y) is \
           centered at `((x + 0.5) / w, (y + 0.5) / h)`.  Any value; out-of-range coordinates \
           resolve through the wrap mode."
        ),
        arg("filter", "str")
          .default(|| Value::String("bilinear".to_owned()))
          .doc(
            "\"bilinear\" (the default) or \"nearest\".  Nearest is an exact texel pick \
             (`floor(uv * dims)`), so integer-stepped coordinates gather pixels without any \
             blending."
          ),
        arg("wrap", "str | nil")
          .default(|| Value::Nil)
          .doc("\"repeat\", \"clamp\", or \"mirror\"; defaults to the texture's own wrap mode"),
      ]
    ),]),
  def("texture")
    .imp(imp!(texture::texture_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Synthesizes a new texture by evaluating `generator` at every pixel",
      args![
        arg("width", "int").doc("Width in pixels"),
        arg("height", "int").doc("Height in pixels"),
        arg(
          "generator",
          "|uv: vec2, x_ix: int, y_ix: int|: <num | vec2 | vec3 | vec4>"
        )
        .cb(&[
          "UV coordinate of the pixel's center",
          "Column index of the pixel",
          "Row index of the pixel"
        ])
        .doc(
          "Callable of signature `|uv: vec2, x_ix: int, y_ix: int|: float | vec2 | vec3 | vec4`, \
           invoked once per pixel at the pixel's center UV; `x_ix`/`y_ix` are absolute pixel \
           indices and may be omitted from the closure's params.  The return type sets the \
           channel count (float -> 1, vec2 -> 2, vec3 -> 3, vec4 -> 4/RGBA)."
        ),
        arg("wrap", "str")
          .default(|| Value::String("repeat".to_owned()))
          .doc(
            "Boundary behavior consulted by texture ops: \"repeat\" (seamless/toroidal, the \
             default), \"clamp\", or \"mirror\""
          ),
      ]
    ),]),
  def("rasterize_path")
    .imp(imp!(path_raster::rasterize_path_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "texture",
      "Rasterizes a 2D path into a 1-channel anti-aliased coverage texture: each texel holds the \
       fraction of its area inside the fill under `fill_rule`, so edge texels get partial values.  \
       Follows SVG fill semantics: open subpaths are implicitly closed.\n\nFor strokes, threshold \
       `abs(path_sdf(p))` (round joins/caps) or fill `offset_path(w/2, p)` (exact joins/caps).  \
       The result is an ordinary texture: blit it, scatter it, use it as a mask.",
      args![
        arg("path", "path").doc(
          "A path. Path space maps onto the texture's [0,1]² UV space; place it with \
           `translate`/`scale`/`rot` on the path."
        ),
        arg("width", "int")
          .default(|| Value::Int(256))
          .doc("Output width in texels"),
        arg("height", "int")
          .default(|| Value::Int(256))
          .doc("Output height in texels"),
        arg("fill_rule", "str | num | nil")
          .default(|| Value::Nil)
          .doc(
            "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
             numeric enum 0-3).  Defaults to the path's own fill rule, else `nonzero`."
          ),
        arg("tileable", "bool | num")
          .default(|| Value::Bool(false))
          .doc(
            "`true` tiles seamlessly with period 1 in path units (the texture's UV extent); a \
             number tiles with that period. The path is replicated at every period offset before \
             rasterizing, so shapes crossing the texture edge wrap around and distances/`t` are \
             measured to the nearest copy."
          ),
        arg("wrap", "str")
          .default(|| Value::String("repeat".to_owned()))
          .doc(
            "Boundary behavior consulted by texture ops: \"repeat\" (seamless/toroidal, the \
             default), \"clamp\", or \"mirror\""
          ),
        arg("curve_angle_degrees", "num | nil")
          .default(|| Value::Nil)
          .doc(
            "Max turning angle (degrees) per segment when discretizing curves.  When nil, curves \
             are instead flattened to within 0.05 texels of the true curve (and at most 12° per \
             segment), which is usually far fewer segments than the ambient 1° setting."
          ),
      ]
    ),]),
  def("path_sdf")
    .imp(imp!(path_raster::path_sdf_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "texture",
      "Signed distance field of a 2D path as a 1-channel texture sampled at texel centers.  \
       Distance is to the drawn curve in path units (the same units as `offset_path` deltas, so \
       `path_sdf(p) < r` agrees with `rasterize_path(offset_path(r, p))`).  Negative inside \
       closed subpaths under `fill_rule`; open subpaths contribute unsigned distance \
       only.\n\nSelf-overlapping shapes keep interior seams in the field; run `path_union(p, p)` \
       first for distance to the filled boundary.  Distance fields compose exactly with \
       `min`/`max` and `blit(..., blend=\"min\")`; threshold once at the end (`smoothstep` with a \
       texel-sized ramp for anti-aliasing).",
      args![
        arg("path", "path").doc(
          "A path. Path space maps onto the texture's [0,1]² UV space; place it with \
           `translate`/`scale`/`rot` on the path."
        ),
        arg("width", "int")
          .default(|| Value::Int(256))
          .doc("Output width in texels"),
        arg("height", "int")
          .default(|| Value::Int(256))
          .doc("Output height in texels"),
        arg("fill_rule", "str | num | nil")
          .default(|| Value::Nil)
          .doc(
            "Fill rule for determining path interiors: evenodd, nonzero, positive, negative (or \
             numeric enum 0-3).  Defaults to the path's own fill rule, else `nonzero`."
          ),
        arg("tileable", "bool | num")
          .default(|| Value::Bool(false))
          .doc(
            "`true` tiles seamlessly with period 1 in path units (the texture's UV extent); a \
             number tiles with that period. The path is replicated at every period offset before \
             rasterizing, so shapes crossing the texture edge wrap around and distances/`t` are \
             measured to the nearest copy."
          ),
        arg("wrap", "str")
          .default(|| Value::String("repeat".to_owned()))
          .doc(
            "Boundary behavior consulted by texture ops: \"repeat\" (seamless/toroidal, the \
             default), \"clamp\", or \"mirror\""
          ),
        arg("curve_angle_degrees", "num | nil")
          .default(|| Value::Nil)
          .doc(
            "Max turning angle (degrees) per segment when discretizing curves.  When nil, curves \
             are instead flattened to within 0.05 texels of the true curve (and at most 12° per \
             segment), which is usually far fewer segments than the ambient 1° setting."
          ),
      ]
    ),]),
  def("path_uv")
    .imp(imp!(path_raster::path_uv_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Along/across parameterization of a 2D path as a 2-channel `(t, n)` texture.  `t` is the \
       arc-length parameter of the nearest point on the path, global across all subpaths (as used \
       by `path_frame` / `trim_path`) or per-subpath with `local_t=true`; `n` is the signed \
       distance along the `path_frame` normal there: left of travel for open subpaths, inward for \
       closed ones (so `n > 0` inside a closed shape while `path_sdf` is negative).  The 2D \
       analog of `rail_sweep` UVs: stitches via `fract(t * count)` masked by `abs(n) < w`, \
       gradients along a curve via a ramp on `t`.\n\n`t` jumps across the medial axis (texels \
       equidistant from two parts of the path); that discontinuity is inherent to nearest-point \
       parameterization.",
      args![
        arg("path", "path").doc(
          "A path. Path space maps onto the texture's [0,1]² UV space; place it with \
           `translate`/`scale`/`rot` on the path."
        ),
        arg("width", "int")
          .default(|| Value::Int(256))
          .doc("Output width in texels"),
        arg("height", "int")
          .default(|| Value::Int(256))
          .doc("Output height in texels"),
        arg("local_t", "bool").default(|| Value::Bool(false)).doc(
          "When true, `t` runs over `[0, 1]` separately along every subpath (each ring/stroke \
           gets a full lap) instead of each subpath owning a slice of the global `[0, 1]` \
           proportional to its share of the total length.  Use it for effects that must wrap \
           seamlessly around every loop, e.g. `cos(t * 2 * pi)` on concentric rings."
        ),
        arg("tileable", "bool | num")
          .default(|| Value::Bool(false))
          .doc(
            "`true` tiles seamlessly with period 1 in path units (the texture's UV extent); a \
             number tiles with that period. The path is replicated at every period offset before \
             rasterizing, so shapes crossing the texture edge wrap around and distances/`t` are \
             measured to the nearest copy."
          ),
        arg("wrap", "str")
          .default(|| Value::String("repeat".to_owned()))
          .doc(
            "Boundary behavior consulted by texture ops: \"repeat\" (seamless/toroidal, the \
             default), \"clamp\", or \"mirror\""
          ),
        arg("curve_angle_degrees", "num | nil")
          .default(|| Value::Nil)
          .doc(
            "Max turning angle (degrees) per segment when discretizing curves.  When nil, curves \
             are instead flattened to within 0.05 texels of the true curve (and at most 12° per \
             segment), which is usually far fewer segments than the ambient 1° setting."
          ),
      ]
    ),]),
  def("spectral_noise")
    .imp(imp!(spectral_noise::spectral_noise_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "texture",
      "Synthesizes a seamless 1-channel Gaussian noise texture from a compact spectral \
       fingerprint (as produced by the texture-utils noise-signature extractor). Params are \
       size-independent: any power-of-two output size yields the same texture statistics.",
      args![
        arg("bands", "seq<seq<num>>").doc(
          "8 rows of 4 floats: log-polar spectrum gains, radial bands (low->high frequency, \
           log-spaced over cycles/pixel [1/256, 0.5]) x angular sectors. Each value is a \
           log-power gain relative to the loudest cell, in [-14, 0] nats (0 = loudest, -14 = \
           silent)."
        ),
        arg("kernels", "seq<seq<num>> | nil")
          .default(|| Value::Nil)
          .doc(
            "Optional spectral peaks; each is [f0y, f0x, sig1, sig2, angle, energy], all floats: \
             f0 in cycles/pixel [-0.5, 0.5]; sig1/sig2 = log10 of the peak's spectral widths, in \
             [-3, -0.5]; angle in radians [0, pi]; energy = log10 of the peak's energy relative \
             to the band spectrum, in [-4, 2]."
          ),
        arg("width", "int")
          .default(|| Value::Int(256))
          .doc("Output width in pixels; power of two (FFT synthesis)"),
        arg("height", "int")
          .default(|| Value::Int(256))
          .doc("Output height in pixels; power of two (FFT synthesis)"),
        arg("seed", "int").default(|| Value::Int(0)).doc(
          "Noise instance seed; same params + seed + size -> identical texture. Different seeds \
           are independent instances of the same texture, suitable for equal-power crossfade \
           morphing."
        ),
        arg("freq_scale", "num").default(|| Value::Float(1.)).doc(
          "Scales all model frequencies (>1 = finer detail) without changing the fingerprint; \
           [0.125, 8]"
        ),
        arg("distribution", "str")
          .default(|| Value::String("gaussian".to_owned()))
          .doc(
            "\"gaussian\" (default): standardized field, mean 0 / std 1 — the form that composes \
             linearly (equal-power seed crossfades stay exact); pair with z-score ramp stop \
             positions. \"uniform\": values remapped to uniform [0, 1] via the Gaussian CDF, for \
             direct use as a mask/height."
          ),
      ]
    ),]),
  def("load_image")
    .imp(imp!(load_image::load_image_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "texture",
      "Decodes an embedded base64 image into a float texture (wrap=repeat). The image-decode \
       dependency loads lazily on first use.",
      args![
        arg("uri", "str").doc(
          "`data:image/...;base64,...` data URI. Decoded host-side in the browser; PNG is the \
           canonical format."
        ),
        arg("srgb", "bool").default(|| Value::Bool(true)).doc(
          "Decode sRGB-encoded color channels to linear (the convention for color images). Pass \
           false for data images (heightmaps, texton kernels, masks) whose bytes are raw values. \
           Alpha is never sRGB-decoded."
        ),
        arg("scale", "num")
          .default(|| Value::Float(1.))
          .doc("Multiplier applied to every non-alpha channel after decode (decode yields [0, 1])"),
        arg("offset", "num")
          .default(|| Value::Float(0.))
          .doc("Added to every non-alpha channel after `scale`"),
        arg("channels", "int | nil").default(|| Value::Nil).doc(
          "Force the output channel count (1, 3, or 4). Default auto-detects: 4 if any alpha < 1, \
           1 if fully gray, else 3."
        ),
      ]
    ),]),
  def("blur")
    .imp(imp!(texture::blur_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Gaussian-blurs a texture (all channels), respecting its wrap mode at the boundaries",
      args![
        arg("radius", "num")
          .doc("Gaussian standard deviation in pixels.  <= 0 returns the input unchanged."),
        arg("texture", "texture"),
      ]
    ),]),
  def("height_to_normal")
    .imp(imp!(texture::height_to_normal_impl(
      def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "texture",
        "Generates a 3-channel tangent-space normal map (OpenGL convention, encoded 0-1) from a \
         heightmap via wrap-aware central differences",
        args![arg("texture", "texture").doc("Heightmap; channel 0 is read as the height"),]
      ),
      sig(
        "texture",
        "Generates a 3-channel tangent-space normal map (OpenGL convention, encoded 0-1) from a \
         heightmap via wrap-aware central differences",
        args![
          arg("strength", "num")
            .doc("Scale applied to the height gradient (height units per texel)"),
          arg("texture", "texture").doc("Heightmap; channel 0 is read as the height"),
        ]
      ),
    ]),
  def("texture_gradient")
    .imp(imp!(texture::texture_gradient_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "2-channel gradient `(d/du, d/dv)` of one channel, in value units per UV unit: wrap-aware \
       central differences (the same taps as `height_to_normal`) scaled by the resolution along \
       each axis, so the result doesn't depend on resolution or aspect ratio.  At \
       `clamp`/`mirror` edges the outside tap is the edge texel, which halves the slope \
       there.\n\nDivide by the gradient length to turn value differences into distances: `abs(t - \
       c) / len(texture_gradient(t))` is the first-order distance to the isoline `t = c` in UV \
       units (exact for linear fields; inf where the gradient vanishes).  Multiply by the width \
       for texels on a square texture, so iso-lines fading out 1.5 texels either side of `t = c` \
       on a `w`-wide texture are `smoothstep(1.5, 0., abs(t - c) / len(texture_gradient(t)) * w)`.",
      args![
        arg("texture", "texture"),
        arg("channel", "int")
          .default(|| Value::Int(0))
          .doc("Channel to differentiate"),
      ]
    ),]),
  def("distance_field")
    .imp(imp!(distance_field::distance_field_impl(
      arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "texture",
      "1-channel distance from each texel center to the boundary of the mask `t > threshold`, in \
       UV units (per axis, so a non-square texture stays euclidean in UV space).  With `signed` \
       it is negative inside, like `path_sdf`.  The boundary is the mask's contour at sub-texel \
       precision (crossings interpolated linearly between neighbouring texels), so a soft or \
       anti-aliased mask gives a smooth field rather than a texel staircase; a hard 0/1 mask puts \
       the boundary halfway between texels.  `repeat` textures measure across the edges, so the \
       field tiles; other wrap modes treat the texture edge as open space.  A mask with no \
       boundary at all gives sqrt(2) everywhere (negated inside when signed), farther than any \
       real distance.  Pipes with kwargs: `mask | distance_field(threshold=0.3)`.\n\nEverything \
       defined by \"how far from the edge\" falls out of it: `smoothstep(0., w, -d)` is a bevel \
       of width `w` (feed it to `height_to_normal`), `abs(d) < w` an outline, `-d` in `(0, w)` a \
       band just inside the edge, `d` in `(0, w)` a band just outside, and `d > w` everything at \
       least `w` from the shapes.",
      args![
        arg("texture", "texture"),
        arg("threshold", "num")
          .default(|| Value::Float(0.5))
          .doc("Texels above this are inside the mask"),
        arg("signed", "bool")
          .default(|| Value::Bool(true))
          .doc("Negate the distance inside the mask"),
        arg("channel", "int")
          .default(|| Value::Int(0))
          .doc("Channel holding the mask"),
      ]
    ),]),
  def("render_texture")
    .imp(imp!(texture::render_texture_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "sampler",
      "Registers a texture as a named output of the composition, symmetric to `render` for \
       meshes.\n\nReturns a `sampler` referencing the output, usable in material texture slots: \
       `material({ map: tex | render_texture(name=\"rock\") })`.  `export` it to use it from \
       another tab.",
      args![
        arg("texture", "texture"),
        arg("name", "str")
          .default(|| Value::String("default".to_owned()))
          .doc("Output channel name this texture is published under"),
        arg("usage", "str | nil").default(|| Value::Nil).doc(
          "Semantic role of this output: one of \"albedo\", \"normal\", \"roughness\", \
           \"height\", \"metalness\", \"ao\", \"mask\". Drives colorspace handling and preview \
           auto-binding in consumers."
        ),
      ]
    ),]),
  def("render_texture_stack")
    .imp(imp!(texture::render_texture_stack_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "sampler",
      "Registers an ordered set of texture slices as a named stack output of the composition. \
       Consumers sample it as a texture array, interpolating adjacent slices by a per-fragment \
       index t in [0,1].",
      args![
        arg("slices", "seq<texture>").doc(
          "Seq of 2-256 textures with matching dims/channels/wrap, interpolated by a normalized \
           index t in [0,1] at render time (slice 0 at t=0, last at t=1)"
        ),
        arg("name", "str")
          .default(|| Value::String("default".to_owned()))
          .doc("Output channel name this stack is published under"),
        arg("usage", "str | nil").default(|| Value::Nil).doc(
          "Semantic role of this output: one of \"albedo\", \"normal\", \"roughness\", \
           \"height\", \"metalness\", \"ao\", \"mask\". Drives colorspace handling and preview \
           auto-binding in consumers."
        ),
      ]
    ),]),
  def("blit")
    .imp(imp!(blit::blit_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Draws `stamp` into `base` at the placement carried by the stamp's transform (see \
       `trans`/`rot`/`scale` on textures), returning a new texture. The base's own transform and \
       wrap mode are preserved on the result.",
      args![
        arg("stamp", "texture").doc(
          "Texture to draw; its transform places its centered [-0.5, 0.5]² local frame in the \
           base's UV space. Sampled with decal semantics — its own wrap mode is ignored and \
           outside its bounds contributes nothing."
        ),
        arg("base", "texture").doc(
          "Texture to draw into. Writes follow ITS wrap mode: \"repeat\" wraps the stamp's \
           footprint around edges (preserving seamless tiling); \"clamp\"/\"mirror\" clip."
        ),
        arg("blend", "str")
          .default(|| Value::String("over".to_owned()))
          .doc(
            "One of \"over\", \"add\", \"sub\", \"mul\", \"max\", \"min\". A stamp alpha channel \
             (4-channel always; 2-channel onto a 1-channel base) modulates any mode — \"over\" \
             then alpha-composites like a sprite. Without an alpha channel \"over\" replaces the \
             full stamp quad, so give heightfield stamps a `v2(height, alpha)` shape rather than \
             bare floats."
          ),
        arg("filter", "str")
          .default(|| Value::String("bilinear".to_owned()))
          .doc(
            "\"bilinear\" (default; trilinear mip prefiltering kicks in when minified) or \
             \"nearest\" (raw texels, no prefiltering)"
          ),
      ]
    ),]),
  def("composite")
    .imp(imp!(blit::composite_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "texture",
      "Per-pixel composite of two same-size textures: texel (x, y) of `top` over texel (x, y) of \
       `bottom`, returning a new texture. This is the whole-image counterpart to `blit`, which \
       places a stamp by its transform and resamples — `composite` has no placement, does no \
       filtering, and needs no `trans_global(0.5, 0.5)` to cover.",
      args![
        arg("top", "texture").doc(
          "Texture to composite on top. Must match `bottom`'s dimensions; its transform and wrap \
           mode are ignored."
        ),
        arg("bottom", "texture").doc(
          "Texture to composite onto. Its transform, wrap mode, and GPU params are preserved on \
           the result."
        ),
        arg("blend", "str")
          .default(|| Value::String("over".to_owned()))
          .doc(
            "One of \"over\", \"add\", \"sub\", \"mul\", \"max\", \"min\". A `top` alpha channel \
             (4-channel always; 2-channel onto a 1-channel bottom) modulates any mode."
          ),
      ]
    ),]),
  def("scatter")
    .imp(imp!(blit::scatter_impl(
      ctx, def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "texture",
        "Blits `count` generated stamp instances into `base` (instance order = blend order), \
         returning a new texture. Equivalent to folding `blit` over the generated stamps, but \
         with a single pixel-buffer copy.",
        args![
          arg("count", "int").doc("Number of instances to generate and blit"),
          arg("stamps", "|ix: int|: texture")
            .cb(&["Index of the instance being placed"])
            .doc(
              "Generator callable `|ix: int|: texture` returning a PLACED texture for each \
               instance (position/rotation/scale via the texture transform ops). Invoked once per \
               instance in order."
            ),
          arg("base", "texture").doc("Texture the instances are blitted into"),
          arg("blend", "str")
            .default(|| Value::String("over".to_owned()))
            .doc(
              "One of \"over\", \"add\", \"sub\", \"mul\", \"max\", \"min\". A stamp alpha \
               channel (4-channel always; 2-channel onto a 1-channel base) modulates any mode — \
               \"over\" then alpha-composites like a sprite. Without an alpha channel \"over\" \
               replaces the full stamp quad, so give heightfield stamps a `v2(height, alpha)` \
               shape rather than bare floats."
            ),
          arg("filter", "str")
            .default(|| Value::String("bilinear".to_owned()))
            .doc("\"bilinear\" or \"nearest\""),
        ]
      ),
      sig(
        "texture",
        "Blits each placed texture in `stamps` into `base` in sequence order, returning a new \
         texture.",
        args![
          arg("stamps", "seq<texture>").doc("Sequence of placed textures to blit in order"),
          arg("base", "texture").doc("Texture the instances are blitted into"),
          arg("blend", "str")
            .default(|| Value::String("over".to_owned()))
            .doc(
              "One of \"over\", \"add\", \"sub\", \"mul\", \"max\", \"min\". A stamp alpha \
               channel (4-channel always; 2-channel onto a 1-channel base) modulates any mode — \
               \"over\" then alpha-composites like a sprite. Without an alpha channel \"over\" \
               replaces the full stamp quad, so give heightfield stamps a `v2(height, alpha)` \
               shape rather than bare floats."
            ),
          arg("filter", "str")
            .default(|| Value::String("bilinear".to_owned()))
            .doc("\"bilinear\" or \"nearest\""),
        ]
      ),
    ]),
];

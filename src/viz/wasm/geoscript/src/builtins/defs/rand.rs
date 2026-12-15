use super::prelude::*;
use crate::builtins::*;

const WORLEY_RANGE_FN_DOC: &str = r#"Distance function used to sample the noise.  Must be one of the following: "euclidean" (default), "euclidean_squared", "manhattan", "chebyshev", or "quadratic" (same as "euclidean_squared")."#;

const WORLEY_RETURN_TYPE_DOC: &str = r#"Flag to control whether distances or values are returned.  Must be either "distance" (default) or "value"."#;

const WORLEY_DOC: &str = "Worley noise: `voronoi(pos, seed=seed, metric=…)`'s F1 distance (or its \
                          cell id for `return_type=\"value\"`), remapped as `x * 2 - 1`.";

const HASH_X_DOC: &str = "Hashed by the bit patterns of its components (ints convert to float \
                          first, so `3` and `3.` hash alike; `-0.` hashes as `0.`; every NaN \
                          hashes alike). `hash(floor(p))` is the per-cell random idiom.";

const HASH_SEED_DOC: &str = "Taken modulo 2^32";

const VORONOI_DOC: &str = r#"Cellular (voronoi / Worley) noise over the integer lattice of `pos`: one feature point per cell, at `cell + 0.5 + (hash2(cell, seed) - 0.5) * jitter` in 2D (`hash3` in 3D), with `cell` wrapped into `period` first.

`return="distances"` gives `(f1, f2, cell_id, edge_distance)`:
- `f1` / `f2`: distance to the nearest / second-nearest feature point, in `metric`
- `cell_id`: a hash of the winning (wrapped) cell in [0, 1)
- `edge_distance`: distance to the nearest cell border, i.e. to the nearest perpendicular bisector between the winning point and another. Always measured with euclidean bisectors, so for the other metrics it only approximates their (non-straight) borders.

`return="cell"` gives `(point.x, point.y, cell_id, f1)` in 2D and `(point.x, point.y, point.z, f1)` in 3D: the winning feature point in the same unwrapped frame as `pos`, so `point - pos` is the true offset to it.

Results are exact (the search widens past the 3x3(x3) block wherever a closer point is possible); a non-finite `pos` gives NaN distances. Vectorized, two calls with identical arguments share one evaluation, so asking for both modes costs one kernel run, and an unused `edge_distance` skips its pass."#;

const FBM_TILEABLE_DOC: &str = "`true` tiles seamlessly with period 1 in `pos` units; a number \
                                tiles with that period. Each octave's frequency is snapped so a \
                                whole number of noise cells fits the period.";

const FBM_GRAD_DOC: &str =
  "`fbm` and its analytic gradient in `pos`: `(value, d/dx, d/dy)` for a 2D `pos`, `(value, d/dx, \
   d/dy, d/dz)` for 3D. The value is bit-identical to `fbm` with the same arguments. Costs about \
   1.5 `fbm` calls in 2D and 1.8 in 3D; `grad`/`deriv` of a closure calling `fbm` use it.";

const FBM2_DOC: &str = "Two independent `fbm` fields in one call, for domain warps: `pos + \
                        fbm2(pos, …) * amp`. Channel `k` is exactly `fbm` with `seed + k` and the \
                        other arguments unchanged.";

const FBM3_DOC: &str = "Three independent `fbm` fields in one call. Channel `k` is exactly `fbm` \
                        with `seed + k` and the other arguments unchanged.";

pub const DEFS: &[FnDef] = &[
  def("randf")
    .imp(builtin_fn!(randf, |c| {
      randf_impl(c.ctx.rng(), c.def_ix, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![
      sig(
        "float",
        "Returns a random float between `min` and `max`",
        args![arg("min", "num"), arg("max", "num"),]
      ),
      sig("float", "Returns a random float between 0. and 1.", args![]),
    ]),
  def("srandf")
    .imp(builtin_fn!(srandf, |c| {
      let mut rng = rng_from_i64_seed(c.arg(0).as_int().unwrap());
      randf_impl(&mut rng, c.def_ix, &c.arg_refs[1..], c.args, c.kwargs)
    }))
    .sigs(sigs![
      sig(
        "float",
        "Returns a deterministic random float between `min` and `max` for `seed`.",
        args![arg("seed", "int"), arg("min", "num"), arg("max", "num"),]
      ),
      sig(
        "float",
        "Returns a deterministic random float between 0. and 1. for `seed`.",
        args![arg("seed", "int"),]
      ),
    ]),
  def("randi")
    .imp(builtin_fn!(randi, |c| {
      randi_impl(c.ctx.rng(), c.def_ix, c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![
      sig(
        "int",
        "Returns a random integer in `[min, max)`.  If `min == max`, returns `min`.",
        args![arg("min", "int"), arg("max", "int"),]
      ),
      sig(
        "int",
        "Returns a random integer.  Any 64-bit integer is equally possible, positive or negative.",
        args![]
      ),
    ]),
  def("srandi")
    .imp(builtin_fn!(srandi, |c| {
      let mut rng = rng_from_i64_seed(c.arg(0).as_int().unwrap());
      randi_impl(&mut rng, c.def_ix, &c.arg_refs[1..], c.args, c.kwargs)
    }))
    .sigs(sigs![
      sig(
        "int",
        "Returns a deterministic random integer in `[min, max)` for `seed`. If `min == max`, \
         returns `min`.",
        args![arg("seed", "int"), arg("min", "int"), arg("max", "int"),]
      ),
      sig(
        "int",
        "Returns a deterministic random integer for `seed`. Any 64-bit integer is equally \
         possible, positive or negative.",
        args![arg("seed", "int"),]
      ),
    ]),
  def("randv")
    .imp(builtin_fn!(randv, |c| {
      randv_impl(c.ctx.rng(), c.def_ix, c.arg_refs, c.args, c.kwargs)
    }))
    .aliases(&["randv3"])
    .sigs(sigs![
      sig(
        "vec3",
        "Returns a random Vec3 where each component is between the corresponding components of \
         `min` and `max`",
        args![arg("min", "vec3"), arg("max", "vec3"),]
      ),
      sig(
        "vec3",
        "Returns a random Vec3 where each component is between `min` and `max`",
        args![arg("min", "num"), arg("max", "num"),]
      ),
      sig(
        "vec3",
        "Returns a random Vec3 where each component is between 0. and 1.",
        args![]
      ),
    ]),
  def("srandv")
    .imp(builtin_fn!(srandv, |c| {
      let mut rng = rng_from_i64_seed(c.arg(0).as_int().unwrap());
      randv_impl(&mut rng, c.def_ix, &c.arg_refs[1..], c.args, c.kwargs)
    }))
    .sigs(sigs![
      sig(
        "vec3",
        "Returns a deterministic Vec3 for `seed` where each component is between the \
         corresponding components of `min` and `max`.",
        args![arg("seed", "int"), arg("min", "vec3"), arg("max", "vec3"),]
      ),
      sig(
        "vec3",
        "Returns a deterministic Vec3 for `seed` where each component is between `min` and `max`.",
        args![arg("seed", "int"), arg("min", "num"), arg("max", "num"),]
      ),
      sig(
        "vec3",
        "Returns a deterministic Vec3 for `seed` where each component is between 0. and 1.",
        args![arg("seed", "int"),]
      ),
    ]),
  def("fbm")
    .imp(imp!(fbm_impl(def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(5)])
    .sigs(sigs![
      sig(
        "float",
        "Samples 3D fractal Brownian motion (FBM) at a given position using default parameters",
        args![arg("pos", "vec3"),]
      ),
      sig(
        "float",
        "Samples 3D fractal Brownian motion (FBM) at a given position using the specified \
         parameters",
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec3"),
        ]
      ),
      sig(
        "float",
        "Samples 2D fractal Brownian motion (FBM) at a given position using default parameters",
        args![
          arg("pos", "vec2"),
          arg("tileable", "bool | num")
            .default(|| Value::Bool(false))
            .doc(
              "`true` tiles seamlessly with period 1 in `pos` units; a number tiles with that \
               period. Each octave's frequency is snapped so a whole number of noise cells fits \
               the period."
            ),
        ]
      ),
      sig(
        "float",
        "Samples 2D fractal Brownian motion (FBM) at a given position using the specified \
         parameters",
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec2"),
          arg("tileable", "bool | num")
            .default(|| Value::Bool(false))
            .doc(
              "`true` tiles seamlessly with period 1 in `pos` units; a number tiles with that \
               period. Each octave's frequency is snapped so a whole number of noise cells fits \
               the period."
            ),
        ]
      ),
      sig(
        "float",
        "Samples 1D fractal Brownian motion (FBM) at a given position using default parameters",
        args![arg("pos", "float"),]
      ),
      sig(
        "float",
        "Samples 1D fractal Brownian motion (FBM) at a given position using the specified \
         parameters",
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "float"),
        ]
      ),
    ]),
  def("fbm_grad")
    .imp(builtin_fn!(fbm_grad, |c| fbm_multi_impl(
      "fbm_grad", 0, c.def_ix, c.arg_refs, c.args, c.kwargs
    )))
    .sigs(sigs![
      sig("vec4", FBM_GRAD_DOC, args![arg("pos", "vec3"),]),
      sig(
        "vec4",
        FBM_GRAD_DOC,
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec3"),
        ]
      ),
      sig(
        "vec3",
        FBM_GRAD_DOC,
        args![
          arg("pos", "vec2"),
          arg("tileable", "bool | num")
            .default(|| Value::Bool(false))
            .doc(FBM_TILEABLE_DOC),
        ]
      ),
      sig(
        "vec3",
        FBM_GRAD_DOC,
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec2"),
          arg("tileable", "bool | num")
            .default(|| Value::Bool(false))
            .doc(FBM_TILEABLE_DOC),
        ]
      ),
    ]),
  def("fbm2")
    .imp(builtin_fn!(fbm2, |c| fbm_multi_impl(
      "fbm2", 2, c.def_ix, c.arg_refs, c.args, c.kwargs
    )))
    .sigs(sigs![
      sig("vec2", FBM2_DOC, args![arg("pos", "vec3"),]),
      sig(
        "vec2",
        FBM2_DOC,
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec3"),
        ]
      ),
      sig(
        "vec2",
        FBM2_DOC,
        args![
          arg("pos", "vec2"),
          arg("tileable", "bool | num")
            .default(|| Value::Bool(false))
            .doc(FBM_TILEABLE_DOC),
        ]
      ),
      sig(
        "vec2",
        FBM2_DOC,
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec2"),
          arg("tileable", "bool | num")
            .default(|| Value::Bool(false))
            .doc(FBM_TILEABLE_DOC),
        ]
      ),
    ]),
  def("fbm3")
    .imp(builtin_fn!(fbm3, |c| fbm_multi_impl(
      "fbm3", 3, c.def_ix, c.arg_refs, c.args, c.kwargs
    )))
    .sigs(sigs![
      sig("vec3", FBM3_DOC, args![arg("pos", "vec3"),]),
      sig(
        "vec3",
        FBM3_DOC,
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec3"),
        ]
      ),
      sig(
        "vec3",
        FBM3_DOC,
        args![
          arg("pos", "vec2"),
          arg("tileable", "bool | num")
            .default(|| Value::Bool(false))
            .doc(FBM_TILEABLE_DOC),
        ]
      ),
      sig(
        "vec3",
        FBM3_DOC,
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec2"),
          arg("tileable", "bool | num")
            .default(|| Value::Bool(false))
            .doc(FBM_TILEABLE_DOC),
        ]
      ),
    ]),
  def("curl_noise")
    .imp(imp!(curl_noise_impl(def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(66)])
    .sigs(sigs![
      sig(
        "vec3",
        "Samples 3D curl noise at a given position using default parameters",
        args![arg("pos", "vec3"),]
      ),
      sig(
        "vec3",
        "Samples 3D curl noise at a given position using the specified parameters",
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec3"),
        ]
      ),
      sig(
        "vec2",
        "Samples 2D curl noise at a given position using default parameters",
        args![arg("pos", "vec2"),]
      ),
      sig(
        "vec2",
        "Samples 2D curl noise at a given position using the specified parameters",
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("pos", "vec2"),
        ]
      ),
    ]),
  def("ridged_multifractal")
    .imp(imp!(ridged_multifractal_impl(
      def_ix, arg_refs, args, kwargs
    )))
    .sigs(sigs![
      sig(
        "float",
        "Samples 3D ridged multifractal noise at a given position using default parameters",
        args![arg("pos", "vec3"),]
      ),
      sig(
        "float",
        "Samples 3D ridged multifractal noise at a given position using the specified parameters",
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("gain", "num").default(|| Value::Float(2.)),
          arg("pos", "vec3"),
        ]
      ),
      sig(
        "float",
        "Samples 2D ridged multifractal noise at a given position using default parameters",
        args![arg("pos", "vec2"),]
      ),
      sig(
        "float",
        "Samples 2D ridged multifractal noise at a given position using the specified parameters",
        args![
          arg("seed", "int").default(|| Value::Int(0)),
          arg("octaves", "int").default(|| Value::Int(4)),
          arg("frequency", "num").default(|| Value::Float(1.)),
          arg("lacunarity", "num").default(|| Value::Float(2.)),
          arg("persistence", "num").default(|| Value::Float(0.5)),
          arg("gain", "num").default(|| Value::Float(2.)),
          arg("pos", "vec2"),
        ]
      ),
    ]),
  def("worley_noise")
    .imp(imp!(worley_noise_impl(arg_refs, args, kwargs)))
    .aliases(&["worley"])
    .sigs(sigs![
      sig(
        "float",
        WORLEY_DOC,
        args![
          arg("pos", "vec3"),
          arg("seed", "int").default(|| Value::Int(0)),
          arg("range_fn", "str")
            .default(|| Value::String("euclidean".to_owned()))
            .doc(WORLEY_RANGE_FN_DOC),
          arg("return_type", "str")
            .default(|| Value::String("distance".to_owned()))
            .doc(WORLEY_RETURN_TYPE_DOC),
        ]
      ),
      sig(
        "float",
        WORLEY_DOC,
        args![
          arg("pos", "vec2"),
          arg("seed", "int").default(|| Value::Int(0)),
          arg("range_fn", "str")
            .default(|| Value::String("euclidean".to_owned()))
            .doc(WORLEY_RANGE_FN_DOC),
          arg("return_type", "str")
            .default(|| Value::String("distance".to_owned()))
            .doc(WORLEY_RETURN_TYPE_DOC),
        ]
      ),
    ]),
  def("hash")
    .imp(builtin_fn!(hash, |c| Ok(hash_impl(1, c.arg(0), c.arg(1)))))
    .sigs(sigs![sig(
      "float",
      "Integer hash of `x` to a uniform float in [0, 1) with full 24-bit resolution. Channel 0 of \
       `hash2` / `hash3` over the same arguments, so an independent value needs another seed, \
       e.g. `hash(c, seed=1)`.",
      args![
        arg("x", "num | vec2 | vec3 | vec4").doc(HASH_X_DOC),
        arg("seed", "int")
          .default(|| Value::Int(0))
          .doc(HASH_SEED_DOC),
      ]
    ),]),
  def("hash2")
    .imp(builtin_fn!(hash2, |c| Ok(hash_impl(2, c.arg(0), c.arg(1)))))
    .sigs(sigs![sig(
      "vec2",
      "Two independent `hash` channels of `x`, each uniform in [0, 1)",
      args![
        arg("x", "num | vec2 | vec3 | vec4").doc(HASH_X_DOC),
        arg("seed", "int")
          .default(|| Value::Int(0))
          .doc(HASH_SEED_DOC),
      ]
    ),]),
  def("hash3")
    .imp(builtin_fn!(hash3, |c| Ok(hash_impl(3, c.arg(0), c.arg(1)))))
    .sigs(sigs![sig(
      "vec3",
      "Three independent `hash` channels of `x`, each uniform in [0, 1)",
      args![
        arg("x", "num | vec2 | vec3 | vec4").doc(HASH_X_DOC),
        arg("seed", "int")
          .default(|| Value::Int(0))
          .doc(HASH_SEED_DOC),
      ]
    ),]),
  def("white_noise")
    .imp(builtin_fn!(white_noise, |c| white_noise_impl(&c)))
    .sigs(sigs![sig(
      "texture",
      "1-channel white noise: texel `(x, y)` is `hash(vec2(x, y), seed)`",
      args![
        arg("width", "int").doc("Width in pixels"),
        arg("height", "int").doc("Height in pixels"),
        arg("seed", "int")
          .default(|| Value::Int(0))
          .doc(HASH_SEED_DOC),
      ]
    ),]),
  def("voronoi")
    .imp(builtin_fn!(voronoi, |c| voronoi_impl(&c)))
    .sigs(sigs![sig(
      "vec4",
      VORONOI_DOC,
      args![
        arg("pos", "vec2 | vec3").doc("Sample position; one cell per unit"),
        arg("period", "num | vec2 | vec3")
          .default(|| Value::Int(0))
          .doc(
            "Cells per axis after which the pattern repeats exactly; 0 = no repeat. A number \
             applies to every axis; a vector gives each axis its own (0 = that axis doesn't \
             repeat). Components must be whole numbers (`8` and `8.` alike); `8.5` is an error."
          ),
        arg("seed", "int")
          .default(|| Value::Int(0))
          .doc(HASH_SEED_DOC),
        arg("jitter", "num")
          .default(|| Value::Float(1.))
          .doc("How far feature points stray from cell centers, clamped to [0, 1]; 0 = grid"),
        arg("metric", "str")
          .default(|| Value::String("euclidean".to_owned()))
          .doc(r#""euclidean", "manhattan" or "chebyshev""#),
        arg("return", "str")
          .default(|| Value::String("distances".to_owned()))
          .doc(r#""distances" or "cell"; see above"#),
      ]
    ),]),
  def("set_rng_seed")
    .imp(imp!(set_rng_seed_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "nil",
      "Sets the seed for the shared PRNG used by functions like `randi`, `randf`, etc.\n\nThis \
       will reset the state of the RNG, so it will always return the same value the next time \
       it's used after this is called.",
      args![arg("seed", "int"),]
    ),]),
];

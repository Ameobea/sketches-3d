use super::prelude::*;
use crate::builtins::*;

const WORLEY_RANGE_FN_DOC: &str = r#"Distance function used to sample the noise.  Must be one of the following: "euclidean" (default), "euclidean_squared", "manhattan", "chebyshev", or "quadratic"."#;

const WORLEY_RETURN_TYPE_DOC: &str = r#"Flag to control whether distances or values are returned.  Must be either "distance" (default) or "value"."#;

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
    .imp(imp!(worley_noise_impl(def_ix, arg_refs, args, kwargs)))
    .aliases(&["worley"])
    .sigs(sigs![
      sig(
        "float",
        "Samples 3D Worley noise at a given position using default parameters",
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
        "Samples 2D Worley noise at a given position using the specified parameters",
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

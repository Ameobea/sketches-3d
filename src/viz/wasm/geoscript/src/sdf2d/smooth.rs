//! Smooth minimum after Quilez ("smooth minimum", normalised so `k` is the blend width in distance
//! units): every kind lies within `k` below `min(a, b)`. Each is shift-equivariant and monotone in
//! both arguments, so the partials are non-negative and sum to 1 and a blend of 1-Lipschitz fields
//! stays 1-Lipschitz.

use std::f64::consts::{FRAC_1_SQRT_2, LN_2};

use crate::ErrorStack;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub(crate) enum Blend {
  Quad,
  Cubic,
  Quartic,
  Circular,
  Exp,
  Root,
}

pub(crate) const BLEND_NAMES: &str =
  "\"quad\", \"cubic\", \"quartic\", \"circular\", \"exp\", \"root\"";

impl Blend {
  pub(crate) fn parse(s: &str, fn_name: &str) -> Result<Self, ErrorStack> {
    Ok(match s {
      "quad" => Blend::Quad,
      "cubic" => Blend::Cubic,
      "quartic" => Blend::Quartic,
      "circular" => Blend::Circular,
      "exp" => Blend::Exp,
      "root" => Blend::Root,
      _ => {
        return Err(ErrorStack::new(format!(
          "{fn_name}: unknown `kind` \"{s}\"; expected one of {BLEND_NAMES}"
        )))
      }
    })
  }

  pub(crate) fn from_u8(v: u8) -> Self {
    [
      Blend::Quad,
      Blend::Cubic,
      Blend::Quartic,
      Blend::Circular,
      Blend::Exp,
      Blend::Root,
    ][v as usize]
  }

  /// Width scale for the polynomial kinds (`h = max(k·s − |a − b|, 0) / (k·s)`), and for `root`.
  pub(crate) fn scale(self) -> f64 {
    match self {
      Blend::Quad => 4.,
      Blend::Cubic => 6.,
      Blend::Quartic => 16. / 3.,
      Blend::Circular => 1. / (1. - FRAC_1_SQRT_2),
      Blend::Exp => 1.,
      Blend::Root => 2.,
    }
  }
}

// The f32 instance is the interpreter's `smin` and must match `tex_vectorize::lower_smooth` op for
// op, so the plan reproduces it bit for bit.
macro_rules! smooth_min {
  ($name:ident, $t:ty, $exp:path, $log2:path) => {
    /// `(smin(a, b, k), ∂/∂a)`; `k <= 0` is the plain `min`.
    pub(crate) fn $name(kind: Blend, a: $t, b: $t, k: $t) -> ($t, $t) {
      let m = a.minimum(b);
      let big = |w: $t| if a <= b { 1. - w } else { w };
      if k <= 0. {
        return (m, big(0.));
      }
      let x = (a - b).abs();
      let (s, w) = match kind {
        Blend::Exp => {
          let e = $exp(x * (-LN_2 as $t / k));
          (m - k * $log2(1. + e), e / (1. + e))
        }
        Blend::Root => {
          let kk = k * 2.;
          let r = (x * x + kk * kk).sqrt();
          (0.5 * (a + b - r), 0.5 * (1. - x / r))
        }
        _ => {
          let kk = k * kind.scale() as $t;
          let h = (kk - x).maximum(0.) / kk;
          let (p, w) = match kind {
            Blend::Quad => (h * h * 0.25, h * 0.5),
            Blend::Cubic => (h * h * h * (1. / 6.), h * h * 0.5),
            Blend::Quartic => (h * h * h * (4. - h) * (1. / 16.), h * h * (3. - h) * 0.25),
            _ => {
              let r = (1. - h * (h - 2.)).sqrt();
              (0.5 * (1. + h - r), 0.5 * (1. - (1. - h) / r))
            }
          };
          (m - kk * p, w)
        }
      };
      (s, big(w))
    }
  };
}

smooth_min!(smin_f32, f32, crate::dmath::exp, crate::dmath::log2);
smooth_min!(smin_f64, f64, f64::exp, f64::log2);

pub(crate) fn smooth_f32(kind: Blend, max: bool, a: f32, b: f32, k: f32) -> f32 {
  if max {
    -smin_f32(kind, -a, -b, k).0
  } else {
    smin_f32(kind, a, b, k).0
  }
}

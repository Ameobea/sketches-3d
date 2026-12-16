use crate::{parse_and_eval_program, EvalCtx, Vec2};

fn f(ctx: &EvalCtx, name: &str) -> f32 {
  ctx.get_global(name).unwrap().as_float().unwrap()
}

fn i(ctx: &EvalCtx, name: &str) -> i64 {
  ctx.get_global(name).unwrap().as_int().unwrap()
}

#[test]
fn field_values_and_ops() {
  let ctx = parse_and_eval_program(
    r#"
sq = sdf(rect(v2(0), 2))
inside = sq(v2(0))
edge = sq(v2(1, 0.3))
outside = sq(p=v2(3, 0))
corner = sq(v2(2, 2))
grown_f = sq - 0.5
grown = grown_f(v2(3, 0))
shrunk_f = sq + 0.25
shrunk = shrunk_f(v2(0))
comp_f = -sq
comp = comp_f(v2(0))
moved_f = sq | translate(5, 0)
moved = moved_f(v2(5, 0))
turned_f = sq | rot(pi / 4)
turned = turned_f(v2(1.2, 0))
big_f = sq | scale(3)
big = big_f(v2(0))
c = sdf(circle(v2(1, 0), 1))
u_f = min(sq, c)
u = u_f(v2(1.9, 0))
n_f = max(sq, c)
n = n_f(v2(-0.5, 0))
d_f = sq - c
d = d_f(v2(0.5, 0))
blend_f = lerp(0.25, sq, c)
blend = blend_f(v2(0))
stroke = sdf(polyline([v2(0), v2(4, 0)]))
stroke_d = stroke(v2(2, 1))
vals = [v2(0), v2(3, 0)] -> sq
mapped = vals | reduce(add)
"#,
  )
  .unwrap();
  let close = |name: &str, want: f32| {
    let got = f(&ctx, name);
    assert!((got - want).abs() < 1e-4, "{name}: {got} vs {want}");
  };
  close("inside", -1.);
  close("edge", 0.);
  close("outside", 2.);
  close("corner", 2f32.sqrt());
  close("grown", 1.5);
  close("shrunk", -0.75);
  close("comp", 1.);
  close("moved", -1.);
  close("turned", (1.2 - 2f32.sqrt()) / 2f32.sqrt());
  close("big", -3.);
  close("u", -0.1);
  close("n", 0.5);
  close("d", 0.5);
  close("blend", -0.75);
  close("stroke_d", 1.);
  close("mapped", 1.);
  let err = parse_and_eval_program("sdf(rect(v2(0), 2)) | scale(v2(1, 2))").unwrap_err();
  assert!(format!("{err}").contains("uniformly scaled"), "{err}");
}

#[test]
fn outline_round_trip_and_blend() {
  let ctx = parse_and_eval_program(
    r#"
sq = rect(v2(0), 2)
back = sdf(sq) | sdf_to_path
back_len = len(back)
back_corners = len(critical_points(back))
back_loops = len(subpaths(back))

grown = sdf(sq) - 0.5 | sdf2path
grown_len = len(grown)
grown_corners = len(critical_points(grown))

a = sdf(rect(v2(0), v2(6, 2)))
b = sdf(circle(v2(0), 2))
mid = lerp(0.5, a, b) | sdf_to_path
mid_loops = len(subpaths(mid))
mid_corners = len(critical_points(mid))
mid_f = lerp(0.5, a, b)
worst = path_segments(discretize_path(mid)) -> (|s| abs(mid_f(s.start))) | reduce(max)

ring = sdf(circle(v2(0), 2)) - sdf(circle(v2(0), 1)) | sdf_to_path
ring_loops = len(subpaths(ring))
ring_outer = len(subpaths(ring)[0])
ring_inner = len(subpaths(ring)[1])

two = min(sdf(rect(v2(-3, 0), 1)), sdf(rect(v2(3, 0), 1))) | sdf_to_path
two_loops = len(subpaths(two))

stroke = sdf(polyline([v2(0), v2(4, 0)])) - 0.5 | sdf_to_path
stroke_len = len(stroke)
"#,
  )
  .unwrap();
  let near = |name: &str, want: f32, tol: f32| {
    let got = f(&ctx, name);
    assert!((got - want).abs() < tol, "{name}: {got} vs {want}");
  };
  near("back_len", 8., 1e-3);
  assert_eq!(i(&ctx, "back_loops"), 1);
  assert!(i(&ctx, "back_corners") >= 4);
  near("grown_len", 8. + std::f32::consts::PI, 2e-2);
  assert_eq!(i(&ctx, "grown_corners"), 0);
  assert_eq!(i(&ctx, "mid_loops"), 1);
  assert!(i(&ctx, "mid_corners") >= 4);
  assert!(f(&ctx, "worst") < 1e-4);
  assert_eq!(i(&ctx, "ring_loops"), 2);
  near("ring_outer", 4. * std::f32::consts::PI, 5e-2);
  near("ring_inner", 2. * std::f32::consts::PI, 5e-2);
  assert_eq!(i(&ctx, "two_loops"), 2);
  near("stroke_len", 8. + std::f32::consts::PI, 2e-2);

  for (src, want) in [
    (
      "sdf(polyline([v2(0), v2(4, 0)])) | sdf_to_path",
      "never negative",
    ),
    ("-sdf(rect(v2(0), 2)) | sdf_to_path", "unbounded"),
    (
      "lerp(0.5, sdf(rect(v2(0), 2)), sdf(rect(v2(2, 0), 2))) | sdf_to_path",
      "exactly zero over a whole region",
    ),
    (
      "min(sdf(rect(v2(-1, -1), 2) | rot(pi / 4)), sdf(rect(v2(1, 1), 2) | rot(pi / 4))) | \
       sdf_to_path",
      "touches itself",
    ),
  ] {
    let err = parse_and_eval_program(src).unwrap_err();
    assert!(format!("{err}").contains(want), "{src}: {err}");
  }
}

#[test]
fn booleans_operators_and_callable_coercion() {
  let ctx = parse_and_eval_program(
    r#"
a = sdf(circle(v2(-0.5, 0), 1))
b = sdf(circle(v2(0.5, 0), 1))
p = v2(0.9, 0)
u1 = union(a, b)
u2 = a | b
u3 = union([a, b])
n1 = intersect(a, b)
n2 = a & b
d1 = difference(a, b)
d2 = difference([a, b])
u = [u1(p), u2(p), u3(p)]
n = [n1(p), n2(p)]
d = [d1(p), d2(p)]

typed = |f: fn, x: v2| f(x)
via_closure = typed(a, v2(-0.5, 0))
field_arg = |f: sdf2| f(v2(-0.5, 0))
via_alias = field_arg(a)
path_fn = [0, 0.5] -> circle(v2(0), 2) | collect
path_x = path_fn[1]
piped = p | u1
piped_dyn = [p] -> (|q| q | u1) | reduce(add)
piped_path = 0.5 | circle(v2(0), 2)
piped_expr = p | (a - 0.5)
"#,
  )
  .unwrap();
  let seq = |name: &str| -> Vec<f32> {
    let val = ctx.get_global(name).unwrap();
    val
      .as_sequence()
      .unwrap()
      .consume(&ctx)
      .map(|v| v.unwrap().as_float().unwrap())
      .collect()
  };
  for (name, want) in [("u", -0.6), ("n", 0.4), ("d", 0.6)] {
    for got in seq(name) {
      assert!((got - want).abs() < 1e-3, "{name}: {got} vs {want}");
    }
  }
  assert!((f(&ctx, "via_closure") + 1.).abs() < 1e-3);
  assert!((f(&ctx, "via_alias") + 1.).abs() < 1e-3);
  assert!((f(&ctx, "piped") + 0.6).abs() < 1e-3);
  assert!((f(&ctx, "piped_dyn") + 0.6).abs() < 1e-3);
  assert!((f(&ctx, "piped_expr") + 0.1).abs() < 1e-3);
  let piped = ctx.get_global("piped_path").unwrap();
  assert!((piped.as_vec2().unwrap() - Vec2::new(-2., 0.)).norm() < 1e-3);
  let x = ctx.get_global("path_x").unwrap();
  assert!((x.as_vec2().unwrap() - Vec2::new(-2., 0.)).norm() < 1e-3);

  for (src, want) in [
    // reaches the builtin as a real callable, which then rejects the vec3 position
    (
      "box(2) | set_attr(\"m\", sdf(rect(v2(0), 1)))",
      "an sdf2d takes exactly one `vec2`",
    ),
    (
      "union([sdf(circle(v2(0), 1)), circle(v2(0), 1)])",
      "same kind",
    ),
    (
      "union([sdf(circle(v2(0), 1))], split_seams=true)",
      "only apply to mesh",
    ),
    ("union([box(1)], fill_rule='evenodd')", "only apply to path"),
    (
      "union(circle(v2(0), 1), rect(v2(0), 1))",
      "`path_union` is only supported in wasm",
    ),
    (
      "intersect([circle(v2(0), 1), rect(v2(0), 1)])",
      "`path_intersect` is only supported in wasm",
    ),
  ] {
    let err = parse_and_eval_program(src).unwrap_err();
    assert!(format!("{err}").contains(want), "{src}: {err}");
  }
}

#[test]
fn blended_profile_sweeps_into_a_manifold() {
  let ctx = parse_and_eval_program(
    r#"
pa = polygon([v2(-2, -1), v2(2, -1), v2(2, 0), v2(0.5, 0), v2(0.5, 2), v2(-0.5, 2), v2(-0.5, 0), v2(-2, 0)])
a = sdf(pa)
b = sdf(rect(v2(0), 2) | rot(0.3))
mesh = rail_sweep(
  spine_resolution=9,
  ring_resolution=48,
  spine=|u| v3(0, 0, u * 4),
  capped=false,
  crease_angle_threshold_deg=8,
  dynamic_profile=|u, u_ix| lerp(u, a, b) | sdf_to_path | align_start(pa)
)
"#,
  )
  .unwrap();
  let val = ctx.get_global("mesh").unwrap();
  let mesh = &val.as_mesh().unwrap().mesh;
  mesh.check_is_manifold::<false>().unwrap();
  assert_eq!(mesh.vertices.len(), 9 * 48);
}

#[test]
fn smooth_min_max_scalar() {
  let ctx = parse_and_eval_program(
    r#"
kinds = ["quad", "cubic", "quartic", "circular", "exp", "root"]
at_tie = kinds | map(|k| smin(1, 1, 0.5, k)) | collect
far = ["quad", "cubic", "quartic", "circular"] | map(|k| smin(0, 10, 0.5, k)) | collect
mx = kinds | map(|k| smax(0.3, -0.1, 0.4, k) + smin(-0.3, 0.1, 0.4, k)) | collect
off = smin(0.2, 0.3, 0) + smin(0.2, 0.3, -1, "exp")
"#,
  )
  .unwrap();
  let floats = |name: &str| -> Vec<f32> {
    let v = ctx.get_global(name).unwrap();
    v.as_sequence()
      .unwrap()
      .consume(&ctx)
      .map(|v| v.unwrap().as_float().unwrap())
      .collect()
  };
  for v in floats("at_tie") {
    assert!((v - 0.5).abs() < 1e-5, "{v}");
  }
  assert!(floats("far").iter().all(|&v| v == 0.));
  assert!(floats("mx").iter().all(|&v| v.abs() < 1e-6));
  assert!((f(&ctx, "off") - 0.4).abs() < 1e-6);
  let err = parse_and_eval_program("smin(1, 2, 0.1, \"cosine\")").unwrap_err();
  assert!(format!("{err}").contains("unknown `kind`"), "{err}");
}

/// Every node's analytic gradient matches central differences and stays within the 1-Lipschitz
/// bound the tracer relies on.
#[test]
fn new_nodes_gradients_and_lipschitz() {
  let ctx = parse_and_eval_program(
    r#"
a = sdf(rect(v2(-0.6, 0), v2(2, 1.4)) | rot(0.3))
b = sdf(circle(v2(0.7, 0.2), 0.9))
fields = [
  smin(a, b, 0.4), smin(a, b, 0.4, "cubic"), smin(a, b, 0.4, "quartic"),
  smin(a, b, 0.4, "circular"), smin(a, b, 0.4, "exp"), smin(a, b, 0.4, "root"),
  smax(a, b, 0.3), union(a, b, smooth=0.3), difference(a, b, smooth=0.2, kind="cubic"),
  intersect(a, b, smooth=0.2), abs(a) - 0.1, abs(-a), xor(a, b),
  symmetrize(v2(1, 1), a), elongate(v2(0.5, 0.2), b), reflect(v2(1, 2), 0.3, a)
]
"#,
  )
  .unwrap();
  let fields: Vec<_> = ctx
    .get_global("fields")
    .unwrap()
    .as_sequence()
    .unwrap()
    .consume(&ctx)
    .map(|v| v.unwrap())
    .collect();
  let h = 1e-6;
  for (ix, f) in fields.iter().enumerate() {
    let root = &f.as_sdf2d().unwrap().root;
    for i in 0..400 {
      let t = i as f64 * 0.731;
      let p = super::V::new((t * 1.3).sin() * 2.2, (t * 0.7).cos() * 1.8);
      let s = root.eval(p);
      let dx =
        (root.eval(p + super::V::new(h, 0.)).d - root.eval(p - super::V::new(h, 0.)).d) / (2. * h);
      let dy =
        (root.eval(p + super::V::new(0., h)).d - root.eval(p - super::V::new(0., h)).d) / (2. * h);
      let fd = super::V::new(dx, dy);
      assert!(
        s.g.norm() <= 1. + 1e-6,
        "field {ix} @ {p:?}: |g| = {}",
        s.g.norm()
      );
      // skip points straddling a crease, where the two one-sided gradients differ
      if fd.norm() <= 1. + 1e-6 && (fd - s.g).norm() > 1e-4 {
        let near_crease = [1e-4, -1e-4].iter().any(|&o| {
          (root.eval(p + super::V::new(o, 0.)).g - s.g).norm() > 1e-3
            || (root.eval(p + super::V::new(0., o)).g - s.g).norm() > 1e-3
        });
        assert!(near_crease, "field {ix} @ {p:?}: g {:?} vs fd {fd:?}", s.g);
      }
      assert!(
        fd.norm() <= 1. + 1e-4 || ix == 0,
        "field {ix} @ {p:?}: fd {fd:?}"
      );
    }
  }
}

#[test]
fn new_nodes_trace_and_round_trip() {
  let ctx = parse_and_eval_program(
    r#"
a = sdf(rect(v2(-1, 0), 2))
b = sdf(rect(v2(1, 0), 2) | rot(0.4))
sharp = union(a, b) | sdf_to_path | len
soft = union(a, b, smooth=0.3) | sdf_to_path | len
sharp_pts = union(a, b) | sdf_to_path | discretize_path | path_segments | map(|s| s.start)
soft_f = union(a, b, smooth=0.3)
contained = sharp_pts | map(soft_f) | reduce(max)
soft_crit = smin(a, b, 0.3, "cubic") | sdf_to_path | critical_points | len
sharp_crit = min(a, b) | sdf_to_path | critical_points | len
cut = smax(a, -b, 0.2) | sdf_to_path | len
ring = abs(sdf(circle(v2(0), 2))) - 0.25 | sdf_to_path
ring_len = len(ring)
ring_loops = len(subpaths(ring))
stadium = elongate(v2(1, 0), sdf(circle(v2(0), 1))) | sdf_to_path | len
half = symmetrize(v2(-1, 0), sdf(rect(v2(0.5, 0), 2))) | sdf_to_path | len
x = xor(sdf(rect(v2(0), 4)), sdf(rect(v2(0), 2))) | sdf_to_path | len
"#,
  )
  .unwrap();
  let (sharp, soft) = (f(&ctx, "sharp"), f(&ctx, "soft"));
  assert!(soft < sharp && soft > sharp * 0.8, "{sharp} {soft}");
  assert!(f(&ctx, "contained") < 1e-5, "{}", f(&ctx, "contained"));
  assert!(i(&ctx, "soft_crit") < i(&ctx, "sharp_crit"));
  assert!(f(&ctx, "cut") > 0.);
  let close = |name: &str, want: f32, tol: f32| {
    let got = f(&ctx, name);
    assert!((got - want).abs() < tol, "{name}: {got} vs {want}");
  };
  let pi = std::f32::consts::PI;
  close("ring_len", 8. * pi, 0.05);
  assert_eq!(i(&ctx, "ring_loops"), 2);
  close("stadium", 2. * pi + 4., 0.02);
  close("half", 6., 1e-3);
  close("x", 24., 1e-3);
}

/// Per ring (keyed by the spine height `y`), each vertex's polar `(radius, angle)` about the spine
/// and its `v`.
fn sweep_rings(src: &str) -> Vec<Vec<(f32, f32, f32)>> {
  use mesh::linked_mesh::ChannelStore;

  let ctx = crate::parse_and_eval_program(src).unwrap();
  let rendered = ctx.rendered_meshes.into_inner();
  let mesh = &rendered[0].mesh.mesh;
  let ChannelStore::Vec2(uv) = &mesh.vertex_channels["uv"].store else {
    panic!("no uv channel");
  };
  let mut rings: Vec<(f32, Vec<(f32, f32, f32)>)> = Vec::new();
  for (key, v) in mesh.vertices.iter() {
    let p = v.position;
    let polar = (p.x.hypot(p.z), p.z.atan2(p.x), uv[key][1]);
    match rings.iter_mut().find(|(y, _)| (y - p.y).abs() < 1e-4) {
      Some((_, ring)) => ring.push(polar),
      None => rings.push((p.y, vec![polar])),
    }
  }
  rings.sort_by(|a, b| a.0.total_cmp(&b.0));
  rings.into_iter().map(|(_, r)| r).collect()
}

#[test]
fn rail_sweep_sdf_profile_samples_lie_on_the_outline() {
  let rings = sweep_rings(
    r#"
rail_sweep(
  spine=|u| v3(0, u * 10, 0),
  spine_resolution=12,
  ring_resolution=40,
  dynamic_profile=|u| sdf(circle(v2(0), 1)) - (1 + u),
) | render
"#,
  );
  assert_eq!(rings.len(), 12);
  // unprojected samples, on the outline's chords, miss by ~2e-4
  for (ix, ring) in rings.iter().enumerate() {
    let want = 2. + ix as f32 / 11.;
    for &(r, ..) in ring {
      assert!((r - want).abs() < 4e-6, "ring {ix}: radius {r} vs {want}");
    }
  }
}

#[test]
fn rail_sweep_sdf_profile_keeps_corners_away_from_a_blend() {
  // a 5-point star blended into a circle at its +x tip: the other four tips stay corners
  let rings = sweep_rings(
    r#"
star = 0..10 -> |i| { a = i * pi / 5; r = if i % 2 == 0 { 6 } else { 3 }; v2(cos(a), sin(a)) * r }
rail_sweep(
  spine=|u| v3(0, u * 10, 0),
  spine_resolution=20,
  ring_resolution=60,
  dynamic_profile=|u| {
    s = smin(sdf(polygon(star)), sdf(circle(v2(6.5, 0), 1.5)), 0.2 + u * 0.4)
    s | rot(u * 0.6)
  },
) | render
"#,
  );
  let mut prev_start: Option<f32> = None;
  for (ix, ring) in rings.iter().enumerate() {
    let tips = ring
      .iter()
      .filter(|&&(r, ..)| (r - 6.).abs() < 1e-4)
      .count();
    assert!(tips >= 4, "ring {ix}: {tips} tips");
    // the ring start follows the profile's rotation instead of jumping between corners
    let start = ring.iter().find(|&&(.., v)| v == 0.).unwrap().1;
    if let Some(prev) = prev_start {
      let d = (start - prev).rem_euclid(std::f32::consts::TAU);
      assert!(
        d.min(std::f32::consts::TAU - d) < 0.1,
        "ring {ix}: start jumped {d}"
      );
    }
    prev_start = Some(start);
  }
}

#[test]
fn rail_sweep_sdf_profile_matches_loops_across_rings() {
  // the islands trade places in area order halfway along; each keeps its own ring count
  let ctx = crate::parse_and_eval_program(
    r#"
rail_sweep(
  spine=|u| v3(0, u * 10, 0),
  spine_resolution=30,
  ring_resolution=[40, 30],
  capped=false,
  dynamic_profile=|u| min(sdf(circle(v2(-3, 0), 1 + u)), sdf(circle(v2(3, 0), 2 - u))),
) | render
"#,
  )
  .unwrap();
  let rendered = ctx.rendered_meshes.into_inner();
  let mesh = &rendered[0].mesh.mesh;
  mesh.check_is_manifold::<false>().unwrap();
  assert_eq!(mesh.connected_components().len(), 2);
  assert_eq!(mesh.vertices.len(), 30 * 70);
  let longest = mesh
    .edges
    .values()
    .map(|e| e.length(&mesh.vertices))
    .fold(0f32, f32::max);
  assert!(longest < 1., "{longest}");
}

#[test]
fn exact_leaves_match_finely_flattened_ones() {
  let ctx = crate::parse_and_eval_program(
    r#"
shapes = [
  circle(v2(0.3, -0.2), 2.5),
  path() | move(v2(3, 0)) | arc(3, 1.5, 30, false, true, v2(-3, 0)) | arc(3, 1.5, 30, false, true, v2(3, 0)) | close,
  path() | move(v2(-3, -2)) | quadratic_bezier(v2(0, 5), v2(3, -2)) | cubic_bezier(v2(2, -5), v2(-4, 3), v2(-3, -2)) | close,
  fill_rule('evenodd', path() | move(v2(-4, 0)) | cubic_bezier(v2(-4, 5), v2(4, -5), v2(4, 0)) | cubic_bezier(v2(4, 5), v2(-4, -5), v2(-4, 0)) | close),
  path() | move(v2(-3, -2)) | line(v2(2, -2)) | arc(1, 1, 0, false, true, v2(3, -1)) | line(v2(3, 2)) | arc(2, 2, 0, false, true, v2(-1, 2)) | close,
  circle(v2(0), 2) | scale(v2(2, 1)) | rot(0.4),
  path() | move(v2(-4, -1)) | cubic_bezier(v2(-2, 3), v2(2, -3), v2(4, 1)),
  path() | move(v2(5, 0)) | arc(5, 0.4, 70, false, true, v2(-5, 0)) | arc(5, 0.4, 70, false, true, v2(5, 0)) | close,
  // cusps, where the curve's speed vanishes
  path() | move(v2(-4, -2)) | cubic_bezier(v2(4, 4), v2(-4, 4), v2(4, -2)) | close,
  path() | move(v2(-3, 0)) | cubic_bezier(v2(-3, 0), v2(3, 0), v2(3, 0)) | quadratic_bezier(v2(0, 4), v2(-3, 0)) | close,
]
pts = 0..3000 -> |i| v2(fract(abs(sin(i * 12.9898) * 43758.55)), fract(abs(sin(i * 78.233) * 12345.67))) * 13 - 6.5
worst = shapes -> |s| {
  a = sdf(s)
  b = sdf(discretize_path(s, curve_angle_degrees=0.1))
  pts -> (|p| abs(a(p) - b(p))) | reduce(max)
} | collect
"#,
  )
  .unwrap();
  let worst = ctx.get_global("worst").unwrap();
  let worst: Vec<f32> = worst
    .as_sequence()
    .unwrap()
    .consume(&ctx)
    .map(|v| v.unwrap().as_float().unwrap())
    .collect();
  for (ix, w) in worst.iter().enumerate() {
    assert!(*w < 1e-3, "shape {ix}: worst |exact - flat| {w}");
  }
}

/// Outlines whose coarse steps used to skip a narrow stretch, never close, or swallow a nearby
/// loop: the X traced twice (one copy read as a hole), a loop that lapped until the evaluation
/// budget ran out, and a thin ring whose hole went unseen.
#[test]
fn rail_sweep_sdf_profiles_with_narrow_features() {
  let x = "(path() | move(-1, -1) | line(1, 1) | scale(2) | sdf | sub(b=0.4)) | smin(b=path() | \
           move(1, -1) | line(-1, 1) | scale(2) | sdf | sub(b=0.4), k=1, kind='exp')";
  for (ring_resolution, profile, components) in [
    (
      16,
      format!("mix(pow(cos(u * tau) * 0.5 + 0.5, 4), {x}, rect(v2(0), v2(20, 1)) | sdf)"),
      1,
    ),
    (
      48,
      format!("mix(pow(cos(u * tau) * 0.5 + 0.5, 4), {x}, rect(v2(0), v2(4, 1)) | sdf)"),
      1,
    ),
    (
      8,
      "abs(sdf(circle(v2(0.2, 0), 3 + u))) - 0.03".to_owned(),
      2,
    ),
  ] {
    let src = format!(
      "rail_sweep(spine=|u| v3(0, u * 10, 0), spine_resolution=48, \
       ring_resolution={ring_resolution}, capped=false, dynamic_profile=|u| {profile}) | render"
    );
    let ctx = crate::parse_and_eval_program(&src).unwrap_or_else(|e| panic!("{profile}: {e}"));
    let rendered = ctx.rendered_meshes.into_inner();
    let mesh = &rendered[0].mesh.mesh;
    mesh.check_is_manifold::<false>().unwrap();
    assert_eq!(mesh.connected_components().len(), components, "{profile}");
  }
}

#[test]
fn sdf_edge_cases_and_sweep_continuity() {
  // Exact ellipse foot point at a dyadic subdivision cut (θ = π/4 normal)
  let ctx = parse_and_eval_program(
    r#"
e = sdf(path() | move(v2(2, 0)) | arc(2, 1, 0, false, true, v2(-2, 0)) | arc(2, 1, 0, false, true, v2(2, 0)) | close)
d_mid = e(v2(sqrt(2), sqrt(2) * 0.5) + normalize(v2(1, 2)) * 0.5)

// Sub-cell thin stroke and tiny hole narrower than scale / 256
stroke_loops = len(subpaths(sdf(polyline([v2(-10, 0.007), v2(10, 0.007)])) - 0.01 | sdf_to_path))
hole_loops = len(subpaths(difference(sdf(rect(v2(0), v2(20, 1))), sdf(circle(v2(0.03, 0.01), 0.03))) | sdf_to_path))
"#,
  )
  .unwrap();
  assert!(
    (f(&ctx, "d_mid") - 0.5).abs() < 1e-5,
    "{}",
    f(&ctx, "d_mid")
  );
  assert_eq!(i(&ctx, "stroke_loops"), 1);
  assert_eq!(i(&ctx, "hole_loops"), 2);

  // `abs` sign change across a smooth blend reports the pinch instead of burning budget
  let err = parse_and_eval_program(
    "smin(abs(sdf(circle(v2(0), 2))), sdf(circle(v2(1.5, 0), 1)), 0.5) | sdf_to_path",
  )
  .unwrap_err();
  assert!(format!("{err}").contains("touches itself"), "{err}");

  // Expanding thin ring (outer/hole winding must not swap) and close concentric rings at coarse res
  for (res, profile, components) in [
    (
      16,
      "abs(sdf(circle(v2(0.2, 0), 3 + u))) - (0.02 + 0.05 * u)",
      2,
    ),
    (
      16,
      "min(abs(sdf(circle(v2(0), 3))) - 0.015, abs(sdf(circle(v2(0), 2.94 + 0.01 * u))) - 0.015)",
      4,
    ),
  ] {
    let src = format!(
      "rail_sweep(spine=|u| v3(0, u * 10, 0), spine_resolution=12, ring_resolution={res}, \
       capped=false, dynamic_profile=|u| {profile}) | render"
    );
    let ctx = parse_and_eval_program(&src).unwrap_or_else(|e| panic!("{profile}: {e}"));
    let rendered = ctx.rendered_meshes.into_inner();
    let mesh = &rendered[0].mesh.mesh;
    mesh.check_is_manifold::<false>().unwrap();
    assert_eq!(mesh.connected_components().len(), components, "{profile}");
  }

  // Fading corner under `smin` keeps the ring start continuous instead of jumping to another corner
  let rings = sweep_rings(
    r#"
rail_sweep(
  spine=|u| v3(0, u * 6, 0),
  spine_resolution=24,
  ring_resolution=48,
  capped=false,
  dynamic_profile=|u| smin(sdf(rect(v2(0), 2)), sdf(circle(v2(1, 1), 0.8)), 0.01 + u * 0.5),
) | render
"#,
  );
  let starts: Vec<(f32, f32)> = rings
    .iter()
    .map(|r| {
      let &(rad, ang, _) = r.iter().find(|&&(.., v)| v == 0.).unwrap();
      (rad * ang.cos(), rad * ang.sin())
    })
    .collect();
  let max_jump = starts
    .windows(2)
    .map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1))
    .fold(0f32, f32::max);
  assert!(max_jump < 0.1, "seam jumped by {max_jump}");
}

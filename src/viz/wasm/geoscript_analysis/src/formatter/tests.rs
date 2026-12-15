use super::{format_source, DEFAULT_MAX_WIDTH};

fn fmt(src: &str) -> String {
  let out =
    format_source(src, DEFAULT_MAX_WIDTH).unwrap_or_else(|e| panic!("{}\n---\n{src}", e.message));
  let again = format_source(&out, DEFAULT_MAX_WIDTH).unwrap();
  assert_eq!(out, again, "not idempotent");
  out
}

#[test]
fn layout() {
  let src = r#"dir_light(color=0xfffff3, shadow_map_size={width: 2048*2, height: 2048*2}, shadow_map_type="vsm",
  target=vec3(0))
  | trans(-200, 50, 0)
  | render;

silo = tessellate_path(p)
  | extrude(up=v3(0, h, 0))
bars = 0..n -> |k| {
  a = -half + (k+0.5)*seg
  box(w, t, b) | rot(v3(0, a, 0)) | apply_transforms
} | join
rows = xs -> |x| {
  x*2
}
ps = ps | join | trans(-50, 0, -50)
q = sample(flags, v2(((i % w) * 8 + ix % 8 + 0.5) / (w * 8), (floor(i / w) + 0.5) / rows), filter='nearest') > 0.5
d = texture_zip(|d, g, m| {
  d * (1-m) + g*m
}, [diffuse, grain, grain_mask])
k = foo(bar(|x| {
  a
  b
}))
perm = [34, 117, 147, 228, 45, 141, 220, 44, 255, 213, 71, 4, 182, 43, 159, 229, 178, 212, 125, 127, 93, 148]
z = if c {
  1
} else if d { 2 } else { 3 }
y = if c { 1 } else { -1 }"#;
  let expected = r#"dir_light(
  color=0xfffff3,
  shadow_map_size={ width: 2048 * 2, height: 2048 * 2 },
  shadow_map_type='vsm',
  target=vec3(0),
)
  | trans(-200, 50, 0)
  | render

silo = tessellate_path(p)
  | extrude(up=v3(0, h, 0))
bars = 0..n
  -> |k| {
    a = -half + (k + 0.5) * seg
    box(w, t, b)
      | rot(v3(0, a, 0))
      | apply_transforms
  }
  | join
rows = xs -> |x| {
  x * 2
}
ps = ps
  | join
  | trans(-50, 0, -50)
q = sample(
  flags,
  v2(((i % w) * 8 + ix % 8 + 0.5) / (w * 8), (floor(i / w) + 0.5) / rows),
  filter='nearest',
) > 0.5
d = texture_zip(|d, g, m| {
  d * (1 - m) + g * m
}, [diffuse, grain, grain_mask])
k = foo(bar(|x| {
  a
  b
}))
perm = [
  34, 117, 147, 228, 45, 141, 220, 44, 255, 213, 71, 4, 182, 43, 159, 229, 178, 212, 125, 127, 93,
  148,
]
z = if c {
  1
} else if d {
  2
} else {
  3
}
y = if c { 1 } else { -1 }"#;
  assert_eq!(fmt(src), expected);
}

/// Spots where line structure is syntax: the output must parse to the same tree.
#[test]
fn line_sensitive_syntax() {
  assert_eq!(fmt("x = 1;\n-y | render"), "x = 1;\n-y | render");
  assert_eq!(fmt("a = foo\n[1, 2] | render"), "a = foo\n[1, 2] | render");
  // The shorthand body ends at the line end, so `| join` must stay on its own line.
  assert_eq!(
    fmt("xs -> |x| x | add(1)\n  | join"),
    "xs\n  -> |x| x | add(1)\n  | join"
  );
  // Inside a shorthand body nothing outside `(`/`[` may break, maps included.
  let long = "ys = xs -> |x| x + { alpha: x | f | g, beta: 2, gamma: x | h | i, delta: \
              some_long_name_here }";
  assert_eq!(fmt(long), long);
  assert_eq!(
    fmt("r = 0.. | take(5) | collect"),
    "r = 0..\n  | take(5)\n  | collect"
  );
}

#[test]
fn comments_and_misc() {
  let src = "import { a, b } from \"lib\"
export foo: int = a + b
type Pt = vec3 | vec2
s = \"it's\" + \"plain\"
y = foo(a, // first
  b // second
)
x = a
  // stage
  | b // trailing
  | c


blk = {
  a = 1
  // dangling
}
f = <T>|x: int, y: vec3 = vec3(0), [p, q = 2]|: num { x }
g = || {}
v = -x*-(y+1) - !z";
  let expected = "import { a, b } from 'lib'
export foo: int = a + b
type Pt = vec3 | vec2
s = \"it's\" + 'plain'
y = foo(
  a, // first
  b, // second
)
x = a
  // stage
  | b // trailing
  | c

blk = {
  a = 1
  // dangling
}
f = <T>|x: int, y: vec3 = vec3(0), [p, q = 2]|: num { x }
g = || {}
v = -x * -(y + 1) - !z";
  assert_eq!(fmt(src), expected);
}

#[test]
fn long_closure_params() {
  let src = "build_curl = |start_len: int, width: num, thickness: num, curl_len: int, curl_depth: \
             num, curl_end_radius: num| {
  a = 1
  a
}
xs -> |a, b| a + b";
  let expected = "build_curl = |
  start_len: int,
  width: num,
  thickness: num,
  curl_len: int,
  curl_depth: num,
  curl_end_radius: num
| {
  a = 1
  a
}
xs -> |a, b| a + b";
  assert_eq!(fmt(src), expected);
}

use geoscript::{
  ast::{Statement, TopLevelStatement},
  ty::AbstractType,
  type_infer::{infer_expr, infer_statement, TypeEnv},
  ArgType, EvalCtx,
};

use crate::{Analysis, AnalysisCtx};

#[test]
fn complete_rhs_calls_are_not_reapplied_by_core_inference() {
  let src = r#"result = 1 | vec3(2)"#;
  let ctx = AnalysisCtx::new();
  assert!(matches!(core_type(src), AbstractType::Unknown));
  assert!(matches!(
    definition_type(&ctx, src, "result"),
    AbstractType::Unknown
  ));
  assert!(ctx
    .analyze(src, false, "")
    .diagnostics
    .iter()
    .any(|d| d.message.contains("bit_or")));

  // Unknown coordinates may make translate complete (two vec2/path operands) or partial.
  // Neither interpretation is proven, so neither consumer may claim a result type.
  let src = r#"result = |a, b| path() | translate(a, b)"#;
  let AbstractType::Callable(callable) = definition_type(&ctx, src, "result") else {
    panic!("expected callable");
  };
  assert!(
    matches!(*callable.return_type, AbstractType::Unknown),
    "{callable:?}"
  );
  assert!(matches!(
    core_type(&format!("{src}\nout = result(x, y)")),
    AbstractType::Unknown
  ));
}

#[test]
fn named_paths_and_destructured_parameter_annotations() {
  let src = r#"p = path() | move(0, 0) | line(1, 0)
result = p(0.5)"#;
  assert!(matches!(runtime_type(src, "result"), ArgType::Vec2));
  assert!(matches!(
    core_type(src).as_single_arg_type(),
    Some(ArgType::Vec2)
  ));
  assert!(matches!(
    definition_type(&AnalysisCtx::new(), src, "result").as_single_arg_type(),
    Some(ArgType::Vec2)
  ));

  let src = r#"result = |[x, y]: seq| x"#;
  for ty in [
    core_type(src),
    definition_type(&AnalysisCtx::new(), src, "result"),
  ] {
    let AbstractType::Callable(callable) = ty else {
      panic!("expected callable");
    };
    assert!(matches!(
      callable.params[0].ty.as_single_arg_type(),
      Some(ArgType::Sequence)
    ));
    assert!(matches!(*callable.return_type, AbstractType::Unknown));
  }
}

#[test]
fn recursive_calls_and_rebinding_keep_definition_identity() {
  let ctx = AnalysisCtx::new();
  let src = r#"f = |n: int| if n > 0 { f(n - 1) } else { 0 }
x = 1
x = x + 1
y = x
"#;
  let recursive_col = src.lines().next().unwrap().find("f(n").unwrap() as u32 + 1;
  let def = ctx
    .goto_definition(src, 1, recursive_col, false, "")
    .unwrap();
  assert_eq!((def.start_line, def.start_col), (1, 1));
  for (line, col, expected_line) in [(3, 5, 2), (4, 5, 3)] {
    let def = ctx.goto_definition(src, line, col, false, "").unwrap();
    assert_eq!((def.start_line, def.start_col), (expected_line, 1));
  }
}

pub(super) fn definition_type(ctx: &AnalysisCtx, src: &str, name: &str) -> AbstractType {
  let program = geoscript::parse_program_src(&ctx.eval_ctx, src).unwrap();
  let analysis = Analysis::build(&ctx.eval_ctx, &program);
  let def = analysis
    .all_defs()
    .iter()
    .rev()
    .find(|def| {
      ctx
        .eval_ctx
        .interned_symbols
        .with_resolved(def.name, |s| s == name)
        == Some(true)
    })
    .unwrap();
  def.ty.clone()
}

pub(super) fn core_type(src: &str) -> AbstractType {
  let ctx = EvalCtx::default();
  let program = geoscript::parse_program_src(&ctx, src).unwrap();
  let mut env = TypeEnv::new(&ctx);
  let mut ty = AbstractType::Unknown;
  for statement in &program.statements {
    if let TopLevelStatement::Statement(statement) = statement {
      if let Statement::Assignment { expr, .. } = statement {
        ty = infer_expr(&ctx, &mut env, expr);
      }
      infer_statement(&ctx, &mut env, statement);
    }
  }
  ty
}

pub(super) fn runtime_type(src: &str, name: &str) -> ArgType {
  let ctx = EvalCtx::default();
  let mut program = geoscript::parse_program_src(&ctx, &format!("{src}\n{name}")).unwrap();
  geoscript::optimizer::optimize_ast(&ctx, &mut program).unwrap();
  geoscript::eval_program_into_scope(&ctx, &program, &ctx.globals)
    .unwrap()
    .get_type()
}

#[test]
fn subdivision_return_types_agree_with_execution() {
  for src in [
    r#"result = box(1) | subdivide_by_plane(v3(0, 1, 0), 0)"#,
    r#"result = box(1) | subdivide_by_plane([v3(0, 1, 0)], [0])"#,
  ] {
    assert!(matches!(runtime_type(src, "result"), ArgType::Mesh));
    assert!(matches!(
      core_type(src).as_single_arg_type(),
      Some(ArgType::Mesh)
    ));
    assert!(matches!(
      definition_type(&AnalysisCtx::new(), src, "result").as_single_arg_type(),
      Some(ArgType::Mesh)
    ));
  }
}

#[test]
fn pipeline_overload_consumption_and_global_sigil() {
  for (src, expected) in [
    (r#"result = 3.0 | vec3(1, 2)"#, "vec3"),
    (r#"result = 3.0 | @v3(1, 2)"#, "vec3"),
    (r#"result = box(1) | @translate(1, 2, 3)"#, "mesh"),
    (r#"result = 4.0 | vec3(x=1, 2)"#, "vec3"),
  ] {
    let ctx = AnalysisCtx::new();
    assert!(
      ctx.analyze(src, false, "").diagnostics.is_empty(),
      "{src}: {:?}",
      ctx.analyze(src, false, "").diagnostics
    );
    assert_eq!(
      definition_type(&ctx, src, "result")
        .display_str()
        .as_deref(),
      Some(expected),
      "{src}"
    );
    assert_eq!(
      core_type(src).display_str().as_deref(),
      Some(expected),
      "{src}"
    );
    assert_eq!(runtime_type(src, "result").as_str(), expected, "{src}");
  }
}

#[test]
fn references_follow_active_bindings_and_local_call_targets() {
  let ctx = AnalysisCtx::new();
  let src = r#"x = 1
y = {
  x = "inner"
  x
}
z = x
f = |v: int| v
a = f(1)
b = 1 | f(2)
"#;
  let outer = ctx.goto_definition(src, 6, 5, false, "").unwrap();
  assert_eq!((outer.start_line, outer.start_col), (1, 1));
  assert_eq!(
    ctx.hover(src, 6, 5, false, "").unwrap().content,
    "(variable) x: int"
  );
  let inner = ctx.goto_definition(src, 4, 3, false, "").unwrap();
  assert_eq!((inner.start_line, inner.start_col), (3, 3));
  for (line, col) in [(8, 5), (9, 9)] {
    let def = ctx.goto_definition(src, line, col, false, "").unwrap();
    assert_eq!((def.start_line, def.start_col), (7, 1));
    assert!(ctx
      .hover(src, line, col, false, "")
      .unwrap()
      .content
      .contains("|v: int|"));
  }
}

#[test]
fn pattern_bindings_keep_individual_locations_and_types() {
  let ctx = AnalysisCtx::new();
  let src = r#"f = |x: int, y: float| {
  a = x
  b = y
  a + b
}
{ outer: { inner }, renamed: value } = { outer: { inner: true }, renamed: 1 }
copy = inner
other = value
"#;
  for (line, col, definition_col, expected) in [(2, 7, 6, "int"), (3, 7, 14, "float")] {
    let def = ctx.goto_definition(src, line, col, false, "").unwrap();
    assert_eq!((def.start_line, def.start_col), (1, definition_col));
    assert!(ctx
      .hover(src, line, col, false, "")
      .unwrap()
      .content
      .ends_with(expected));
    assert!(ctx
      .hover(src, 1, definition_col, false, "")
      .unwrap()
      .content
      .ends_with(expected));
  }
  for (line, name) in [(7, "inner"), (8, "value")] {
    let col = src
      .lines()
      .nth(line as usize - 1)
      .unwrap()
      .find(name)
      .unwrap() as u32
      + 1;
    let def = ctx.goto_definition(src, line, col, false, "").unwrap();
    let definition_line = src.lines().nth(5).unwrap();
    assert_eq!(
      (def.start_line, def.start_col),
      (6, definition_line.find(name).unwrap() as u32 + 1)
    );
  }
}

#[test]
fn reachable_unknown_return_is_not_narrowed_by_known_exit() {
  for src in [
    r#"f = |g, c| { if c { return 1 }
g(0) }"#,
    r#"f = |g, c| { if c { return g(0) }
return 1 }"#,
  ] {
    let AbstractType::Callable(callable) = definition_type(&AnalysisCtx::new(), src, "f") else {
      panic!("expected callable");
    };
    assert!(
      matches!(*callable.return_type, AbstractType::Unknown),
      "{src}: {callable:?}"
    );
  }
  let src = r#"f = |c| { if c { return 1 }
return 2.0 }"#;
  let AbstractType::Callable(callable) = definition_type(&AnalysisCtx::new(), src, "f") else {
    panic!("expected callable");
  };
  assert_eq!(callable.return_type.display_str().as_deref(), Some("num"));
}

#[test]
fn no_false_errors_on_union_returns_or_variadic_calls() {
  let ctx = AnalysisCtx::new();
  for src in [
    "f = |x|: float { sigmoid(x) }",
    "f = |x|: mesh { box(1) | union(x) | translate(0, 1, 0) }",
    "f = |a| a + 1\ng = |a| a * 2\nh = compose(f, g)",
    "print(1, 2, 3)",
  ] {
    let errs: Vec<_> = ctx
      .analyze(src, true, "")
      .diagnostics
      .into_iter()
      .filter(|d| d.severity == crate::DiagnosticSeverity::Error)
      .map(|d| d.message)
      .collect();
    assert!(errs.is_empty(), "{src}: {errs:?}");
  }
  assert!(ctx
    .analyze("f = |x|: mesh { 1 }", true, "")
    .diagnostics
    .iter()
    .any(|d| d.message.contains("return type mismatch")));
}

#[test]
fn definitions_take_their_types_from_core_inference() {
  let ctx = AnalysisCtx::new();
  let shown = |src: &str, name: &str| {
    definition_type(&ctx, src, name)
      .display_str()
      .unwrap_or_else(|| "?".to_owned())
  };
  for (src, name, expected) in [
    ("r = 0..3 -> |i| srandv(i, v3(0), v3(1))", "i", "int"),
    (
      "r = 0..3 -> |i| { p = srandv(i, v3(0), v3(1))\np }",
      "p",
      "vec3",
    ),
    ("xs = [1, 2.5]\nr = xs | map(|x| x * 2)", "x", "num"),
    ("r = fold(0, |acc, x| acc + x * 0.5, [1, 2])", "acc", "num"),
    // a named closure is shown as its calls used it
    (
      "f = |a, b| a + b\nx = f(1, 2)\ny = f(v3(1), v3(2))",
      "f",
      "|a: <int | vec3>, b: <int | vec3>|: <int | vec3>",
    ),
    ("f = |a, b| a + b", "f", "|a, b|: ?"),
    ("xs: seq<int> = []\ny = xs[0]", "y", "int"),
    ("m = if 1 > 0 { box(1) }\nr = m ?? box(2)", "r", "mesh"),
    (
      "m = if 1 > 0 { box(1) }\nr = if m != nil { m } else { box(2) }",
      "r",
      "mesh",
    ),
    (
      "m = if 1 > 0 { 1 }\nr = if m == nil { 0 } else if m > 2 { m } else { 3 }",
      "r",
      "int",
    ),
  ] {
    assert_eq!(shown(src, name), expected, "{src}");
  }
}

#[test]
fn strict_checks_warn_and_name_the_call_that_typed_a_closure_body() {
  let ctx = AnalysisCtx::new();
  let diagnostics = |src: &str| {
    let found = ctx.analyze(src, false, "").diagnostics;
    let shown = |d: &crate::AnalysisDiagnostic| {
      format!(
        "{:?} {}:{} {}",
        d.severity, d.start_line, d.start_col, d.message
      )
    };
    found.iter().map(shown).collect::<Vec<_>>()
  };
  for (src, expected) in [
    (
      "m = if 1 > 0 { box(1) }\nr = m + v3(1)",
      "Warning 2:5 operator is not defined for `mesh | nil` and `vec3`: the left operand may be \
       `nil`",
    ),
    (
      "f = |x: <int | str>| sqrt(x)",
      "Warning 1:22 argument 1 may be `str`, which no overload accepts",
    ),
    (
      "f = |x: int| x\ny = if 1 > 0 { 1 }\nz = f(y)",
      "Warning 3:5 argument 1 may be `nil`, but `int` is expected",
    ),
    (
      "x: seq<int> = [1, 2.5]",
      "Error 1:15 type mismatch: `x` was annotated as `seq<int>` but the value has type `seq<num>`",
    ),
    (
      "y = if 1 > 0 { 1 }\nx: int = y",
      "Warning 2:10 type mismatch: `x` was annotated as `int` but the value may be `nil`",
    ),
    (
      "f = |x: int|: int if x > 0 { x }",
      "Warning 1:19 return type mismatch: expected `int` but value may be `nil`",
    ),
    (
      "f = |x: int, g: <|bool|: int>|: bool {}",
      "Error 1:5 return type mismatch: expected `bool` but value has type `nil`",
    ),
    (
      "f = |a, b| a + b\nx = f(1, 2)\ny = f(box(1), 'a')",
      "Error 1:12 operator is not defined for `mesh` and `str` (in the call at 3:5, with (mesh, \
       str))",
    ),
    (
      "apply = |f, x| f(x)\ny = apply(|v| v + 'a', box(1))",
      "Error 2:15 operator is not defined for `mesh` and `str` (in the call at 1:16, with (mesh))",
    ),
  ] {
    assert_eq!(diagnostics(src), [expected], "{src}");
  }
  for src in [
    "m = if 1 > 0 { box(1) }\nr = (m ?? box(2)) + v3(1)",
    "m = if 1 > 0 { box(1) }\nr = if m != nil { m + v3(1) }",
    // which overload runs is unknown, so the callback body's types are only candidates
    "f = |xs| xs -> |s, j| if s == 'A' { box(1) | trans(j, 0, 0) }",
    "t = texture(8, 8, |uv| uv.x)\nr = t -> |v| 1 - v",
    "ps = [box(1), nil] | filter(|v| v != nil) | join | scale(2)",
  ] {
    assert_eq!(diagnostics(src), [""; 0], "{src}");
  }
}

#[test]
fn builtin_docs_show_structured_types() {
  let ctx = AnalysisCtx::new();
  let shown = |name: &str, sig: usize| {
    let (name, def) = ctx.lookup_builtin(name).unwrap();
    let docs = &crate::format::builtin_docs(name, def).signatures[sig];
    let params: Vec<_> = docs
      .params
      .iter()
      .map(|param| format!("{}: {}", param.name, param.ty))
      .collect();
    format!("({}) → {}", params.join(", "), docs.return_type)
  };
  assert_eq!(
    shown("map", 0),
    "(fn: |x: A, ix: int|: B, sequence: seq<A>) → seq<B>"
  );
  assert_eq!(
    shown("join", 0),
    "(meshes: seq<T>) → T where T: mesh | path"
  );
  assert_eq!(
    shown("texture_mean", 0),
    "(texture: texture) → float | vec2 | vec3 | vec4"
  );
  assert!(shown("color_ramp", 0).ends_with("→ |x: <num | texture>|: <vec3 | texture>"));
}

#[test]
fn callback_parameters_carry_the_builtins_docs() {
  let ctx = AnalysisCtx::new();
  let src = "body = box(4)\ngear = circle(v2(0), 1)\nout = body | emboss(gear, |p, n, d| 0.1 * \
             -d)\nxs = [1, 2] -> |v| v * 2";
  let hover = |line, col| ctx.hover(src, line, col, false, "").unwrap();
  let d = hover(3, 34);
  assert_eq!(d.content, "(parameter) d: float");
  let detail = d.detail.unwrap();
  assert!(
    detail.starts_with("`dist` of the `height` callback of `emboss`\n\nThe field's value"),
    "{detail}"
  );
  // a use of the parameter says the same
  assert_eq!(hover(3, 44).detail.unwrap(), detail);
  assert!(hover(4, 17)
    .detail
    .unwrap()
    .starts_with("`x` of the `fn` callback of `map`"));

  // `->` on a mesh is `warp`; a trailing attribute bag doesn't cost the others their types
  let src = "m = box(4)\n  + v3(1)\n  -> |p, n, {uv}| p * 2 + n";
  let p = ctx.hover(src, 3, 7, false, "").unwrap();
  assert_eq!(p.content, "(parameter) p: vec3");
  assert!(p
    .detail
    .unwrap()
    .starts_with("`pos` of the `fn` callback of `map`"));
  assert_eq!(
    ctx.hover(src, 3, 10, false, "").unwrap().content,
    "(parameter) n: vec3"
  );
  assert!(ctx.analyze(src, false, "").diagnostics.is_empty());

  let (name, def) = ctx.lookup_builtin("emboss").unwrap();
  let docs = crate::format::builtin_docs(name, def);
  let height = docs.signatures[0]
    .params
    .iter()
    .find(|param| param.name == "height")
    .unwrap();
  let names: Vec<_> = height
    .callback
    .iter()
    .map(|param| param.name.as_str())
    .collect();
  assert_eq!(names, ["pos", "normal", "dist"]);
}

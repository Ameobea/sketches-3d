//! Static-error census over dumped corpus sources (`scripts/geoscript-corpus-dump.ts`):
//!
//!   cargo run -p geoscript_analysis --example census -- <dir>
//!
//! Prints every error diagnostic with its source line, then the totals.  With `--warnings`
//! the strict-typing warnings are listed too.  Diff the output of two builds to see what a
//! checker change newly reports.  Also times core inference over each source, which is what
//! the optimizer pays.

use std::{fs, time::Instant};

use geoscript::{
  ast::TopLevelStatement,
  type_infer::{infer_statement, TypeEnv},
  EvalCtx,
};
use geoscript_analysis::{AnalysisCtx, DiagnosticSeverity};

fn core_inference_ms(src: &str, globals: &str) -> f64 {
  let ctx = EvalCtx::default();
  let parsed =
    geoscript::parse_program_maybe_with_prelude_and_ambient(&ctx, src.to_owned(), true, globals);
  let Ok(mut program) = parsed else {
    return 0.;
  };
  if geoscript::desugar::desugar_exits(&ctx, &mut program).is_err() {
    return 0.;
  }
  let start = Instant::now();
  let mut env = TypeEnv::new(&ctx);
  for stmt in &program.statements {
    if let TopLevelStatement::Statement(stmt) = stmt {
      infer_statement(&ctx, &mut env, stmt);
    }
  }
  start.elapsed().as_secs_f64() * 1000.
}

fn main() {
  let dir = std::env::args().nth(1).expect("usage: census <dir>");
  let mut files: Vec<_> = fs::read_dir(&dir)
    .unwrap()
    .map(|entry| entry.unwrap().path())
    .filter(|path| path.extension().is_some_and(|ext| ext == "geo"))
    .collect();
  files.sort();

  let list_warnings = std::env::args().any(|arg| arg == "--warnings");
  let (mut total, mut warnings) = (0, 0);
  let mut inference: Vec<(f64, &str)> = Vec::new();
  for file in &files {
    let name = file.file_stem().unwrap().to_str().unwrap();
    let tree = name.rsplit_once("__").unwrap().0;
    let src = fs::read_to_string(file).unwrap();
    let globals = fs::read_to_string(format!("{dir}/{tree}.globals")).unwrap_or_default();
    inference.push((core_inference_ms(&src, &globals), name));
    let result = AnalysisCtx::new().analyze(&src, true, &globals);
    for diagnostic in &result.diagnostics {
      let error = matches!(diagnostic.severity, DiagnosticSeverity::Error);
      if error {
        total += 1;
      } else {
        warnings += 1;
      }
      if !error && !list_warnings {
        continue;
      }
      let line = src
        .lines()
        .nth(diagnostic.start_line.saturating_sub(1) as usize)
        .unwrap_or("");
      println!(
        "{name}:{}:{}: {}{}\n    {}",
        diagnostic.start_line,
        diagnostic.start_col,
        if error { "" } else { "warning: " },
        diagnostic.message,
        line.trim()
      );
    }
  }
  println!("{warnings} warnings in {} sources", files.len());
  println!("{total} errors in {} sources", files.len());

  inference.sort_by(|a, b| b.0.total_cmp(&a.0));
  let sum: f64 = inference.iter().map(|(ms, _)| ms).sum();
  eprintln!("core inference: {sum:.1} ms total; slowest:");
  for (ms, name) in inference.iter().take(5) {
    eprintln!("  {ms:8.2} ms  {name}");
  }
}

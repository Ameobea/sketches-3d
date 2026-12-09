//! Prints the type inferred for each top-level binding of a Geoscript file.  Built with
//! `--features verify_types` it also runs the program unfolded and reports every value that
//! does not fit its inferred type.
//!
//!   cargo run -q -p geoscript [--features verify_types] --example infer -- file.geo

use geoscript::{
  ast::{Statement, TopLevelStatement},
  type_infer::{infer_statement, TypeEnv},
  EvalCtx,
};

fn main() {
  let path = std::env::args().nth(1).expect("usage: infer <file.geo>");
  let src = std::fs::read_to_string(path).unwrap();

  let ctx = EvalCtx::default();
  let mut program = geoscript::parse_program_src(&ctx, &src).unwrap();
  geoscript::desugar::desugar_exits(&ctx, &mut program).unwrap();
  let mut env = TypeEnv::new(&ctx);
  for stmt in &program.statements {
    let TopLevelStatement::Statement(stmt) = stmt else {
      continue;
    };
    infer_statement(&ctx, &mut env, stmt);
    if let Statement::Assignment { name, .. } = stmt {
      let ty = env.lookup(*name).and_then(|ty| ty.display_str());
      ctx.with_resolved_sym(*name, |name| {
        println!("{name}: {}", ty.as_deref().unwrap_or("?"))
      });
    }
  }

  #[cfg(feature = "verify_types")]
  {
    std::env::set_var("GEOSCRIPT_VERIFY_NO_FOLD", "1");
    match geoscript::parse_and_eval_program(src) {
      Ok(_) => eprintln!("evaluated"),
      Err(err) => eprintln!("evaluation failed: {err}"),
    }
  }
}

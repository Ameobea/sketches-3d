//! Formats every dumped corpus source (`scripts/geoscript-corpus-dump.ts`), checking that the
//! output is stable under a second pass:
//!
//!   cargo run -p geoscript_analysis --example fmt_corpus -- <dir> [<out-dir>]
//!
//! With `<out-dir>`, writes each formatted source there under its original name for diffing.

use std::{fs, time::Instant};

use geoscript_analysis::{format_source, DEFAULT_MAX_WIDTH};

fn try_format(src: &str) -> Result<String, String> {
  std::panic::catch_unwind(|| format_source(src, DEFAULT_MAX_WIDTH))
    .unwrap_or_else(|_| {
      Err(geoscript_analysis::FormatError {
        message: "panicked".into(),
        internal: true,
      })
    })
    .map_err(|e| e.message)
}

fn main() {
  let mut args = std::env::args().skip(1);
  let dir = args.next().expect("usage: fmt_corpus <dir> [<out-dir>]");
  let out_dir = args.next();
  if let Some(out) = &out_dir {
    fs::create_dir_all(out).unwrap();
  }
  let mut paths: Vec<_> = fs::read_dir(&dir)
    .unwrap()
    .map(|e| e.unwrap().path())
    .collect();
  paths.sort();
  let (mut ok, mut failed, mut unstable) = (0, 0, 0);
  let mut slowest = (0., String::new());
  for path in paths {
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    let src = fs::read_to_string(&path).unwrap();
    let t0 = Instant::now();
    let res = try_format(&src);
    let ms = t0.elapsed().as_secs_f64() * 1000.;
    if ms > slowest.0 {
      slowest = (ms, name.clone());
    }
    match res {
      Err(e) => {
        failed += 1;
        println!("FAIL {name}: {}", e.lines().next().unwrap_or(""));
      }
      Ok(out) => {
        match try_format(&out) {
          Ok(again) if again == out => ok += 1,
          Ok(_) => {
            unstable += 1;
            println!("UNSTABLE {name}");
          }
          Err(e) => {
            unstable += 1;
            println!("UNSTABLE {name}: {e}");
          }
        }
        if let Some(dir) = &out_dir {
          fs::write(format!("{dir}/{name}"), out).unwrap();
        }
      }
    }
  }
  println!(
    "{ok} ok, {failed} failed, {unstable} unstable; slowest {:.2}ms ({})",
    slowest.0, slowest.1
  );
}

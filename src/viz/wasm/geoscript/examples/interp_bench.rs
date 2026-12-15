//! Cold-run timing of Geoscript programs on fresh contexts: parse, optimize (incl. const
//! folding), and eval, reported separately as medians.
//!
//! `--dump` instead prints one run's output fingerprint (rendered meshes, textures, prints) for
//! A/B equivalence checks between builds.
//!
//!   cargo run -q --profile dev-opt -p geoscript --example interp_bench -- [-n N] [--min-ms M]
//! [--dump] file.geo...

use std::{
  alloc::{GlobalAlloc, Layout, System},
  hash::Hasher,
  sync::atomic::{AtomicUsize, Ordering::Relaxed},
  time::Instant,
};

use geoscript::{optimizer::optimize_ast, parse_program_maybe_with_prelude, EvalCtx};

struct PeakAlloc;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for PeakAlloc {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    let live = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
    PEAK.fetch_max(live, Relaxed);
    unsafe { System.alloc(layout) }
  }

  unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
    LIVE.fetch_sub(layout.size(), Relaxed);
    unsafe { System.dealloc(ptr, layout) }
  }

  unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    if new_size > layout.size() {
      let live = LIVE.fetch_add(new_size - layout.size(), Relaxed) + new_size - layout.size();
      PEAK.fetch_max(live, Relaxed);
    } else {
      LIVE.fetch_sub(layout.size() - new_size, Relaxed);
    }
    unsafe { System.realloc(ptr, layout, new_size) }
  }
}

#[global_allocator]
static ALLOC: PeakAlloc = PeakAlloc;

fn median(v: &mut [f64]) -> f64 {
  v.sort_by(|a, b| a.partial_cmp(b).unwrap());
  v[v.len() / 2]
}

fn main() {
  let mut args = std::env::args().skip(1).peekable();
  let (mut n, mut min_ms, mut dump) = (5usize, 0f64, false);
  let mut files = Vec::new();
  while let Some(a) = args.next() {
    match a.as_str() {
      "-n" => n = args.next().unwrap().parse().unwrap(),
      "--min-ms" => min_ms = args.next().unwrap().parse().unwrap(),
      "--dump" => dump = true,
      _ => files.push(a),
    }
  }

  for path in files {
    let src = std::fs::read_to_string(&path).unwrap();
    let name = std::path::Path::new(&path)
      .file_name()
      .unwrap()
      .to_string_lossy();
    let (mut parse, mut opt, mut eval) = (Vec::new(), Vec::new(), Vec::new());
    let mut peak_mb = 0f64;
    let t_all = Instant::now();
    let mut failed = None;
    for i in 0.. {
      if i >= n && t_all.elapsed().as_secs_f64() * 1e3 >= min_ms {
        break;
      }
      let base = LIVE.load(Relaxed);
      PEAK.store(base, Relaxed);
      let ctx = EvalCtx::default().set_log_fn(|_| {});
      let t0 = Instant::now();
      let mut ast = match parse_program_maybe_with_prelude(&ctx, src.clone(), true) {
        Ok(ast) => ast,
        Err(err) => {
          failed = Some(format!("parse: {err}"));
          break;
        }
      };
      let t1 = Instant::now();
      if let Err(err) = optimize_ast(&ctx, &mut ast) {
        failed = Some(format!("optimize: {err}"));
        break;
      }
      let t2 = Instant::now();
      if let Err(err) = geoscript::eval_program_with_ctx(&ctx, &ast) {
        failed = Some(format!("eval: {err}"));
        break;
      }
      let t3 = Instant::now();
      peak_mb = peak_mb.max((PEAK.load(Relaxed) - base) as f64 / (1 << 20) as f64);
      if dump {
        print_fingerprint(&name, &ctx);
        failed = Some(String::new());
        break;
      }
      parse.push((t1 - t0).as_secs_f64() * 1e3);
      opt.push((t2 - t1).as_secs_f64() * 1e3);
      eval.push((t3 - t2).as_secs_f64() * 1e3);
      drop(ast);
    }
    match failed {
      Some(err) if err.is_empty() => {}
      Some(err) => println!(
        "{name}\tFAIL\t{}",
        err.lines().map(str::trim).collect::<Vec<_>>().join(" | ")
      ),
      None => {
        let (p, o, e) = (median(&mut parse), median(&mut opt), median(&mut eval));
        println!(
          "{name}\t{:.2}\t{:.2}\t{:.2}\t{:.2}\t{}\t{peak_mb:.1}MB",
          p + o + e,
          p,
          o,
          e,
          eval.len()
        );
      }
    }
  }
}

fn print_fingerprint(name: &str, ctx: &EvalCtx) {
  for r in ctx.rendered_meshes.borrow().iter() {
    let m = &r.mesh;
    let mut sum = [0f64; 3];
    let mut h = fxhash::FxHasher::default();
    for v in m.mesh.vertices.values() {
      let p = m.transform.transform_point(&v.position.into());
      for i in 0..3 {
        sum[i] += p[i] as f64;
        h.write_u32(p[i].to_bits());
      }
    }
    let mut attrs: Vec<_> = m.mesh.vertex_channels.keys().collect();
    attrs.sort();
    println!(
      "{name}\tmesh\t{}\t{}\t{:.3}\t{:.3}\t{:.3}\t{attrs:?}\t{}\t{:016x}",
      m.mesh.vertices.len(),
      m.mesh.faces.len(),
      sum[0],
      sum[1],
      sum[2],
      m.mesh.shading_normals.len(),
      h.finish()
    );
  }
  for t in ctx.rendered_textures.borrow().iter() {
    let px = t.texture.as_interleaved();
    let sum: f64 = px.iter().map(|&v| v as f64).sum();
    println!(
      "{name}\ttex\t{}\t{}x{}x{}\t{sum:.4}",
      t.name, t.texture.width, t.texture.height, t.texture.channels
    );
  }
  for p in ctx.prints.borrow().iter() {
    println!("{name}\tprint\t{p}");
  }
}

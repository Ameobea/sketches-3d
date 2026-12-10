//! Last-use analysis for a resolved closure body: the final read of each frame slot on every
//! path becomes `VarRes::Move`, so evaluation takes the value out of the frame instead of
//! cloning it. Values are then freed as soon as they're dead, and an `Rc` handed onward from
//! its last use can arrive uniquely held, letting the receiver update it in place.
//!
//! Frames contain no loops (iteration always goes through callables, each invocation getting a
//! fresh frame), so a single backward walk in reverse evaluation order is exact: branches are
//! analyzed from a copy of the live-out set and joined by union. Slots captured by a closure
//! literal are never moved, keeping a capture-time snapshot and the frame in agreement for
//! consumers that inline literals back into the frame (the texel vectorizer).

use crate::ast::{CaptureFrom, Expr, FunctionCallTarget, MapLiteralEntry, Statement, VarRes};

#[derive(Clone)]
struct Slots(Vec<u64>);

impl Slots {
  fn new(n: usize) -> Self {
    Slots(vec![0; n.div_ceil(64)])
  }

  fn has(&self, s: u16) -> bool {
    self.0[s as usize / 64] >> (s % 64) & 1 != 0
  }

  fn set(&mut self, s: u16, on: bool) {
    let (w, b) = (s as usize / 64, 1u64 << (s % 64));
    if on {
      self.0[w] |= b;
    } else {
      self.0[w] &= !b;
    }
  }

  fn union(&mut self, other: &Slots) {
    for (a, b) in self.0.iter_mut().zip(&other.0) {
      *a |= b;
    }
  }
}

pub(crate) fn mark_last_uses(body: &mut [Statement], n_slots: u16) {
  let mut pinned = Slots::new(n_slots as usize);
  for stmt in body.iter() {
    stmt_exprs(stmt, &mut |e| pin_captured(e, &mut pinned));
  }
  let mut live = Slots::new(n_slots as usize);
  let w = Walker { pinned };
  w.stmts(body, &mut live);
}

fn stmt_exprs(stmt: &Statement, cb: &mut impl FnMut(&Expr)) {
  match stmt {
    Statement::Expr(e) | Statement::Assignment { expr: e, .. } => cb(e),
    Statement::DestructureAssignment { rhs, .. } => cb(rhs),
    Statement::Return { .. } | Statement::Break { .. } => {}
  }
}

/// Visits this frame's closure literals (not their bodies, which address their own frames).
fn pin_captured(expr: &Expr, pinned: &mut Slots) {
  match expr {
    Expr::Closure { resolved, .. } => {
      for (_, from) in resolved.iter().flat_map(|r| &r.captures) {
        if let CaptureFrom::Local(s) = from {
          pinned.set(*s, true);
        }
      }
    }
    Expr::Block { statements, .. } => {
      for s in statements {
        stmt_exprs(s, &mut |e| pin_captured(e, pinned));
      }
    }
    Expr::Ident { .. } | Expr::Literal { .. } => {}
    Expr::BinOp { lhs, rhs, .. } => {
      pin_captured(lhs, pinned);
      pin_captured(rhs, pinned);
    }
    Expr::PrefixOp { expr, .. } | Expr::StaticFieldAccess { lhs: expr, .. } => {
      pin_captured(expr, pinned)
    }
    Expr::Range { start, end, .. } => {
      pin_captured(start, pinned);
      end.iter().for_each(|e| pin_captured(e, pinned));
    }
    Expr::FieldAccess {
      lhs, field, field2, ..
    } => {
      pin_captured(lhs, pinned);
      pin_captured(field, pinned);
      field2.iter().for_each(|e| pin_captured(e, pinned));
    }
    Expr::Call { call, .. } => {
      call
        .args
        .iter()
        .chain(call.kwargs.values())
        .for_each(|e| pin_captured(e, pinned));
    }
    Expr::ArrayLiteral { elements, .. } => {
      elements.iter().for_each(|e| pin_captured(&e.expr, pinned));
    }
    Expr::MapLiteral { entries, .. } => {
      for entry in entries {
        match entry {
          MapLiteralEntry::KeyValue { value, .. } => pin_captured(value, pinned),
          MapLiteralEntry::Computed { key, value } => {
            pin_captured(key, pinned);
            pin_captured(value, pinned);
          }
          MapLiteralEntry::Splat { expr } => pin_captured(expr, pinned),
        }
      }
    }
    Expr::Conditional {
      cond,
      then,
      else_if_exprs,
      else_expr,
      ..
    } => {
      pin_captured(cond, pinned);
      pin_captured(then, pinned);
      for (c, b) in else_if_exprs {
        pin_captured(c, pinned);
        pin_captured(b, pinned);
      }
      else_expr.iter().for_each(|e| pin_captured(e, pinned));
    }
  }
}

struct Walker {
  pinned: Slots,
}

impl Walker {
  fn stmts(&self, stmts: &mut [Statement], live: &mut Slots) {
    for stmt in stmts.iter_mut().rev() {
      match stmt {
        Statement::Expr(e) => self.expr(e, live),
        Statement::Assignment { expr, slot, .. } => {
          if let Some(s) = slot {
            live.set(*s, false);
          }
          self.expr(expr, live);
        }
        Statement::DestructureAssignment { rhs, slots, .. } => {
          for s in slots.iter().flat_map(|s| s.iter()) {
            live.set(*s, false);
          }
          self.expr(rhs, live);
        }
        Statement::Return { .. } | Statement::Break { .. } => {
          unreachable!("exits are desugared before resolution")
        }
      }
    }
  }

  /// `e` is evaluated only on some paths: its uses join the live set rather than replace it.
  fn maybe(&self, e: &mut Expr, live: &mut Slots) {
    let mut branch = live.clone();
    self.expr(e, &mut branch);
    live.union(&branch);
  }

  fn expr(&self, expr: &mut Expr, live: &mut Slots) {
    match expr {
      Expr::Ident { res, .. } => {
        if let VarRes::Local(s) | VarRes::Move(s) = *res {
          *res = if live.has(s) || self.pinned.has(s) {
            VarRes::Local(s)
          } else {
            VarRes::Move(s)
          };
          live.set(s, true);
        }
      }
      Expr::Literal { .. } => {}
      Expr::BinOp { op, lhs, rhs, .. } => {
        use crate::ast::BinOp;
        if matches!(op, BinOp::And | BinOp::Or | BinOp::Nullish) {
          self.maybe(rhs, live);
        } else {
          self.expr(rhs, live);
        }
        self.expr(lhs, live);
      }
      Expr::PrefixOp { expr, .. } | Expr::StaticFieldAccess { lhs: expr, .. } => {
        self.expr(expr, live)
      }
      Expr::Range { start, end, .. } => {
        if let Some(end) = end {
          self.expr(end, live);
        }
        self.expr(start, live);
      }
      Expr::FieldAccess {
        lhs, field, field2, ..
      } => {
        if let Some(f2) = field2 {
          self.expr(f2, live);
        }
        self.expr(field, live);
        self.expr(lhs, live);
      }
      Expr::Call { call, .. } => {
        // the target is read after the args; it's always cloned
        if let (FunctionCallTarget::Name(_), VarRes::Local(s)) = (&call.target, call.target_res) {
          live.set(s, true);
        }
        let mut kwargs: Vec<&mut Expr> = call.kwargs.values_mut().collect();
        for v in kwargs.iter_mut().rev() {
          self.expr(v, live);
        }
        for a in call.args.iter_mut().rev() {
          self.expr(a, live);
        }
      }
      Expr::Closure { resolved, .. } => {
        for (_, from) in resolved.iter().flat_map(|r| &r.captures) {
          if let CaptureFrom::Local(s) = from {
            live.set(*s, true);
          }
        }
      }
      Expr::ArrayLiteral { elements, .. } => {
        for e in elements.iter_mut().rev() {
          self.expr(&mut e.expr, live);
        }
      }
      Expr::MapLiteral { entries, .. } => {
        for entry in entries.iter_mut().rev() {
          match entry {
            MapLiteralEntry::KeyValue { value, .. } => self.expr(value, live),
            MapLiteralEntry::Computed { key, value } => {
              self.expr(value, live);
              self.expr(key, live);
            }
            MapLiteralEntry::Splat { expr } => self.expr(expr, live),
          }
        }
      }
      Expr::Conditional {
        cond,
        then,
        else_if_exprs,
        else_expr,
        ..
      } => {
        // `rest`: live-in of everything after `cond` evaluates false
        let mut rest = live.clone();
        if let Some(e) = else_expr {
          self.expr(e, &mut rest);
        }
        for (c, body) in else_if_exprs.iter_mut().rev() {
          let mut taken = live.clone();
          self.expr(body, &mut taken);
          rest.union(&taken);
          self.expr(c, &mut rest);
        }
        let mut taken = live.clone();
        self.expr(then, &mut taken);
        rest.union(&taken);
        self.expr(cond, &mut rest);
        *live = rest;
      }
      Expr::Block { statements, .. } => self.stmts(statements, live),
    }
  }
}

#[cfg(test)]
mod tests {
  use crate::{parse_and_eval_program, Value, MESH_DATA_TAKES};

  fn globals(src: &str, names: &[&str]) -> Vec<String> {
    let ctx = parse_and_eval_program(src).unwrap();
    names
      .iter()
      .map(|n| match ctx.get_global(n).unwrap() {
        Value::Sequence(seq) => format!("{:?}", crate::seq_as_eager(&*seq).unwrap().inner),
        v => format!("{v:?}"),
      })
      .collect()
  }

  #[test]
  fn last_use_moves_preserve_semantics() {
    let src = r#"
twice = |x| { y = x + 1; z = x * 2; y + z }
branchy = |a, b| if a > 0 { a + b } else if a < -5 { b - a } else { b }
alias = |m| { s = m; t = m; [s, t] | len }
short = |v, w| v && (w || v)
capt = |x| { inc = |y| y + x; r = inc(1); x + r }
blocky = |x| { q = { t = x; t * 3 }; q + x }
rebind = |x| { x = x + 1; x = x * 2; x }
same_arg = |x| [x, x, x] | reduce(add)
nullish = |x, y| x ?? y ?? 9
fold_acc = 0..5 | fold([], |acc, i| [*acc, i * 2])
r = [twice(3), branchy(1, 2), branchy(-9, 2), branchy(-1, 2), alias(vec3(1)), capt(4), blocky(2), rebind(3), same_arg(5), nullish(nil, nil)]
s = [short(true, false), short(false, true)]
"#;
    assert_eq!(
      globals(src, &["r", "s", "fold_acc"]),
      [
        "[Int(10), Int(3), Int(11), Int(2), Int(2), Int(9), Int(8), Int(8), Int(15), Int(9)]",
        "[Bool(true), Bool(false)]",
        "[Int(0), Int(2), Int(4), Int(6), Int(8)]",
      ]
    );
  }

  /// A mesh threaded through a fold is edited in place once nothing else holds it, while the
  /// top-level source it started from is left intact.
  #[test]
  fn uniquely_held_mesh_is_edited_in_place() {
    MESH_DATA_TAKES.set(0);
    let src = r#"
base = box(1)
out = 0..4 | fold(base, |m, i| m | set_attr("w", |p| p.x * i) | compute_normals(smooth_angle=30))
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let n_verts = |name: &str| match ctx.get_global(name).unwrap() {
      Value::Mesh(m) => m.mesh.vertices.len(),
      v => panic!("{v:?}"),
    };
    assert_eq!(n_verts("base"), 8);
    assert!(n_verts("out") >= 8);
    // every edit but the first (whose input `base` is still bound) takes its input
    assert_eq!(MESH_DATA_TAKES.get(), 7);
  }
}

#[cfg(test)]
mod consume_tests {
  use crate::{parse_and_eval_program, Value};

  /// In-place edits only ever touch uniquely-held inputs: every shared source here keeps its
  /// value while the loops that consume their own accumulators produce the right results.
  #[test]
  fn shared_inputs_survive_in_place_edits() {
    let src = r#"
base = [1, 2]
a = base | append(3)
b = 0..3 | fold(base, |acc, i| acc | append(i))
m0 = {xs: [1], n: 0}
m1 = 0..3 | fold(m0, |m, i| update_in(["xs"], |xs| xs | append(i), m))
s0 = "ab"
s1 = 0..3 | fold(s0, |s, i| s + "c")
mesh0 = box(1)
mesh1 = 0..3 | fold(mesh0, |acc, i| acc + (box(1) | translate(i * 3, 0, 0)))
t0 = texture(4, 4, |uv| uv.x)
t1 = 0..3 | fold(t0, |t, i| t | sin | abs)
canvas = texture(8, 8, |uv| 0.)
c1 = 0..2 | fold(canvas, |acc, i| blit(texture(2, 2, |uv| 1.), acc))
r = [len(base), len(a), len(b), len(m0.xs), len(m1.xs), s0, s1, len(mesh0 | verts), len(mesh1 | verts)]
"#;
    let ctx = parse_and_eval_program(src).unwrap();
    let Value::Sequence(r) = ctx.get_global("r").unwrap() else {
      panic!()
    };
    assert_eq!(
      format!("{:?}", crate::seq_as_eager(&*r).unwrap().inner),
      "[Int(2), Int(3), Int(5), Int(1), Int(4), String(ab), String(abccc), Int(8), Int(32)]"
    );
    let sum = |name: &str| match ctx.get_global(name).unwrap() {
      Value::Texture(t) => t.as_interleaved().iter().sum::<f32>(),
      v => panic!("{v:?}"),
    };
    assert!((sum("t0") - 16. * 0.5).abs() < 1e-4);
    assert!(sum("t1") < sum("t0"));
    assert_eq!(sum("canvas"), 0.);
    assert!(sum("c1") > 0.);
  }
}

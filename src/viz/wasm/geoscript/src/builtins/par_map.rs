//! `par_map`: an eager `map` whose items may run on other interpreter instances. Whatever it
//! returns has to be the same wherever each item ran, so an item is held to a contract a plain
//! `map` callback isn't: no ambient rng, no side effects, and a result that survives
//! `transfer`, whose round trip every result goes through.

use std::{rc::Rc, sync::OnceLock};

use mesh::transfer::{Reader, Writer};

use crate::{
  builtins::fn_defs::fn_sigs,
  is_rng_builtin_name, is_side_effectful_builtin,
  materials::Material,
  seq::EagerSeq,
  transfer::{self, NotTransferable},
  Callable, ErrorStack, EvalCtx, Sequence, Value, EMPTY_KWARGS,
};

const RNG: u8 = 1;
const EFFECT: u8 = 2;

/// Per builtin entry: what keeps it out of an item, if anything.
pub(crate) fn bans() -> &'static [u8] {
  static BANS: OnceLock<Vec<u8>> = OnceLock::new();
  BANS.get_or_init(|| {
    let ban = |name: &str| match name {
      _ if is_rng_builtin_name(name) => RNG,
      // `compute_uvs` only has an effect through `name=`, which a peer can't see to refuse.
      "print" | "assert" | "call" | "compute_uvs" => 0,
      _ if is_side_effectful_builtin(name) => EFFECT,
      _ => 0,
    };
    fn_sigs()
      .entries
      .iter()
      .map(|(name, _)| ban(name))
      .collect()
  })
}

#[cold]
pub(crate) fn banned(fn_entry_ix: usize) -> ErrorStack {
  let name = fn_sigs().entries[fn_entry_ix].0;
  ErrorStack::new(if bans()[fn_entry_ix] == RNG {
    format!(
      "`{name}` draws from the shared random stream, which a `par_map` item can't: items run on \
       separate instances in no fixed order.  Use `s{name}` with a seed derived from the item."
    )
  } else {
    format!(
      "`{name}` has side effects and can't be called inside a `par_map` item; return the value \
       and use it outside."
    )
  })
}

/// One region at a time per instance: an item that calls `par_map` runs it inline.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(module = "src/geoscript/parRegion")]
extern "C" {
  /// `ends[i]` is where item `i` stops in `items`. False when no other instance can help.
  /// `deps` are dep bits the items are known to need or the run has already used.
  fn par_region_open(head: &[u8], items: &[u8], ends: &[u32], deps: u32) -> bool;
  /// The next unclaimed index, or `u32::MAX`.
  fn par_region_claim() -> u32;
  /// Marks an item this instance claimed as finished; a failed one ends claiming for everyone.
  fn par_region_done(failed: bool);
  /// Gives an item this instance claimed to another, which can load a dep it is missing where
  /// this one, blocked here, can't. False if no other instance takes it.
  fn par_region_hand_back(ix: u32) -> bool;
  /// Blocks until every claimed item is finished. Returns the dep bits other instances used.
  fn par_region_wait() -> u32;
  /// Empty for an item no other instance finished.
  fn par_region_result(ix: u32) -> Vec<u8>;
  fn par_region_close();
}

struct InItem<'a> {
  ctx: &'a EvalCtx,
  /// The buffer this item's own replaced, when its prints are held back.
  outer: Option<Option<Vec<String>>>,
}

impl<'a> InItem<'a> {
  /// With `hold`, the item's prints are kept for the caller to emit in item order.
  fn enter(ctx: &'a EvalCtx, hold: bool) -> Self {
    ctx.par_items.set(ctx.par_items.get() + 1);
    let outer = hold.then(|| ctx.par_prints.replace(Some(Vec::new())));
    InItem { ctx, outer }
  }

  fn take_prints(&self) -> Vec<String> {
    self.ctx.par_prints.take().unwrap_or_default()
  }
}

impl Drop for InItem<'_> {
  fn drop(&mut self) {
    self.ctx.par_items.set(self.ctx.par_items.get() - 1);
    if let Some(outer) = self.outer.take() {
      *self.ctx.par_prints.borrow_mut() = outer;
    }
  }
}

fn run_item(ctx: &EvalCtx, cb: &Rc<Callable>, item: Value, ix: usize) -> Result<Value, ErrorStack> {
  ctx
    .invoke_callable_owned(cb, &mut [item, Value::Int(ix as i64)], EMPTY_KWARGS)
    .map_err(|err| err.wrap(format!("Error in `par_map` item {ix}")))
}

/// What every instance's copy of an item's result is made from, so that which one ran it can't
/// be observed.
fn normalise(ctx: &EvalCtx, val: &Value, ix: usize) -> Result<Vec<u8>, ErrorStack> {
  transfer::encode(ctx, val).map_err(|NotTransferable(why)| {
    ErrorStack::new(format!(
      "`par_map` item {ix} returned a value that can't cross instances: {why}"
    ))
  })
}

/// The head, and the dep bits its builtins are certain to need.
fn encode_head(ctx: &EvalCtx, cb: &Rc<Callable>) -> transfer::Res<(Vec<u8>, u32)> {
  let mut e = transfer::Enc::new(ctx);
  let (sharp, curve) = ctx.thresholds.get();
  e.w.pod([sharp, curve]);
  let mut names: Vec<_> = ctx.materials.keys().collect();
  names.sort_unstable();
  e.list(names.into_iter(), |e, name| {
    e.w.str(name);
    Ok(())
  })?;
  e.opt(ctx.default_material.borrow().as_ref(), |e, mat| {
    e.material(mat)
  })?;
  e.callable(cb)?;
  Ok((e.w.0, e.deps))
}

/// Readies a peer instance for a region's items.
pub fn peer_open(ctx: &mut EvalCtx, head: &[u8]) -> Rc<Callable> {
  // a peer never parses a program, which is what normally fills the operator tables
  crate::ast::maybe_init_op_def_shorthands();
  let (thresholds, names): ([f32; 2], Vec<String>) = {
    let mut d = transfer::Dec::new(ctx, head);
    (d.r.pod(), d.list(|d| d.r.str()))
  };
  ctx.thresholds.set((thresholds[0], thresholds[1]));
  *ctx.current_module.borrow_mut() = None;
  ctx.materials = names
    .into_iter()
    .map(|name| (name.clone(), Rc::new(Material::external(name))))
    .collect();
  let mut d = transfer::Dec::new(ctx, head);
  d.r.pod::<[f32; 2]>();
  d.list::<_, Vec<_>>(|d| d.r.str());
  *ctx.default_material.borrow_mut() = d.opt(|d| d.material());
  d.callable()
}

const OK: u8 = 0;
const FAILED: u8 = 1;

/// Runs one item on a peer: a status byte, then its prints and value or its error.
pub fn peer_item(ctx: &EvalCtx, cb: &Rc<Callable>, item: &[u8], ix: usize) -> Vec<u8> {
  let scope = InItem::enter(ctx, true);
  let out =
    run_item(ctx, cb, transfer::decode(ctx, item), ix).and_then(|val| normalise(ctx, &val, ix));
  let mut w = Writer::default();
  match out {
    Ok(val) => {
      w.pod(OK);
      let prints = scope.take_prints();
      w.count(prints.len());
      prints.iter().for_each(|p| w.str(p));
      w.0.extend_from_slice(&val);
    }
    Err(err) => {
      w.pod(FAILED);
      w.str(&err.to_string());
    }
  }
  w.0
}

type ItemResult = Result<(Vec<String>, Value), ErrorStack>;

fn read_result(ctx: &EvalCtx, bytes: &[u8]) -> ItemResult {
  let mut r = Reader(bytes);
  if r.pod::<u8>() == FAILED {
    return Err(ErrorStack::new(r.str()));
  }
  let prints = (0..r.count()).map(|_| r.str()).collect();
  Ok((prints, transfer::decode(ctx, r.0)))
}

#[cfg(target_arch = "wasm32")]
fn run_region(
  ctx: &EvalCtx,
  cb: &Rc<Callable>,
  (head, deps): &(Vec<u8>, u32),
  items: &[Value],
) -> Option<Result<Vec<Value>, ErrorStack>> {
  let mut blob = Vec::new();
  let mut ends = Vec::with_capacity(items.len());
  for item in items {
    blob.extend_from_slice(&transfer::encode(ctx, item).ok()?);
    ends.push(blob.len() as u32);
  }
  if !par_region_open(head, &blob, &ends, *deps | crate::get_async_dep_bits()) {
    return None;
  }
  drop(blob);

  let mut mine: Vec<Option<ItemResult>> = items.iter().map(|_| None).collect();
  loop {
    let ix = par_region_claim() as usize;
    if ix >= items.len() {
      break;
    }
    let scope = InItem::enter(ctx, true);
    let res = run_item(ctx, cb, items[ix].clone(), ix).and_then(|val| {
      let bytes = normalise(ctx, &val, ix)?;
      Ok((scope.take_prints(), transfer::decode(ctx, &bytes)))
    });
    let missing_dep =
      matches!(&res, Err(err) if err.to_string().contains(crate::UNINITIALIZED_MODULE));
    if missing_dep && par_region_hand_back(ix as u32) {
      break;
    }
    par_region_done(res.is_err());
    mine[ix] = Some(res);
  }
  crate::or_async_dep_bit(par_region_wait());

  // Claims go out in index order, so the first unfinished item ends the claimed prefix, and
  // the lowest failure in it is the one a serial run would have hit.
  let mut out = Vec::with_capacity(items.len());
  let mut res = Ok(());
  for (ix, mine) in mine.into_iter().enumerate() {
    let item = match mine {
      Some(item) => item,
      None => match &par_region_result(ix as u32)[..] {
        [] => break,
        bytes => read_result(ctx, bytes),
      },
    };
    match item {
      Ok((prints, val)) => {
        prints
          .into_iter()
          .for_each(|p| ctx.push_print(ctx.adopt_warning(p)));
        out.push(val);
      }
      Err(err) => {
        res = Err(err);
        break;
      }
    }
  }
  par_region_close();
  Some(res.map(|()| out))
}

#[cfg(not(target_arch = "wasm32"))]
fn run_region(
  _: &EvalCtx,
  _: &Rc<Callable>,
  _: &(Vec<u8>, u32),
  _: &[Value],
) -> Option<Result<Vec<Value>, ErrorStack>> {
  None
}

pub(crate) fn par_map_impl(
  ctx: &EvalCtx,
  cb: &Rc<Callable>,
  seq: Rc<dyn Sequence>,
) -> Result<Value, ErrorStack> {
  let items: Vec<Value> = seq.consume(ctx).collect::<Result<_, _>>()?;
  let head = encode_head(ctx, cb);
  if let Err(NotTransferable(why)) = &head {
    (ctx.log_fn)(&format!(
      "`par_map` is running serially, since its function can't cross instances: {why}"
    ));
  }
  let region = match &head {
    Ok(head) if items.len() > 1 && ctx.par_items.get() == 0 => run_region(ctx, cb, head, &items),
    _ => None,
  };
  let out = match region {
    Some(out) => out?,
    None => {
      let _scope = InItem::enter(ctx, false);
      items
        .into_iter()
        .enumerate()
        .map(|(ix, item)| {
          let val = run_item(ctx, cb, item, ix)?;
          match &head {
            Ok(_) => Ok(transfer::decode(ctx, &normalise(ctx, &val, ix)?)),
            Err(_) => Ok(val),
          }
        })
        .collect::<Result<Vec<_>, _>>()?
    }
  };
  Ok(Value::Sequence(Rc::new(EagerSeq::new(out))))
}

#[cfg(test)]
mod tests {
  use crate::{parse_and_eval_program, transfer::encode};

  #[test]
  fn matches_a_collected_map() {
    let ctx = parse_and_eval_program(
      r#"
k = 2
mk = |i, ix| box(i + 1) | trans(i * k, ix, 0) | extrude(v3(0, srandf(i), 0))
a = 0..4 | par_map(mk)
b = 0..4 -> mk | collect
nested = 0..3 | par_map(|i| { print(i); 0..i | par_map(|j| j * i) | fold(0, add) })
lazy_capture = 0..3 -> |i| i * 2
fallback = 0..3 | par_map(|i| lazy_capture | reduce(add) | add(i))
after = randf()
want_fallback = [6, 7, 8]
want_nested = [0, 0, 2]
"#,
    )
    .unwrap();
    let bytes = |name: &str| encode(&ctx, &ctx.get_global(name).unwrap()).unwrap();
    assert_eq!(bytes("a"), bytes("b"));
    assert_eq!(bytes("fallback"), bytes("want_fallback"));
    assert_eq!(bytes("nested"), bytes("want_nested"));
    assert_eq!(ctx.par_items.get(), 0);
  }

  #[test]
  fn a_peer_instance_produces_the_owners_results() {
    let ctx = parse_and_eval_program(
      r#"
k = 3
f = |i, ix| { print("item", i); box(i + k) | trans(ix, srandf(i), 0) }
want = 0..3 | par_map(f)
bad = |i| assert(i < 1, "too big")
"#,
    )
    .unwrap();
    let cb = |name: &str| match ctx.get_global(name).unwrap() {
      crate::Value::Callable(cb) => cb,
      _ => unreachable!(),
    };
    let mut peer = crate::EvalCtx::default();
    let on_peer = super::peer_open(&mut peer, &super::encode_head(&ctx, &cb("f")).unwrap().0);
    let got: Vec<_> = (0..3)
      .map(|i| {
        let item = encode(&ctx, &crate::Value::Int(i)).unwrap();
        let (prints, val) =
          super::read_result(&ctx, &super::peer_item(&peer, &on_peer, &item, i as usize)).unwrap();
        assert_eq!(prints.len(), 1);
        val
      })
      .collect();
    let got = crate::Value::Sequence(std::rc::Rc::new(crate::seq::EagerSeq::new(got)));
    assert_eq!(
      encode(&ctx, &got).unwrap(),
      encode(&ctx, &ctx.get_global("want").unwrap()).unwrap()
    );

    let on_peer = super::peer_open(&mut peer, &super::encode_head(&ctx, &cb("bad")).unwrap().0);
    let item = encode(&ctx, &crate::Value::Int(2)).unwrap();
    let err = super::read_result(&ctx, &super::peer_item(&peer, &on_peer, &item, 1))
      .err()
      .unwrap();
    assert!(err.to_string().contains("too big"), "{err}");
    assert_eq!(peer.par_items.get(), 0);

    let ctx = parse_and_eval_program(
      "tidy = |m| m | simplify\nf = |i| box(i) | tidy\ng = |i| compute_uvs(box(i))\n",
    )
    .unwrap();
    let deps = |name: &str| match ctx.get_global(name).unwrap() {
      crate::Value::Callable(cb) => super::encode_head(&ctx, &cb).unwrap().1,
      _ => unreachable!(),
    };
    assert_eq!(deps("f"), crate::DEP_BIT_MESHOPT);
    assert_eq!(deps("g"), 0);
  }

  #[test]
  fn the_operator_is_par_map() {
    let ctx = parse_and_eval_program(
      "par_map = 3\na = 0..5 ->> |i| i * i\nb = (0..5 ->> (|i| i + 1) -> |i| i * 2) | \
       reduce(add)\nwant = [0, 1, 4, 9, 16]\n",
    )
    .unwrap();
    let bytes = |name: &str| encode(&ctx, &ctx.get_global(name).unwrap()).unwrap();
    assert_eq!(bytes("a"), bytes("want"));
    assert_eq!(format!("{:?}", ctx.get_global("b").unwrap()), "Int(30)");
    assert!(parse_and_eval_program("a = 0..3 ->> |i| randf()\n").is_err());
  }

  #[test]
  fn items_are_held_to_the_contract() {
    for (body, want) in [
      ("randf() * i", "srandf"),
      ("{ box(1) | render; i }", "side effects"),
      ("0..i -> |j| j", "can't cross instances"),
      ("[1, 2] -> (|j| randi(0, j))  | collect", "srandi"),
    ] {
      let err = parse_and_eval_program(format!("out = 0..3 | par_map(|i| {body})\n"))
        .err()
        .unwrap_or_else(|| panic!("`{body}` should be refused"))
        .to_string();
      assert!(err.contains(want), "{body}: {err}");
    }
  }
}

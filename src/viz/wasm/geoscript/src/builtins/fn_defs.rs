//! Builtin function definitions.  They are written per module in `defs/` and flattened here,
//! entirely at compile time, into the tables the interpreter reads.

use fxhash::FxHashMap;
use nanoserde::SerJson;

use super::defs;
use crate::{ArgRef, ArgType, ErrorStack, EvalCtx, Sym, Value};

#[derive(Clone, Copy)]
pub enum DefaultValue {
  Required,
  Optional(fn() -> Value),
}

#[derive(SerJson)]
pub enum SerializableDefaultValue {
  Required,
  Optional(String),
}

/// An argument's type expression (see `type_expr.rs`) and the runtime tags it admits, which is
/// all that overload dispatch looks at.
#[derive(Clone, Copy)]
pub struct ArgTy {
  pub src: &'static str,
  pub mask: u32,
}

const fn trim(s: &[u8], mut start: usize, mut end: usize) -> (usize, usize) {
  while start < end && s[start] == b' ' {
    start += 1;
  }
  while end > start && s[end - 1] == b' ' {
    end -= 1;
  }
  (start, end)
}

const fn name_mask(s: &[u8], start: usize, end: usize) -> u32 {
  const NAMES: [(&str, ArgType); 20] = [
    ("int", ArgType::Int),
    ("float", ArgType::Float),
    ("num", ArgType::Numeric),
    ("vec2", ArgType::Vec2),
    ("vec3", ArgType::Vec3),
    ("vec4", ArgType::Vec4),
    ("mesh", ArgType::Mesh),
    ("light", ArgType::Light),
    ("fn", ArgType::Callable),
    ("seq", ArgType::Sequence),
    ("map", ArgType::Map),
    ("bool", ArgType::Bool),
    ("str", ArgType::String),
    ("material", ArgType::Material),
    ("mat4", ArgType::Mat4),
    ("texture", ArgType::Texture),
    ("path", ArgType::Path),
    ("sampler", ArgType::Sampler),
    ("sdf2d", ArgType::Sdf2d),
    ("nil", ArgType::Nil),
  ];
  let mut ix = 0;
  while ix < NAMES.len() {
    let name = NAMES[ix].0.as_bytes();
    let mut matches = name.len() == end - start;
    let mut c = 0;
    while matches && c < name.len() {
      matches = name[c] == s[start + c];
      c += 1;
    }
    if matches {
      return NAMES[ix].1.as_bitflags();
    }
    ix += 1;
  }
  // `any`, or a type variable without an inline bound
  ArgType::Any.as_bitflags()
}

/// Runtime tags of the type in `s[start..end]`.  A type variable that is a whole argument type
/// has to carry its bound inline (`T: mesh | path`) or it admits everything.
const fn type_mask(s: &[u8], start: usize, end: usize) -> u32 {
  let (start, end) = trim(s, start, end);
  assert!(start < end, "empty type");
  if s[start] == b'|' {
    return ArgType::Callable.as_bitflags();
  }
  let (mut i, mut depth) = (start, 0);
  while i < end {
    match s[i] {
      b'<' => depth += 1,
      b'>' => depth -= 1,
      b':' if depth == 0 => return type_mask(s, i + 1, end),
      _ => {}
    }
    i += 1;
  }
  let (mut mask, mut member, mut i) = (0, start, start);
  while i <= end {
    if i == end || (s[i] == b'|' && depth == 0) {
      let (from, to) = trim(s, member, i);
      assert!(from < to, "empty union member");
      mask |= if s[from] == b'<' {
        type_mask(s, from + 1, to - 1)
      } else {
        let mut name_end = from;
        while name_end < to && s[name_end] != b'<' {
          name_end += 1;
        }
        name_mask(s, from, name_end)
      };
      member = i + 1;
    } else if s[i] == b'<' {
      depth += 1;
    } else if s[i] == b'>' {
      depth -= 1;
    }
    i += 1;
  }
  mask
}

pub const fn arg_ty(src: &'static str) -> ArgTy {
  let s = src.as_bytes();
  ArgTy {
    src,
    mask: type_mask(s, 0, s.len()),
  }
}

#[derive(Clone, Copy)]
pub struct ArgDef {
  pub name: &'static str,
  /// The name's index in [`arg_names`], which the symbol interner is seeded with.
  pub interned_name: Sym,
  pub ty: ArgTy,
  pub default_value: DefaultValue,
  pub description: &'static str,
  /// For a callback argument: what each parameter the callback is passed means, in order.
  pub callback: &'static [&'static str],
}

impl std::fmt::Debug for ArgDef {
  fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
    write!(f, "ArgDef({}: {})", self.name, self.ty.src)
  }
}

#[derive(SerJson)]
pub struct SerializableArgDef {
  pub name: &'static str,
  pub ty: String,
  /// For a documented callback: (name, type, meaning) of each parameter it is called with.
  pub callback: Vec<(String, String, &'static str)>,
  pub valid_types: Vec<ArgType>,
  pub default_value: SerializableDefaultValue,
  pub description: &'static str,
}

impl SerializableArgDef {
  fn new(arg_def: &ArgDef, ty: String) -> Self {
    Self {
      name: arg_def.name,
      ty,
      callback: match arg_def.callback {
        [] => Vec::new(),
        _ => arg_def
          .callback_params()
          .into_iter()
          .map(|(name, ty, doc)| (name.unwrap_or_default(), ty, doc))
          .collect(),
      },
      valid_types: ArgType::list_from_bitflags(arg_def.ty.mask),
      default_value: match arg_def.default_value {
        DefaultValue::Required => SerializableDefaultValue::Required,
        DefaultValue::Optional(get_default) => {
          SerializableDefaultValue::Optional(format!("{:?}", get_default()))
        }
      },
      description: arg_def.description,
    }
  }
}

#[derive(Clone, Copy, SerJson)]
pub struct FnExample {
  pub composition_id: usize,
}

/// `args` is the caller's to give up: an impl may take a uniquely-held value out of it.
pub type BuiltinFnImpl = fn(
  def_ix: usize,
  arg_refs: &[ArgRef],
  args: &mut [Value],
  kwargs: &FxHashMap<Sym, Value>,
  ctx: &EvalCtx,
) -> Result<Value, ErrorStack>;

fn unimplemented(
  _: usize,
  _: &[ArgRef],
  _: &mut [Value],
  _: &FxHashMap<Sym, Value>,
  _: &EvalCtx,
) -> Result<Value, ErrorStack> {
  unreachable!()
}

#[derive(Clone, Copy)]
pub struct FnDef {
  pub name: &'static str,
  /// Runs the signature at `def_ix` once its arguments are bound.
  pub imp: BuiltinFnImpl,
  implemented: bool,
  /// Taken from the `defs/` file the definition is written in.
  pub module: &'static str,
  pub aliases: &'static [&'static str],
  pub examples: &'static [FnExample],
  pub signatures: &'static [FnSignature],
}

#[derive(SerJson)]
pub struct SerializableFnDef {
  pub module: &'static str,
  pub examples: &'static [FnExample],
  pub signatures: Vec<SerializableFnSignature>,
  pub aliases: Vec<&'static str>,
}

impl SerializableFnDef {
  pub fn new(def: &FnDef) -> Self {
    Self {
      module: def.module,
      examples: def.examples,
      signatures: SerializableFnSignature::new(def.signatures),
      aliases: def.aliases.to_vec(),
    }
  }
}

#[derive(Clone, Copy)]
pub struct FnSignature {
  pub arg_defs: &'static [ArgDef],
  pub description: &'static str,
  /// Type expression of the return value.  May use the type variables of the arguments.
  pub ret: &'static str,
}

#[derive(SerJson)]
pub struct SerializableFnSignature {
  pub arg_defs: Vec<SerializableArgDef>,
  pub description: &'static str,
  pub return_ty: String,
  pub return_type: Vec<ArgType>,
}

impl SerializableFnSignature {
  fn new(defs: &[FnSignature]) -> Vec<Self> {
    defs
      .iter()
      .map(|def| {
        let (params, return_ty) = def.display_types();
        let args = def.arg_defs.iter().zip(params);
        Self {
          arg_defs: args
            .map(|(arg, ty)| SerializableArgDef::new(arg, ty))
            .collect(),
          description: def.description,
          return_ty,
          return_type: ArgType::list_from_bitflags(def.ret_mask()),
        }
      })
      .collect()
  }
}

pub const fn arg(name: &'static str, ty: &'static str) -> ArgDef {
  ArgDef {
    name,
    interned_name: Sym(0),
    ty: arg_ty(ty),
    default_value: DefaultValue::Required,
    description: "",
    callback: &[],
  }
}

impl ArgDef {
  pub const fn doc(mut self, description: &'static str) -> Self {
    self.description = description;
    self
  }

  pub const fn default(mut self, value: fn() -> Value) -> Self {
    self.default_value = DefaultValue::Optional(value);
    self
  }

  pub const fn cb(mut self, params: &'static [&'static str]) -> Self {
    self.callback = params;
    self
  }
}

pub const fn sig(
  ret: &'static str,
  description: &'static str,
  arg_defs: &'static [ArgDef],
) -> FnSignature {
  FnSignature {
    arg_defs,
    description,
    ret,
  }
}

pub const fn def(name: &'static str) -> FnDef {
  FnDef {
    name,
    imp: unimplemented,
    implemented: false,
    module: "",
    aliases: &[],
    examples: &[],
    signatures: &[],
  }
}

pub const fn ex(composition_id: usize) -> FnExample {
  FnExample { composition_id }
}

impl FnDef {
  pub const fn imp(mut self, imp: BuiltinFnImpl) -> Self {
    self.imp = imp;
    self.implemented = true;
    self
  }

  pub const fn aliases(mut self, aliases: &'static [&'static str]) -> Self {
    self.aliases = aliases;
    self
  }

  pub const fn examples(mut self, examples: &'static [FnExample]) -> Self {
    self.examples = examples;
    self
  }

  pub const fn sigs(mut self, signatures: &'static [FnSignature]) -> Self {
    self.signatures = signatures;
    self
  }
}

/// A list built from `const fn` calls only gets a static lifetime inside a `const` block.
macro_rules! args {
  ($($arg:expr),* $(,)?) => {
    const { &[$($arg),*] }
  };
}
pub(crate) use args;

macro_rules! sigs {
  ($($sig:expr),* $(,)?) => {
    const { &[$($sig),*] }
  };
}
pub(crate) use sigs;

const MODULES: &[(&str, &[FnDef])] = &[
  ("mesh", defs::mesh::DEFS),
  ("math", defs::math::DEFS),
  ("core", defs::core::DEFS),
  ("seq", defs::seq::DEFS),
  ("logic", defs::logic::DEFS),
  ("bits", defs::bits::DEFS),
  ("fn", defs::func::DEFS),
  ("path", defs::path::DEFS),
  ("str", defs::string::DEFS),
  ("rand", defs::rand::DEFS),
  ("light", defs::light::DEFS),
  ("texture", defs::texture::DEFS),
  ("map", defs::map::DEFS),
];

struct Counts {
  fns: usize,
  sigs: usize,
  args: usize,
  aliases: usize,
}

const COUNTS: Counts = {
  let mut counts = Counts {
    fns: 0,
    sigs: 0,
    args: 0,
    aliases: 0,
  };
  let mut m = 0;
  while m < MODULES.len() {
    let defs = MODULES[m].1;
    let mut f = 0;
    while f < defs.len() {
      counts.fns += 1;
      counts.aliases += defs[f].aliases.len();
      let sigs = defs[f].signatures;
      let mut s = 0;
      while s < sigs.len() {
        counts.sigs += 1;
        counts.args += sigs[s].arg_defs.len();
        s += 1;
      }
      f += 1;
    }
    m += 1;
  }
  counts
};

const fn cmp(a: &str, b: &str) -> std::cmp::Ordering {
  let (a, b) = (a.as_bytes(), b.as_bytes());
  let mut i = 0;
  while i < a.len() && i < b.len() {
    if a[i] != b[i] {
      return if a[i] < b[i] {
        std::cmp::Ordering::Less
      } else {
        std::cmp::Ordering::Greater
      };
    }
    i += 1;
  }
  if a.len() < b.len() {
    std::cmp::Ordering::Less
  } else if a.len() > b.len() {
    std::cmp::Ordering::Greater
  } else {
    std::cmp::Ordering::Equal
  }
}

/// Where `key` is in the first `len` sorted `keys`, or where it would be inserted.
const fn search(keys: &[&str], len: usize, key: &str) -> Result<usize, usize> {
  let (mut lo, mut hi) = (0, len);
  while lo < hi {
    let mid = (lo + hi) / 2;
    match cmp(keys[mid], key) {
      std::cmp::Ordering::Equal => return Ok(mid),
      std::cmp::Ordering::Less => lo = mid + 1,
      std::cmp::Ordering::Greater => hi = mid,
    }
  }
  Err(lo)
}

const ARG_NAMES: ([&str; COUNTS.args], usize) = {
  let mut names = [""; COUNTS.args];
  let mut len = 0;
  let mut m = 0;
  while m < MODULES.len() {
    let defs = MODULES[m].1;
    let mut f = 0;
    while f < defs.len() {
      let sigs = defs[f].signatures;
      let mut s = 0;
      while s < sigs.len() {
        let args = sigs[s].arg_defs;
        let mut a = 0;
        while a < args.len() {
          if let Err(at) = search(&names, len, args[a].name) {
            let mut i = len;
            while i > at {
              names[i] = names[i - 1];
              i -= 1;
            }
            names[at] = args[a].name;
            len += 1;
          }
          a += 1;
        }
        s += 1;
      }
      f += 1;
    }
    m += 1;
  }
  (names, len)
};

/// Every distinct argument name, sorted.  The symbol interner starts with exactly these, in
/// this order, so an argument's symbol is known when the tables below are built.
pub fn arg_names() -> &'static [&'static str] {
  static NAMES: [&str; COUNTS.args] = ARG_NAMES.0;
  &NAMES[..ARG_NAMES.1]
}

static ARGS: [ArgDef; COUNTS.args] = {
  let mut out = [arg("", "any"); COUNTS.args];
  let (mut n, mut m) = (0, 0);
  while m < MODULES.len() {
    let defs = MODULES[m].1;
    let mut f = 0;
    while f < defs.len() {
      let sigs = defs[f].signatures;
      let mut s = 0;
      while s < sigs.len() {
        let args = sigs[s].arg_defs;
        let mut a = 0;
        while a < args.len() {
          let Ok(sym) = search(&ARG_NAMES.0, ARG_NAMES.1, args[a].name) else {
            unreachable!()
          };
          out[n] = ArgDef {
            interned_name: Sym(sym),
            ..args[a]
          };
          n += 1;
          a += 1;
        }
        s += 1;
      }
      f += 1;
    }
    m += 1;
  }
  out
};

static SIGS: [FnSignature; COUNTS.sigs] = {
  let mut out = [sig("", "", &[]); COUNTS.sigs];
  let all: &[ArgDef] = &ARGS;
  let (mut n, mut first_arg, mut m) = (0, 0, 0);
  while m < MODULES.len() {
    let defs = MODULES[m].1;
    let mut f = 0;
    while f < defs.len() {
      let sigs = defs[f].signatures;
      let mut s = 0;
      while s < sigs.len() {
        let len = sigs[s].arg_defs.len();
        out[n] = FnSignature {
          arg_defs: all.split_at(first_arg).1.split_at(len).0,
          ..sigs[s]
        };
        first_arg += len;
        n += 1;
        s += 1;
      }
      f += 1;
    }
    m += 1;
  }
  out
};

/// Definitions by entry index, which is what a resolved builtin reference holds.
static FNS: [(&str, FnDef); COUNTS.fns] = {
  let mut out = [("", def("")); COUNTS.fns];
  let all: &[FnSignature] = &SIGS;
  let (mut n, mut first_sig, mut m) = (0, 0, 0);
  while m < MODULES.len() {
    let (module, defs) = MODULES[m];
    let mut f = 0;
    while f < defs.len() {
      let len = defs[f].signatures.len();
      assert!(defs[f].implemented, "{}", defs[f].name);
      out[n] = (
        defs[f].name,
        FnDef {
          module,
          signatures: all.split_at(first_sig).1.split_at(len).0,
          ..defs[f]
        },
      );
      first_sig += len;
      n += 1;
      f += 1;
    }
    m += 1;
  }
  out
};

const fn sorted<const N: usize, T: Copy>(
  mut entries: [(&'static str, T); N],
) -> [(&'static str, T); N] {
  let mut i = 1;
  while i < N {
    let mut j = i;
    while j > 0
      && matches!(
        cmp(entries[j].0, entries[j - 1].0),
        std::cmp::Ordering::Less
      )
    {
      let moved = entries[j];
      entries[j] = entries[j - 1];
      entries[j - 1] = moved;
      j -= 1;
    }
    i += 1;
  }
  entries
}

static BY_NAME: [(&str, usize); COUNTS.fns] = {
  let mut out = [("", 0); COUNTS.fns];
  let (mut n, mut m) = (0, 0);
  while m < MODULES.len() {
    let defs = MODULES[m].1;
    let mut f = 0;
    while f < defs.len() {
      out[n] = (defs[f].name, n);
      n += 1;
      f += 1;
    }
    m += 1;
  }
  sorted(out)
};

static ALIASES: [(&str, &str); COUNTS.aliases] = {
  let mut out = [("", ""); COUNTS.aliases];
  let (mut n, mut m) = (0, 0);
  while m < MODULES.len() {
    let defs = MODULES[m].1;
    let mut f = 0;
    while f < defs.len() {
      let aliases = defs[f].aliases;
      let mut a = 0;
      while a < aliases.len() {
        out[n] = (aliases[a], defs[f].name);
        n += 1;
        a += 1;
      }
      f += 1;
    }
    m += 1;
  }
  sorted(out)
};

fn find<T>(table: &'static [(&'static str, T)], name: &str) -> Option<&'static (&'static str, T)> {
  let ix = table.binary_search_by(|(key, _)| (*key).cmp(name)).ok()?;
  Some(&table[ix])
}

pub struct FnSigs {
  pub entries: &'static [(&'static str, FnDef)],
}

impl FnSigs {
  pub fn get(&self, name: &str) -> Option<&'static FnDef> {
    get_builtin_fn_sig_entry_ix(name).map(|ix| &self.entries[ix].1)
  }

  pub fn contains_key(&self, name: &str) -> bool {
    get_builtin_fn_sig_entry_ix(name).is_some()
  }

  pub fn entries(&self) -> impl Iterator<Item = (&'static &'static str, &'static FnDef)> {
    self.entries.iter().map(|(name, def)| (name, def))
  }

  pub fn values(&self) -> impl Iterator<Item = &'static FnDef> {
    self.entries.iter().map(|(_, def)| def)
  }
}

#[inline(always)]
pub fn fn_sigs() -> &'static FnSigs {
  static FN_SIGS: FnSigs = FnSigs { entries: &FNS };
  &FN_SIGS
}

pub fn get_builtin_fn_sig_entry_ix(name: &str) -> Option<usize> {
  find(&BY_NAME, name).map(|(_, ix)| *ix)
}

/// Other names builtins go by, from each definition's `aliases`.
pub struct Aliases;

pub static FUNCTION_ALIASES: Aliases = Aliases;

impl Aliases {
  pub fn get(&self, alias: &str) -> Option<&'static &'static str> {
    find(&ALIASES, alias).map(|(_, name)| name)
  }

  pub fn contains_key(&self, alias: &str) -> bool {
    self.get(alias).is_some()
  }

  pub fn entries(&self) -> impl Iterator<Item = (&'static &'static str, &'static &'static str)> {
    ALIASES.iter().map(|(alias, name)| (alias, name))
  }
}

pub fn serialize_fn_defs() -> String {
  let serializable_defs: FxHashMap<&'static str, SerializableFnDef> = fn_sigs()
    .entries()
    .map(|(name, def)| (*name, SerializableFnDef::new(def)))
    .collect();
  SerJson::serialize_json(&serializable_defs)
}

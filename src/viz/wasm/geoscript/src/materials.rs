use std::{borrow::Cow, collections::BTreeMap, fmt::Write, hash::Hasher};

use crate::{
  color::linear_to_srgb,
  material_schema::{Key, Kind, KEYS},
  value_json::write_json_string,
  ErrorStack, EvalCtx, Value, ValueMap,
};

/// A palette material (`base`) with sparse overrides, or a base-less material defined entirely
/// by its overrides.  Overrides are flat schema key → JSON-encoded value; the host composes the
/// final definition, so palette edits never require re-evaluation.
#[derive(Debug, Default, Hash, PartialEq)]
pub struct Material {
  pub base: Option<String>,
  pub overrides: BTreeMap<String, String>,
}

/// A texture as a material sees it; opaque to pixel ops.
#[derive(Debug, Hash, PartialEq)]
pub enum Sampler {
  /// A `render_texture` / `render_texture_stack` output of tab `tab`.
  Output {
    tab: String,
    name: String,
    stack: bool,
  },
  /// A texture from the host's library, by id.
  Library(u32),
}

impl Sampler {
  pub fn output(ctx: &EvalCtx, name: &str, stack: bool) -> Self {
    let module = ctx.current_module.borrow();
    let tab = module.as_deref().and_then(|m| m.split_once(':'));
    Sampler::Output {
      tab: tab.map_or(String::new(), |(tab, _)| tab.to_owned()),
      name: name.to_owned(),
      stack,
    }
  }

  /// The texture-slot handle string the host's material builder resolves.
  pub fn handle(&self) -> String {
    match self {
      Sampler::Output { tab, name, stack } => format!(
        "procedural{}:{tab}:{name}",
        if *stack { "-stack" } else { "" }
      ),
      Sampler::Library(id) => id.to_string(),
    }
  }
}

const TYPE_ALIASES: &[(&str, &str)] = &[
  ("physical", "customShader"),
  ("basic", "customBasicShader"),
  ("customShader", "customShader"),
  ("customBasicShader", "customBasicShader"),
];

impl Material {
  pub fn external(name: String) -> Self {
    Material {
      base: Some(name),
      overrides: BTreeMap::new(),
    }
  }

  /// Unmodified palette materials keep their name as the id; anything else gets a content hash.
  pub fn id(&self) -> Cow<'_, str> {
    if let (Some(base), true) = (&self.base, self.overrides.is_empty()) {
      return Cow::Borrowed(base);
    }
    let mut hasher = fxhash::FxHasher64::default();
    std::hash::Hash::hash(self, &mut hasher);
    Cow::Owned(format!(
      "{}#{:016x}",
      self.base.as_deref().unwrap_or(""),
      hasher.finish()
    ))
  }

  pub fn define(ctx: &EvalCtx, props: &ValueMap) -> Result<Self, ErrorStack> {
    let mut mat = Material::default();
    let ty = match props.get("type") {
      None | Some(Value::Nil) => "customShader",
      Some(Value::String(s)) => TYPE_ALIASES
        .iter()
        .find(|(alias, _)| alias == s)
        .map(|(_, ty)| *ty)
        .ok_or_else(|| {
          ErrorStack::new(format!(
            "Unknown material type \"{s}\"; expected \"physical\" or \"basic\""
          ))
        })?,
      Some(other) => {
        return Err(ErrorStack::new(format!(
          "Material `type` must be a string, found: {other:?}"
        )))
      }
    };
    mat.overrides.insert("type".to_owned(), format!("\"{ty}\""));
    mat.apply(ctx, props, ty == "customBasicShader")?;
    Ok(mat)
  }

  pub fn with(&self, ctx: &EvalCtx, overrides: &ValueMap) -> Result<Self, ErrorStack> {
    if overrides.contains_key("type") {
      return Err(ErrorStack::new(
        "A material's `type` is fixed by its base and can't be overridden",
      ));
    }
    let mut mat = Material {
      base: self.base.clone(),
      overrides: self.overrides.clone(),
    };
    let basic = mat.overrides.get("type").map(String::as_str) == Some("\"customBasicShader\"");
    mat.apply(ctx, overrides, basic)?;
    Ok(mat)
  }

  fn apply(&mut self, ctx: &EvalCtx, props: &ValueMap, basic: bool) -> Result<(), ErrorStack> {
    for (name, val) in props.iter() {
      if name == "type" {
        continue;
      }
      let key = KEYS
        .binary_search_by(|k| k.name.cmp(name.as_str()))
        .map(|ix| &KEYS[ix])
        .map_err(|_| ErrorStack::new(format!("Unknown material property `{name}`")))?;
      if basic && !key.basic {
        return Err(ErrorStack::new(format!(
          "Material property `{name}` isn't supported by basic materials"
        )));
      }
      if matches!(val, Value::Nil) {
        self.overrides.remove(name);
        continue;
      }
      let encoded = encode(ctx, key, val)
        .map_err(|err| err.wrap(&format!("Invalid value for material property `{name}`")))?;
      self.overrides.insert(name.clone(), encoded);
    }
    Ok(())
  }

  pub fn write_json(&self, out: &mut String) {
    out.push_str("{\"id\":");
    write_json_string(out, &self.id());
    if let Some(base) = &self.base {
      out.push_str(",\"base\":");
      write_json_string(out, base);
    }
    out.push_str(",\"overrides\":{");
    for (i, (k, v)) in self.overrides.iter().enumerate() {
      if i > 0 {
        out.push(',');
      }
      write_json_string(out, k);
      out.push(':');
      out.push_str(v);
    }
    out.push_str("}}");
  }
}

fn num(val: &Value) -> Result<f32, ErrorStack> {
  match val.as_float() {
    Some(f) if f.is_finite() => Ok(f),
    _ => Err(ErrorStack::new(format!(
      "expected a finite number, found: {val:?}"
    ))),
  }
}

fn encode(ctx: &EvalCtx, key: &Key, val: &Value) -> Result<String, ErrorStack> {
  let mut out = String::new();
  match (&key.kind, val) {
    (Kind::Num, _) => write!(out, "{}", num(val)?).unwrap(),
    (Kind::Bool, Value::Bool(b)) => write!(out, "{b}").unwrap(),
    (Kind::Str, Value::String(s)) => write_json_string(&mut out, s),
    (Kind::Enum(variants), Value::String(s)) if variants.contains(&s.as_str()) => {
      write_json_string(&mut out, s)
    }
    (Kind::Enum(variants), _) => {
      return Err(ErrorStack::new(format!(
        "expected one of {variants:?}, found: {val:?}"
      )))
    }
    (Kind::Color, Value::Int(hex)) if (0..=0xffffff).contains(hex) => write!(out, "{hex}").unwrap(),
    (Kind::Color, Value::Vec3(linear)) => {
      let c = linear_to_srgb(*linear);
      let ch = |f: f32| (f.clamp(0., 1.) * 255.).round() as u32;
      write!(out, "{}", ch(c.x) << 16 | ch(c.y) << 8 | ch(c.z)).unwrap()
    }
    (Kind::Color, _) => {
      return Err(ErrorStack::new(format!(
        "expected a linear vec3 color or 0xRRGGBB sRGB int, found: {val:?}"
      )))
    }
    (Kind::Vec2, Value::Vec2(v)) => write!(out, "[{},{}]", v.x, v.y).unwrap(),
    (Kind::Vec2, Value::Int(_) | Value::Float(_)) => {
      let n = num(val)?;
      write!(out, "[{n},{n}]").unwrap()
    }
    (Kind::Tex(stacks), Value::Sampler(sampler)) => {
      if !stacks && matches!(**sampler, Sampler::Output { stack: true, .. }) {
        return Err(ErrorStack::new("this slot doesn't support texture stacks"));
      }
      write_json_string(&mut out, &sampler.handle())
    }
    (Kind::Tex(_), Value::Texture(_)) => {
      return Err(ErrorStack::new(
        "expected a sampler; publish the texture with `render_texture(name=...)` and use its \
         result",
      ))
    }
    (Kind::Tex(_), _) => {
      return Err(ErrorStack::new(format!(
        "expected a sampler, found: {val:?}"
      )))
    }
    (Kind::Json, _) => write_plain_json(ctx, &mut out, val)?,
    (Kind::Bool | Kind::Str | Kind::Vec2, _) => {
      return Err(ErrorStack::new(format!(
        "expected {}, found: {val:?}",
        match key.kind {
          Kind::Bool => "a bool",
          Kind::Str => "a string",
          _ => "a vec2 or number",
        }
      )))
    }
  }
  Ok(out)
}

fn write_plain_json(ctx: &EvalCtx, out: &mut String, val: &Value) -> Result<(), ErrorStack> {
  let floats = |out: &mut String, fs: &[f32]| {
    out.push('[');
    for (i, f) in fs.iter().enumerate() {
      if i > 0 {
        out.push(',');
      }
      write!(out, "{f}").unwrap();
    }
    out.push(']');
  };
  match val {
    Value::Nil => out.push_str("null"),
    Value::Bool(b) => write!(out, "{b}").unwrap(),
    Value::Int(i) => write!(out, "{i}").unwrap(),
    Value::Float(_) => write!(out, "{}", num(val)?).unwrap(),
    Value::String(s) => write_json_string(out, s),
    Value::Vec2(v) => floats(out, &[v.x, v.y]),
    Value::Vec3(v) => floats(out, &[v.x, v.y, v.z]),
    Value::Vec4(v) => floats(out, &[v.x, v.y, v.z, v.w]),
    Value::Map(map) => {
      out.push('{');
      for (i, (k, v)) in map.iter().enumerate() {
        if i > 0 {
          out.push(',');
        }
        write_json_string(out, k);
        out.push(':');
        write_plain_json(ctx, out, v)?;
      }
      out.push('}');
    }
    Value::Sequence(seq) => {
      out.push('[');
      for (i, item) in seq.consume(ctx).enumerate() {
        if i > 0 {
          out.push(',');
        }
        write_plain_json(ctx, out, &item?)?;
      }
      out.push(']');
    }
    other => {
      return Err(ErrorStack::new(format!(
        "can't be represented in a material: {other:?}"
      )))
    }
  }
  Ok(())
}

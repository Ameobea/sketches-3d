use geoscript::{
  builtins::fn_defs::{fn_sigs, ArgDef, DefaultValue, FnDef, FnSignature},
  call_binding::{bind_signature, ArgumentSource},
  ty::{AbstractType, PartialApplication},
  EvalCtx, Sym, Value,
};
use nanoserde::SerJson;

/// Presentation form of a builtin's signatures, shared by hover and signature help.
#[derive(Clone, Debug, SerJson)]
pub struct BuiltinDocs {
  pub name: String,
  pub module: String,
  pub signatures: Vec<SignatureDocs>,
}

#[derive(Clone, Debug, SerJson)]
pub struct SignatureDocs {
  pub params: Vec<ParamDocs>,
  pub description: String,
  pub return_type: String,
}

#[derive(Clone, Debug, SerJson)]
pub struct ParamDocs {
  pub name: String,
  pub ty: String,
  pub default: Option<String>,
  pub description: String,
  /// For a documented callback: the parameters it is called with.
  pub callback: Vec<CallbackParamDocs>,
}

#[derive(Clone, Debug, SerJson)]
pub struct CallbackParamDocs {
  pub name: String,
  pub ty: String,
  pub description: String,
}

pub(crate) fn format_arg_type(sig: &FnSignature, arg: &ArgDef) -> String {
  let ix = sig.arg_defs.iter().position(|def| std::ptr::eq(def, arg));
  ix.map(|ix| sig.display_types().0.swap_remove(ix))
    .unwrap_or_default()
}

fn format_return_type(sig: &FnSignature) -> String {
  sig.display_types().1
}

fn format_float(f: f32) -> String {
  if f.is_finite() && f.fract() == 0. {
    format!("{f:.1}")
  } else {
    f.to_string()
  }
}

fn format_default_value(v: &Value) -> String {
  match v {
    Value::Nil => "nil".to_owned(),
    Value::Int(i) => i.to_string(),
    Value::Float(f) => format_float(*f),
    Value::Bool(b) => b.to_string(),
    Value::String(s) => format!("{s:?}"),
    Value::Vec2(v) => format!("vec2({}, {})", format_float(v.x), format_float(v.y)),
    Value::Vec3(v) => format!(
      "vec3({}, {}, {})",
      format_float(v.x),
      format_float(v.y),
      format_float(v.z)
    ),
    Value::Map(map) => {
      let entries: Vec<String> = map
        .iter()
        .map(|(k, v)| format!("{k}: {}", format_default_value(v)))
        .collect();
      format!("{{{}}}", entries.join(", "))
    }
    other => format!("{other:?}"),
  }
}

fn format_default(arg: &ArgDef) -> Option<String> {
  match &arg.default_value {
    DefaultValue::Required => None,
    DefaultValue::Optional(get_default) => Some(format_default_value(&get_default())),
  }
}

pub fn format_signature_oneliner(name: &str, sig: &FnSignature) -> String {
  let args = sig.arg_defs.iter();
  let args: Vec<String> = args.map(|arg| format_arg_oneliner(sig, arg)).collect();
  format!("{}({})", name, args.join(", "))
}

fn callback_docs(arg: &ArgDef) -> Vec<CallbackParamDocs> {
  if arg.callback.is_empty() {
    return Vec::new();
  }
  let params = arg.callback_params().into_iter();
  params
    .map(|(name, ty, description)| CallbackParamDocs {
      name: name.unwrap_or_else(|| "_".to_owned()),
      ty,
      description: description.to_owned(),
    })
    .collect()
}

pub fn builtin_docs(name: &str, fn_def: &FnDef) -> BuiltinDocs {
  BuiltinDocs {
    name: name.to_owned(),
    module: fn_def.module.to_owned(),
    signatures: fn_def
      .signatures
      .iter()
      .map(|sig| {
        let (tys, return_type) = sig.display_types();
        SignatureDocs {
          params: sig
            .arg_defs
            .iter()
            .zip(tys)
            .map(|(arg, ty)| ParamDocs {
              name: arg.name.to_owned(),
              ty,
              default: format_default(arg),
              description: arg.description.to_owned(),
              callback: callback_docs(arg),
            })
            .collect(),
          description: sig.description.to_owned(),
          return_type,
        }
      })
      .collect(),
  }
}

/// Walk a signature's arg defs and split them into (bound, remaining) by replaying the PAF's
/// positional args + bound kwargs against the sig.  Returns None if the bound args don't fit
/// this signature even as a prefix.  When some kwargs name later positional params, those are
/// reported as bound by name.
fn classify_sig_for_paf<'a>(
  sig: &'a FnSignature,
  paf: &PartialApplication,
) -> Option<(Vec<&'a ArgDef>, Vec<&'a ArgDef>)> {
  let mut bound = Vec::new();
  let mut remaining = Vec::new();
  bind_signature(
    sig,
    paf.bound_args.len(),
    |ix| paf.bound_args[ix].possible_type_flags(),
    paf.bound_kwargs.iter().map(|(name, _)| *name),
    |name| {
      paf
        .bound_kwargs
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, ty)| ty.possible_type_flags())
    },
    false,
    false,
    |ix, source| match source {
      ArgumentSource::Positional(_) | ArgumentSource::Keyword(..) => bound.push(&sig.arg_defs[ix]),
      ArgumentSource::Default | ArgumentSource::Missing => remaining.push(&sig.arg_defs[ix]),
    },
  )?;
  Some((bound, remaining))
}

fn format_arg_oneliner(sig: &FnSignature, arg: &ArgDef) -> String {
  let type_str = format_arg_type(sig, arg);
  match format_default(arg) {
    None => format!("{}: {type_str}", arg.name),
    Some(default) => format!("{}: {type_str} = {default}", arg.name),
  }
}

/// Format hover content for a value of `PartiallyApplied` type.  Shows the underlying builtin
/// name, which args have been bound, and which signatures the call could still complete into
/// (each with its remaining params).
pub fn format_partial_application(paf: &PartialApplication, ctx: &EvalCtx) -> String {
  let AbstractType::Builtin(name) = &*paf.target else {
    let remaining = geoscript::call_infer::remaining_closure(paf)
      .map(AbstractType::Callable)
      .and_then(|ty| ty.display_str())
      .unwrap_or_else(|| "callable".to_owned());
    return format!("(partial application)\nRemaining: {remaining}");
  };
  let mut parts = Vec::new();
  parts.push(format!("(partial application of `{}`)", name));

  if let Some(def) = fn_sigs().get(name.as_str()) {
    if !def.module.is_empty() {
      parts.push(format!("Module: {}", def.module));
    }
  }

  let bound_pos_str = if paf.bound_args.is_empty() {
    None
  } else {
    Some(
      paf
        .bound_args
        .iter()
        .map(|t| format!("`{}`", t.display_str().unwrap_or_else(|| "?".to_owned())))
        .collect::<Vec<_>>()
        .join(", "),
    )
  };
  let bound_kw_str = if paf.bound_kwargs.is_empty() {
    None
  } else {
    Some(
      paf
        .bound_kwargs
        .iter()
        .map(|(sym, t)| {
          let name = resolve_sym(ctx, *sym);
          format!(
            "{name}=`{}`",
            t.display_str().unwrap_or_else(|| "?".to_owned())
          )
        })
        .collect::<Vec<_>>()
        .join(", "),
    )
  };
  let mut bound_parts = Vec::new();
  if let Some(s) = bound_pos_str {
    bound_parts.push(s);
  }
  if let Some(s) = bound_kw_str {
    bound_parts.push(s);
  }
  if !bound_parts.is_empty() {
    parts.push(format!("Bound: {}", bound_parts.join(", ")));
  }

  // Find which signatures still accept the bound args.  Show remaining params for each.
  let Some(def) = fn_sigs().get(name.as_str()) else {
    return parts.join("\n");
  };

  let candidates: Vec<(usize, Vec<&ArgDef>)> = def
    .signatures
    .iter()
    .enumerate()
    .filter_map(|(ix, sig)| classify_sig_for_paf(sig, paf).map(|(_b, r)| (ix, r)))
    .collect();

  if candidates.is_empty() {
    return parts.join("\n");
  }

  let multi = def.signatures.len() > 1;
  for (ix, remaining) in &candidates {
    let header = if multi {
      format!(
        "\nOverload {} of {} — remaining:",
        ix + 1,
        def.signatures.len()
      )
    } else {
      "\nRemaining params:".to_string()
    };
    parts.push(header);
    if remaining.is_empty() {
      parts.push("- (all bound — call to invoke)".to_string());
    } else {
      for arg in remaining {
        let mut line = format!("- `{}`", format_arg_oneliner(&def.signatures[*ix], arg));
        if !arg.description.is_empty() {
          line.push_str(" — ");
          line.push_str(arg.description);
        }
        parts.push(line);
      }
    }
    let return_str = format_return_type(&def.signatures[*ix]);
    if !return_str.is_empty() {
      parts.push(format!("Returns: `{return_str}`"));
    }
  }

  parts.join("\n")
}

fn resolve_sym(ctx: &EvalCtx, sym: Sym) -> String {
  ctx
    .interned_symbols
    .with_resolved(sym, |s| s.to_string())
    .unwrap_or_else(|| "?".to_string())
}

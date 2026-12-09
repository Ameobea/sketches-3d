//! Prints every builtin definition in full, sorted, for comparing two builds.
use geoscript::builtins::{
  fn_defs::{fn_sigs, DefaultValue},
  FUNCTION_ALIASES,
};

fn main() {
  let mut lines: Vec<String> = Vec::new();
  for (alias, name) in FUNCTION_ALIASES.entries() {
    lines.push(format!("alias {alias} -> {name}"));
  }
  for (name, def) in fn_sigs().entries() {
    let examples: Vec<_> = def.examples.iter().map(|ex| ex.composition_id).collect();
    lines.push(format!(
      "{name} module={} examples={examples:?}",
      def.module
    ));
    for (ix, sig) in def.signatures.iter().enumerate() {
      lines.push(format!(
        "{name}#{ix} ret={:?} desc={:?}",
        sig.ret, sig.description
      ));
      for (arg_ix, arg) in sig.arg_defs.iter().enumerate() {
        let default = match arg.default_value {
          DefaultValue::Required => "required".to_owned(),
          DefaultValue::Optional(get) => format!("{:?}", get()),
        };
        lines.push(format!(
          "{name}#{ix}.{arg_ix:02} {} ty={:?} mask={} default={default} desc={:?}",
          arg.name, arg.ty.src, arg.ty.mask, arg.description
        ));
      }
    }
  }
  lines.sort();
  println!("{}", lines.join("\n"));
}

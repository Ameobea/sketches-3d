//! Prints the runtime tag mask of every builtin argument and return.  Overload dispatch reads
//! only these, so an edit to signature type strings that leaves this output unchanged cannot
//! change which overload a call selects.
//!
//!   cargo run -q -p geoscript --example sig_masks

use geoscript::builtins::fn_defs::fn_sigs;

fn main() {
  let mut lines: Vec<String> = Vec::new();
  for (name, def) in fn_sigs().entries() {
    for (ix, sig) in def.signatures.iter().enumerate() {
      let args: Vec<String> = sig
        .arg_defs
        .iter()
        .map(|arg| format!("{}={}", arg.name, arg.ty.mask))
        .collect();
      lines.push(format!(
        "{name}#{ix} {} -> {}",
        args.join(","),
        sig.ret_mask()
      ));
    }
  }
  lines.sort();
  println!("{}", lines.join("\n"));
}

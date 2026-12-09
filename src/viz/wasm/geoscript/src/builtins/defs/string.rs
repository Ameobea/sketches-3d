use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[def("chars")
  .imp(imp!(chars_impl(def_ix, arg_refs, args, kwargs)))
  .sigs(sigs![sig(
    "seq<str>",
    "Returns a sequence of the unicode characters in a string",
    args![arg("s", "str"),]
  ),])];

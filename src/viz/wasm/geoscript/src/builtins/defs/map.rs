use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[
  def("keys")
    .imp(builtin_fn!(keys, |c| {
      map_ops::map_iter_impl::<{ MapIterMode::Keys }>(c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "seq<str>",
      "Returns a lazy sequence of the keys of the given map.  Iteration order is arbitrary but \
       stable for a given map.",
      args![arg("map", "map"),]
    ),]),
  def("values")
    .imp(builtin_fn!(values, |c| {
      map_ops::map_iter_impl::<{ MapIterMode::Values }>(c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "seq",
      "Returns a lazy sequence of the values of the given map.  Iteration order is arbitrary but \
       stable for a given map, and matches the order of `keys` and `entries`.",
      args![arg("map", "map"),]
    ),]),
  def("entries")
    .imp(builtin_fn!(entries, |c| {
      map_ops::map_iter_impl::<{ MapIterMode::Entries }>(c.arg_refs, c.args, c.kwargs)
    }))
    .sigs(sigs![sig(
      "seq<seq>",
      "Returns a lazy sequence of `[key, value]` pairs for the given map.  Iteration order is \
       arbitrary but stable for a given map, and matches the order of `keys` and `values`.",
      args![arg("map", "map"),]
    ),]),
  def("from_entries")
    .imp(imp!(map_ops::from_entries_impl(
      ctx, arg_refs, args, kwargs
    )))
    .sigs(sigs![sig(
      "map",
      "Builds a map from a sequence of `[key, value]` pairs; the inverse of `entries`.  Later \
       entries overwrite earlier ones with the same key.",
      args![arg("entries", "seq<seq>").doc(
        "Sequence of `[key, value]` pairs.  Keys must be strings or ints; ints are converted to \
         string keys."
      ),]
    ),]),
  def("has")
    .imp(imp!(map_ops::has_impl(arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "bool",
      "Returns `true` if the map contains the given key.  Unlike indexing (which yields `nil` for \
       missing keys), this distinguishes a stored `nil` from an absent key.",
      args![arg("key", "str | int"), arg("map", "map"),]
    ),]),
  def("group_by")
    .imp(imp!(map_ops::group_by_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "map",
      "Groups the elements of a sequence into a map of `key -> [elements]`, keyed by the value \
       returned by `cb` for each element.",
      args![
        arg("cb", "|x: T, ix: int|: <int | str>")
          .cb(&["Element of the sequence", "Its index in the sequence"])
          .doc(
            "Called with `(elem, index)` for each element; must return a string or int key for \
             the element's group."
          ),
        arg("seq", "seq<T>"),
      ]
    ),]),
  def("get_in")
    .imp(imp!(map_ops::get_in_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "any",
      "Reads the value at a path of keys through nested maps, returning `default` if the path \
       can't be fully resolved.",
      args![
        arg("path", "seq<<int | str>>")
          .doc("Sequence of string or int keys to follow through nested maps."),
        arg("map", "map"),
        arg("default", "any")
          .default(|| Value::Nil)
          .doc("Returned when the path is missing, hits a non-map value, or resolves to `nil`."),
      ]
    ),]),
  def("set_in")
    .imp(imp!(map_ops::set_in_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "map",
      "Returns a copy of the map with `val` stored at the given path of keys.  Missing or `nil` \
       intermediate entries are created as empty maps; a non-map intermediate value is an error.",
      args![
        arg("path", "seq<<int | str>>")
          .doc("Sequence of string or int keys to follow through nested maps."),
        arg("val", "any"),
        arg("map", "map"),
      ]
    ),]),
  def("update_in")
    .imp(imp!(map_ops::update_in_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "map",
      "Returns a copy of the map with the value at the given path of keys replaced by \
       `cb(current)`.  Missing or `nil` intermediate entries are created as empty maps; a non-map \
       intermediate value is an error.",
      args![
        arg("path", "seq<<int | str>>")
          .doc("Sequence of string or int keys to follow through nested maps."),
        arg("cb", "|current: any|: any")
          .cb(&["Current value at the path, or `default` if it is missing or nil"])
          .doc(
            "Called with the current value at the path (or `default` if missing/`nil`); its \
             return value is stored."
          ),
        arg("map", "map"),
        arg("default", "any")
          .default(|| Value::Nil)
          .doc("Passed to `cb` in place of a missing or `nil` value at the path."),
      ]
    ),]),
];

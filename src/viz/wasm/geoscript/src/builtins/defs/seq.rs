use super::prelude::*;
use crate::builtins::*;

pub const DEFS: &[FnDef] = &[
  def("fold")
    .imp(builtin_fn!(fold, |mut c| {
      let initial_val = c.take(0);
      let fn_value = c.arg_refs[1]
        .resolve(c.args, c.kwargs)
        .as_callable()
        .unwrap();
      let sequence = c.arg_refs[2]
        .resolve(c.args, c.kwargs)
        .as_sequence()
        .unwrap();
      c.ctx.fold(initial_val, fn_value, sequence)
    }))
    .sigs(sigs![sig(
      "I | R",
      "Same as `reduce` but with an explicit initial value",
      args![
        arg("initial_val", "I"),
        arg("fn", "|acc: <I | R>, x: T, ix: int|: R")
          .cb(&[
            "Value accumulated so far: `initial_val` on the first call, then whatever the \
             previous call returned",
            "Current element",
            "Index of the current element"
          ])
          .doc("Callable with signature `|acc, x, i|: acc`"),
        arg("sequence", "seq<T>"),
      ]
    ),]),
  def("fold_while")
    .imp(imp!(fold_while_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "I | R",
      "Same as `fold` but with the option early-exiting.  If the provided callback returns `nil`, \
       the final state of the accumulator passed into that iteration will be returned.",
      args![
        arg("initial_val", "I"),
        arg("fn", "|acc: <I | R>, x: T, ix: int|: <R | nil>")
          .cb(&[
            "Value accumulated so far: `initial_val` on the first call, then whatever the \
             previous call returned",
            "Current element",
            "Index of the current element"
          ])
          .doc(
            "Callable with signature `|acc, x, i|: acc | nil`.  If this callback returns `nil`, \
             the final state of the accumulator passed into that iteration will be returned."
          ),
        arg("sequence", "seq<T>"),
      ]
    ),]),
  def("reduce")
    .imp(builtin_fn!(reduce, |c| {
      let fn_value = c.arg_refs[0]
        .resolve(c.args, c.kwargs)
        .as_callable()
        .unwrap();
      let seq = c.arg_refs[1]
        .resolve(c.args, c.kwargs)
        .as_sequence()
        .unwrap();
      c.ctx.reduce(fn_value, seq)
    }))
    .sigs(sigs![sig(
      "T | R",
      "Same as `fold` but with the first element of the sequence as the initial value",
      args![
        arg("fn", "|acc: <T | R>, x: T, ix: int|: R")
          .cb(&[
            "Value accumulated so far: the first element on the first call, then whatever the \
             previous call returned",
            "Current element",
            "Index of the current element in the sequence, starting at 1"
          ])
          .doc(
            "Callable with signature `|acc, x, i|: acc`.  `i` is the index of `x` in the \
             sequence, so it starts at 1."
          ),
        arg("sequence", "seq<T>").doc("Sequence to reduce"),
      ]
    ),]),
  def("any")
    .imp(imp!(any_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "bool",
      "Returns true if any element of the sequence makes the callback return true",
      args![
        arg("cb", "|x: T|: bool")
          .cb(&["Element of the sequence"])
          .doc("Callable with signature `|x|: bool`"),
        arg("sequence", "seq<T>"),
      ]
    ),]),
  def("all")
    .imp(imp!(all_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "bool",
      "Returns true if all elements of the sequence make the callback return true",
      args![
        arg("cb", "|x: T|: bool")
          .cb(&["Element of the sequence"])
          .doc("Callable with signature `|x|: bool`"),
        arg("sequence", "seq<T>"),
      ]
    ),]),
  def("for_each")
    .imp(imp!(for_each_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "nil",
      "Applies the callback to each element of the sequence, returning `nil`.  This is useful for \
       running side effects.",
      args![
        arg("cb", "|x: T|: any")
          .cb(&["Element of the sequence"])
          .doc("Callable with signature `|x|`"),
        arg("sequence", "seq<T>"),
      ]
    ),]),
  def("flatten")
    .imp(imp!(flatten_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<T | U>",
      "Flattens a sequence of sequences into a single sequence.  Any non-sequence elements are \
       passed through unchanged.\n\nNote that only a single level of flattening is performed.",
      args![arg("sequence", "seq<<seq<T> | U>>"),]
    ),]),
  def("map")
    .imp(builtin_fn!(map, |c| {
      let fn_value = c.arg(0);
      let seq = c.arg(1);
      map_impl(c.ctx, c.def_ix, fn_value, seq)
    }))
    .sigs(sigs![
      sig(
        "seq<B>",
        "Applies a function to each element of a sequence and returns a new sequence.  \n\nThis \
         is lazy and will not evaluate the function until the output sequence is consumed.",
        args![
          arg("fn", "|x: A, ix: int|: B")
            .cb(&["Element of the sequence", "Its index in the sequence"])
            .doc("Callable with signature `|x: T, ix: int|: y`"),
          arg("sequence", "seq<A>").doc("Sequence to map over"),
        ]
      ),
      sig(
        "mesh",
        "Applies a function to each vertex in a mesh and returns a new mesh with the transformed \
         vertices.",
        args![
          arg("fn", "|pos: vec3, normal: vec3|: vec3")
            .cb(&["Position of the vertex", "Normal of the vertex"])
            .doc(
              "Callable with signature `|vtx: Vec3, normal: Vec3|: Vec3` that will be invoked for \
               each vertex in the new mesh, returning a new position for that vertex  An optional \
               trailing parameter must be a destructured attribute bag naming the per-vertex data \
               to read, e.g. `|pos, normal, {uv, color, ix}|`: any attribute on the mesh (see \
               `set_attr`), plus `ix` (vertex index in `verts` order), `pos`, and `normal`.  Only \
               the named keys are read, so omitting the bag costs nothing; likewise normals are \
               only computed when the body references `normal`.  Without `refine`, the body is \
               auto-vectorized under the same rules as `set_attr`."
            ),
          arg("mesh", "mesh"),
        ]
      ),
      sig(
        "texture",
        "Applies a function to each pixel of a texture and returns a new texture with the same \
         dimensions and wrap mode.",
        args![
          arg(
            "fn",
            "|val: oneof<float | vec2 | vec3 | vec4>, uv: vec2, x_ix: int, y_ix: int|: <num | \
             vec2 | vec3 | vec4>"
          )
          .cb(&[
            "Value of the pixel: a float for a one-channel texture, otherwise a vector of its \
             channels",
            "UV coordinate of the pixel's center",
            "Column index of the pixel",
            "Row index of the pixel"
          ])
          .doc(
            "Callable with signature `|val: float|vec2|vec3|vec4, uv: vec2, x_ix: int, y_ix: \
             int|: float | vec2 | vec3 | vec4`, invoked once per pixel.  `val`'s type matches the \
             input's channel count; the return type sets the output's channel count."
          ),
          arg("texture", "texture"),
        ]
      ),
    ]),
  def("filter")
    .imp(imp!(filter_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<A>",
      "Filters a sequence using a predicate function.  \n\nThis is lazy and will not evaluate the \
       function until the output sequence is consumed.",
      args![
        arg("fn", "|x: A, ix: int|: any")
          .cb(&["Element of the sequence", "Its index in the sequence"])
          .doc("Callable with signature `|x: T, ix: int|: bool`"),
        arg("sequence", "seq<A>").doc("Sequence to filter"),
      ]
    ),]),
  def("scan")
    .imp(imp!(scan_impl(def_ix, arg_refs, args, kwargs)))
    .examples(&[ex(40)])
    .sigs(sigs![sig(
      "seq<R>",
      "Applies a function cumulatively to the elements of a sequence, returning a new sequence of \
       intermediate results.  Similar to the `Iterator::scan` function from Rust, but with a \
       little less freedom in the way it can be used.\n\nThis is lazy and will not evaluate the \
       function until the output sequence is consumed.\n\nNOTE: This function may be subject to \
       change in the future.  It would be much better for it to return a tuple to allow \
       de-coupling output sequence values from the retained state.",
      args![
        arg("initial", "I").doc(
          "Initial value to seed the state with.  This value will NOT be included in the output \
           sequence."
        ),
        arg("fn", "|acc: <I | R>, x: T, ix: int|: R")
          .cb(&[
            "Value accumulated so far: `initial_val` on the first call, then whatever the \
             previous call returned",
            "Current element",
            "Index of the current element"
          ])
          .doc("Callable with signature `|acc, x, ix|: acc`"),
        arg("sequence", "seq<T>").doc("Sequence to scan"),
      ]
    ),]),
  def("take")
    .imp(imp!(take_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<T>",
      "Returns a new sequence containing the first `n` elements of the input sequence.  If `n` is \
       greater than the length of the sequence, the entire sequence is returned.  \n\nThis is \
       lazy and will not evaluate the sequence until the output sequence is consumed.",
      args![
        arg("count", "int").doc("Number of elements to take from the start of the sequence"),
        arg("sequence", "seq<T>").doc("Sequence to take elements from"),
      ]
    ),]),
  def("skip")
    .imp(imp!(skip_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<T>",
      "Returns a new sequence with the first `n` elements skipped.  If `n` is greater than the \
       length of the sequence, an empty sequence is returned.  \n\nThis is lazy and will not \
       evaluate the sequence until the output sequence is consumed.",
      args![
        arg("count", "int").doc("Number of elements to skip from the start of the sequence"),
        arg("sequence", "seq<T>").doc("Sequence to skip elements from"),
      ]
    ),]),
  def("take_while")
    .imp(imp!(take_while_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<T>",
      "Returns a new sequence containing elements from the start of the input sequence until the \
       predicate function returns false.  \n\nThis is lazy and will not evaluate the function \
       until the output sequence is consumed.",
      args![
        arg("fn", "|x: T|: bool")
          .cb(&["Element of the sequence"])
          .doc("Callable with signature `|x|: bool`"),
        arg("sequence", "seq<T>").doc("Sequence to take elements from"),
      ]
    ),]),
  def("skip_while")
    .imp(imp!(skip_while_impl(def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<T>",
      "Returns a new sequence with elements skipped from the start of the input sequence until \
       the predicate function returns false.  \n\nThis is lazy and will not evaluate the function \
       until the output sequence is consumed.",
      args![
        arg("fn", "|x: T|: bool")
          .cb(&["Element of the sequence"])
          .doc("Callable with signature `|x|: bool`"),
        arg("sequence", "seq<T>"),
      ]
    ),]),
  def("chain")
    .imp(imp!(chain_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq",
      "Returns a new sequence that concatenates all input sequences.  \n\nThis is lazy and will \
       not evaluate the sequences until the output sequence is consumed.",
      args![arg("sequences", "seq").doc("Sequence of sequences to chain together"),]
    ),]),
  def("first")
    .imp(imp!(first_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "T | nil",
      "Returns the first element of a sequence, or `Nil` if the sequence is empty.",
      args![arg("sequence", "seq<T>"),]
    ),]),
  def("last")
    .imp(imp!(last_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "T | nil",
      "Returns the last element of a sequence, or `Nil` if the sequence is empty.",
      args![arg("sequence", "seq<T>"),]
    ),]),
  def("append")
    .imp(imp!(append_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .aliases(&["push"])
    .sigs(sigs![sig(
      "seq<T | V>",
      "Appends a value to the end of a sequence, returning a new sequence.  The old sequence is \
       left unchanged.\n\nIf the sequence is not eager (as produced by the `collect` function, an \
       array literal, or similar), it will be collected into memory before this happens.\n\nNote \
       that this isn't very efficient and requires collecting and/or cloning the underlying \
       sequence.  It's better to keep things lazy and use sequences and sequence combinators \
       where possible.",
      args![
        arg("val", "V").doc("The value to add to the end of the sequence"),
        arg("seq", "seq<T>").doc("The sequence to which the value should be added"),
      ]
    ),]),
  def("sort")
    .imp(imp!(sort::sort_impl(ctx, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<T>",
      "Sorts a sequence by key in ascending order.  Ints and floats compare with each other \
       numerically; mixing any other key kinds is an error.  The key function is called once per \
       element.  \n\nThis is NOT lazy and will evaluate the entire sequence immediately and \
       collect all of its elements into memory.",
      args![
        arg("sequence", "seq<T>"),
        arg("by", "<|x: T, ix: int|: any> | nil")
          .cb(&["Element of the sequence", "Its index in the sequence"])
          .default(|| Value::Nil)
          .doc(
            "Key function with signature `|x: T, ix: int|: K`, where `K` is an int, float, \
             string, bool, or a list of those (compared element-wise, so `[primary, secondary]` \
             sorts on multiple keys).  Elements are used as their own keys if omitted."
          ),
        arg("stable", "bool")
          .default(|| Value::Bool(false))
          .doc("If true, elements with equal keys keep their original relative order"),
        arg("desc", "bool")
          .default(|| Value::Bool(false))
          .doc("Sort in descending order"),
      ]
    ),]),
  def("reverse")
    .imp(imp!(reverse_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![
      sig(
        "seq<T>",
        "Returns a new sequence with the elements in reverse order.  \n\nThis is NOT lazy and \
         will evaluate the entire sequence immediately and collect all of its elements into \
         memory.",
        args![arg("sequence", "seq<T>"),]
      ),
      sig(
        "path",
        "Reverses a path's direction: `t` runs the other way, subpath order and every segment \
         flip.",
        args![arg("path", "path")
          .doc("The path to operate on; pen ops take it last so they can be chained with `|`."),]
      ),
    ]),
  def("par_map")
    .imp(builtin_fn!(par_map, |c| {
      par_map::par_map_impl(
        c.ctx,
        c.arg(0).as_callable().unwrap(),
        c.arg(1).as_sequence().unwrap(),
      )
    }))
    .sigs(sigs![sig(
      "seq<B>",
      "Like `map` followed by `collect`, but the items may be computed in parallel on other \
       cores.  Worth it when each item is heavy (hundreds of milliseconds of mesh or path work) \
       and what the function captures is small.\n\nEvery item must be a pure function of its \
       inputs: `randf`/`randi`/`randv` and anything with side effects (`render`, `input_*`, \
       gizmos, ...) are errors inside it.  Use the seeded `srand*` functions for randomness, and \
       return values to render them outside.  `print` is allowed.\n\nThe result is an eager \
       sequence in input order, and is identical however many cores were available.",
      args![
        arg("fn", "|x: A, ix: int|: B")
          .cb(&["Element of the sequence", "Its index in the sequence"])
          .doc("Pure callable with signature `|x: T, ix: int|: y`"),
        arg("sequence", "seq<A>").doc("Sequence to map over; consumed in full up front"),
      ]
    ),]),
  def("collect")
    .imp(imp!(collect_impl(ctx, def_ix, arg_refs, args, kwargs)))
    .sigs(sigs![sig(
      "seq<T>",
      "Makes the sequence eager, collecting all elements into memory.  This will allow the \
       sequence to indexed with `[]`.",
      args![arg("sequence", "seq<T>"),]
    ),]),
];

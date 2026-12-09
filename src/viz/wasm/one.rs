const X: &[FnDef] = &[def("set_sharp_angle_threshold").sigs(sigs![sig(
  "nil",
  "Sets the sharp angle threshold for computing auto-smooth-shaded normals (specified in \
   degrees).  If the angle between two adjacent faces is greater than this angle, the edge will \
   be considered sharp.\n\nThis is a composition-wide directive, not a runtime call: it is read \
   before anything evaluates and applies to every node and tab, wherever it appears in the \
   source.  It must be a top-level statement in the root node of the main tab, take a single \
   literal number, and appear at most once; anything else is an error.  Use per-call kwargs like \
   `compute_normals(mesh, angle)` for finer-grained control.",
  args![
    arg("angle_degrees", "num").doc("The angle at which edges are considered sharp, in degrees"),
  ]
),])];

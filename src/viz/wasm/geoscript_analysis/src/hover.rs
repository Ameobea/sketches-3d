use geoscript::{builtins::fn_defs::FnDef, ty::AbstractType};

use crate::{
  analysis::Analysis,
  format::{builtin_docs, format_arg_type, format_partial_application},
  parse_lenient,
  scope::SymbolDef,
  source_scan, AnalysisCtx, HoverInfo, SymbolKind,
};

fn plain(content: String, line: u32, col: u32, end_col: u32) -> HoverInfo {
  HoverInfo {
    content,
    ty: None,
    detail: None,
    builtin: None,
    active_signature: None,
    start_line: line,
    start_col: col,
    end_line: line,
    end_col,
  }
}

fn builtin(
  name: &str,
  fn_def: &FnDef,
  active_signature: Option<usize>,
  line: u32,
  col: u32,
  end_col: u32,
) -> HoverInfo {
  HoverInfo {
    content: String::new(),
    ty: None,
    detail: None,
    builtin: Some(builtin_docs(name, fn_def)),
    active_signature,
    start_line: line,
    start_col: col,
    end_line: line,
    end_col,
  }
}

fn describe_binding(
  name: &str,
  def: Option<&SymbolDef>,
  ctx: &AnalysisCtx,
  (line, col, end_col): (u32, u32, u32),
) -> HoverInfo {
  let kind = match def.map(|def| def.kind) {
    Some(SymbolKind::ClosureParam) => "parameter",
    Some(SymbolKind::Import) => "import",
    _ => "variable",
  };
  if let Some(AbstractType::PartiallyApplied(paf)) = def.map(|def| &def.ty) {
    let partial = format_partial_application(paf, &ctx.eval_ctx);
    return plain(format!("({kind}) {name}\n\n{partial}"), line, col, end_col);
  }
  let ty = def.and_then(|def| def.ty.display_str());
  let type_suffix = ty.as_ref().map(|s| format!(": {s}")).unwrap_or_default();
  let detail = def.and_then(|def| def.callback.as_ref()).map(|place| {
    let which = match &place.name {
      Some(name) => format!("`{name}`"),
      None => "a parameter".to_owned(),
    };
    let of = format!(
      "{which} of the `{}` callback of `{}`",
      place.arg, place.builtin
    );
    match place.description {
      "" => of,
      description => format!("{of}\n\n{description}"),
    }
  });
  HoverInfo {
    ty,
    detail,
    ..plain(format!("({kind}) {name}{type_suffix}"), line, col, end_col)
  }
}

pub(crate) fn hover(
  ctx: &AnalysisCtx,
  src: &str,
  target_line: u32,
  target_col: u32,
  include_prelude: bool,
  ambient_src: &str,
) -> Option<HoverInfo> {
  let program = parse_lenient(&ctx.eval_ctx, src, include_prelude, ambient_src)?;
  let analysis = Analysis::build(&ctx.eval_ctx, &program);
  let resolve = |sym| {
    ctx
      .eval_ctx
      .interned_symbols
      .with_resolved(sym, |s| s.to_string())
  };

  for def in analysis.all_defs() {
    let (line, col) = ctx.eval_ctx.resolve_loc(def.loc);
    let name = resolve(def.name)?;
    // Each binding carries the location of its own identifier.
    let end_col = col + name.len() as u32;

    if line == target_line && target_col >= col && target_col < end_col {
      return Some(describe_binding(
        &name,
        Some(def),
        ctx,
        (line, col, end_col),
      ));
    }
  }

  // Check function calls (the function name part) before references — both populate an entry
  // at the same loc for builtin call targets, but only the call entry knows which signature
  // matched, so we want it to win.
  for call_info in &analysis.function_calls {
    let (line, col) = ctx.eval_ctx.resolve_loc(call_info.loc);
    let name = resolve(call_info.name)?;
    if line != target_line || target_col < col {
      continue;
    }
    let end_col = source_scan::ident_end_col(src, line, col, name.len() as u32);

    if target_col < end_col {
      if call_info.is_shadowed {
        // Local calls have references too; use their binding's type below.
        continue;
      }
      if let Some((real_name, fn_def)) = ctx.lookup_builtin(&name) {
        return Some(builtin(
          real_name,
          fn_def,
          call_info.matched_sig_ix,
          line,
          col,
          end_col,
        ));
      }
      return Some(plain(format!("(function) {name}"), line, col, end_col));
    }
  }

  // Check references (non-call references to builtins, or references to user variables)
  for sym_ref in analysis.all_refs() {
    let (line, col) = ctx.eval_ctx.resolve_loc(sym_ref.loc);
    let name = resolve(sym_ref.name)?;
    if line != target_line || target_col < col {
      continue;
    }
    let end_col = source_scan::ident_end_col(src, line, col, name.len() as u32);

    if target_col < end_col {
      if sym_ref.resolved_def.is_none() {
        if let Some((real_name, fn_def)) = ctx.lookup_builtin(&name) {
          return Some(builtin(real_name, fn_def, None, line, col, end_col));
        }
      }
      let def = sym_ref.resolved_def.map(|id| analysis.definition(id));
      return Some(describe_binding(&name, def, ctx, (line, col, end_col)));
    }
  }

  hover_kwarg(ctx, &analysis, src, target_line, target_col)
}

/// Hover for a kwarg name inside a builtin call, found by source scanning.
fn hover_kwarg(
  ctx: &AnalysisCtx,
  analysis: &Analysis,
  src: &str,
  target_line: u32,
  target_col: u32,
) -> Option<HoverInfo> {
  let offset = source_scan::line_col_to_offset(src, target_line, target_col)?;
  let (call, kwarg_name) = source_scan::kwarg_at(src, offset)?;
  let callee_loc = source_scan::offset_to_line_col(src, call.callee_offset);
  let shadowed = analysis
    .function_calls
    .iter()
    .any(|c| c.is_shadowed && ctx.eval_ctx.resolve_loc(c.loc) == callee_loc);
  if shadowed {
    return None;
  }
  let (_canonical, fn_def) = ctx.lookup_builtin(&call.fn_name)?;
  let (sig, arg) = fn_def
    .signatures
    .iter()
    .flat_map(|sig| sig.arg_defs.iter().map(move |arg| (sig, arg)))
    .find(|(_, arg)| arg.name == kwarg_name)?;

  let ty = format_arg_type(sig, arg);
  let mut content = format!("(parameter) **{kwarg_name}**: `{ty}`");
  if !arg.description.is_empty() {
    content.push_str(&format!("\n{}", arg.description));
  }
  let (start, end) = source_scan::word_at(src, offset)?;
  let (line, col) = source_scan::offset_to_line_col(src, start);
  Some(plain(content, line, col, col + (end - start) as u32))
}

//! Source formatter. Works on the Pest tree of the preprocessed source (so it can't drift from
//! the grammar), re-attaching the comments Pest drops, and refuses to return output whose parse
//! tree or comment sequence differs from the input's.

mod build;
mod doc;
#[cfg(test)]
mod tests;

use geoscript::{preprocess::preprocess, GSParser, Rule};
use pest::{iterators::Pair, Parser};

pub const DEFAULT_MAX_WIDTH: usize = 100;

#[derive(Debug, Clone, PartialEq)]
pub struct FormatError {
  pub message: String,
  /// The source parses but the formatter couldn't produce equivalent output: a formatter bug.
  pub internal: bool,
}

impl FormatError {
  fn new(message: impl Into<String>) -> Self {
    FormatError {
      message: message.into(),
      internal: false,
    }
  }

  fn internal(message: impl Into<String>) -> Self {
    FormatError {
      message: message.into(),
      internal: true,
    }
  }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Comment {
  pub start: usize,
  pub end: usize,
}

struct Parsed {
  rewritten: String,
  /// Rewritten offsets of the `{` the preprocessor inserted to wrap shorthand closure bodies.
  shorthand_opens: Vec<usize>,
}

fn parse(src: &str) -> Result<Parsed, FormatError> {
  let pre = preprocess(src)
    .map_err(|e| FormatError::new(format!("{} (line {}, col {})", e.message, e.line, e.col)))?;
  let mut shift = 0isize;
  let mut shorthand_opens = Vec::new();
  for e in &pre.edits {
    if e.replacement == "{" {
      shorthand_opens.push((e.original_start as isize + shift) as usize);
    }
    shift += e.replacement.len() as isize - (e.original_end - e.original_start) as isize;
  }
  Ok(Parsed {
    rewritten: pre.rewritten,
    shorthand_opens,
  })
}

fn parse_program(src: &str) -> Result<Pair<'_, Rule>, FormatError> {
  GSParser::parse(Rule::program, src)
    .map_err(|e| FormatError::new(format!("syntax error: {e}")))
    .map(|mut pairs| pairs.next().unwrap())
}

/// Line comments outside string literals, mirroring the preprocessor's lexing.
pub(crate) fn scan_comments(src: &str) -> Vec<Comment> {
  let b = src.as_bytes();
  let mut out = Vec::new();
  let mut i = 0;
  while i < b.len() {
    match b[i] {
      q @ (b'"' | b'\'') => {
        i += 1;
        while i < b.len() && b[i] != q {
          i += if b[i] == b'\\' { 2 } else { 1 };
        }
        i += 1;
      }
      b'/' if b.get(i + 1) == Some(&b'/') => {
        let start = i;
        while i < b.len() && b[i] != b'\n' {
          i += 1;
        }
        let end = start + src[start..i].trim_end().len();
        out.push(Comment { start, end });
      }
      _ => i += 1,
    }
  }
  out
}

/// Structural fingerprint of a parse: rule open/close markers and leaf text, with string
/// literals reduced to their contents so quote normalization compares equal.
fn fingerprint(pair: Pair<Rule>, out: &mut Vec<String>) {
  let rule = pair.as_rule();
  match rule {
    Rule::single_quote_string_literal | Rule::double_quote_string_literal => {
      out.push(format!("str:{}", build::string_contents(pair.as_str())))
    }
    Rule::type_hint | Rule::atom_type_hint | Rule::type_params | Rule::type_alias => {
      out.push(format!(
        "{rule:?}:{}",
        pair.as_str().split_whitespace().collect::<String>()
      ))
    }
    Rule::EOI => {}
    _ => {
      let mut inner = pair.clone().into_inner().peekable();
      if inner.peek().is_none() {
        out.push(format!(
          "{rule:?}:{}",
          pair.as_str().split("//").next().unwrap().trim_end()
        ));
      } else {
        out.push(format!("{rule:?}("));
        inner.for_each(|p| fingerprint(p, out));
        out.push(")".into());
      }
    }
  }
}

fn comment_texts(src: &str) -> Vec<&str> {
  scan_comments(src)
    .iter()
    .map(|c| &src[c.start..c.end])
    .collect()
}

pub fn format_source(src: &str, max_width: usize) -> Result<String, FormatError> {
  let parsed = parse(src)?;
  let program = parse_program(&parsed.rewritten)?;
  let comments = scan_comments(&parsed.rewritten);
  let doc = build::Builder::new(&parsed.rewritten, comments, &parsed.shorthand_opens)
    .program(program.clone());
  let mut out = doc::print(&doc, max_width);
  out.truncate(out.trim_end().len());

  let mut before = Vec::new();
  fingerprint(program, &mut before);
  let reparsed = parse(&out)
    .map_err(|e| FormatError::internal(format!("output fails to preprocess: {}", e.message)))?;
  let reprogram = parse_program(&reparsed.rewritten)
    .map_err(|e| FormatError::internal(format!("output fails to parse: {}", e.message)))?;
  let mut after = Vec::new();
  fingerprint(reprogram, &mut after);
  if before != after {
    let ix = before
      .iter()
      .zip(&after)
      .position(|(a, b)| a != b)
      .unwrap_or(before.len().min(after.len()));
    return Err(FormatError::internal(format!(
      "output parses differently (at {:?} vs {:?})",
      before.get(ix),
      after.get(ix)
    )));
  }
  if comment_texts(src) != comment_texts(&out) {
    return Err(FormatError::internal("comments were lost or reordered"));
  }
  Ok(out)
}

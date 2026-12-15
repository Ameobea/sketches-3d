//! Wadler/Prettier-style document IR and printer.

#[derive(Clone, Debug)]
pub enum Doc {
  Nil,
  Text(String),
  /// A space when flat, a newline when broken.
  Line,
  /// Nothing when flat, a newline when broken.
  SoftLine,
  HardLine,
  /// Forces every enclosing group to break; prints nothing.
  BreakParent,
  Concat(Vec<Doc>),
  Indent(Box<Doc>),
  Group(Box<Doc>, bool),
  /// (broken, flat)
  IfBreak(Box<Doc>, Box<Doc>),
  /// Alternatives tried in order; the last is printed broken if none fits. Doesn't inherit
  /// breaks from its contents, so a hugged trailing block can stay on the opening line.
  Conditional(Vec<Doc>),
  /// Deferred to the end of the line; used for trailing comments.
  LineSuffix(String),
  /// Alternating content / separator; separators break only where the next content won't fit.
  Fill(Vec<Doc>),
}

use Doc::*;

pub fn text(s: impl Into<String>) -> Doc {
  Text(s.into())
}

pub fn concat(v: Vec<Doc>) -> Doc {
  Concat(v)
}

pub fn indent(d: Doc) -> Doc {
  Indent(Box::new(d))
}

pub fn group(d: Doc) -> Doc {
  let broken = d.has_hard();
  Group(Box::new(d), broken)
}

pub fn if_break(broken: Doc, flat: Doc) -> Doc {
  IfBreak(Box::new(broken), Box::new(flat))
}

impl Doc {
  pub fn has_hard(&self) -> bool {
    match self {
      HardLine | BreakParent => true,
      Concat(v) | Fill(v) => v.iter().any(Doc::has_hard),
      Indent(d) => d.has_hard(),
      Group(_, broken) => *broken,
      IfBreak(b, f) => b.has_hard() || f.has_hard(),
      Conditional(alts) => alts[0].has_hard(),
      Nil | Text(_) | Line | SoftLine | LineSuffix(_) => false,
    }
  }

  /// Marks the last group reachable through trailing concat elements as broken.
  pub fn break_last_group(&mut self) -> bool {
    match self {
      Group(_, broken) => {
        *broken = true;
        true
      }
      Concat(v) => v.iter_mut().rev().any(Doc::break_last_group),
      Conditional(alts) => {
        *self = alts.pop().unwrap();
        self.break_last_group()
      }
      _ => false,
    }
  }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
  Flat,
  Break,
}

#[derive(Clone, Copy)]
enum Item<'a> {
  Doc(&'a Doc),
  Fill(&'a [Doc]),
}

type Cmd<'a> = (usize, Mode, Item<'a>);

const INDENT: usize = 2;

fn width(s: &str) -> usize {
  s.chars().count()
}

/// Whether the commands fit in `rem` columns up to the first line break. Without
/// `must_be_flat`, already-broken groups print broken and stop the measurement at their first
/// newline. `rest` is the printer stack, consulted (in its own modes) once `cmds` is exhausted.
fn fits<'a>(
  mut cmds: Vec<(Mode, Item<'a>)>,
  rest: &[Cmd<'a>],
  rem: usize,
  must_be_flat: bool,
) -> bool {
  let mut rem = rem as isize;
  let mut rest_ix = rest.len();
  loop {
    if rem < 0 {
      return false;
    }
    let (mode, item) = match cmds.pop() {
      Some(c) => c,
      None if rest_ix == 0 => return true,
      None => {
        rest_ix -= 1;
        (rest[rest_ix].1, rest[rest_ix].2)
      }
    };
    let doc = match item {
      Item::Fill(parts) => {
        cmds.extend(parts.iter().rev().map(|d| (mode, Item::Doc(d))));
        continue;
      }
      Item::Doc(d) => d,
    };
    match doc {
      Nil | BreakParent | LineSuffix(_) => {}
      Text(s) => match s.find('\n') {
        Some(ix) => return rem >= width(&s[..ix]) as isize,
        None => rem -= width(s) as isize,
      },
      Concat(v) | Fill(v) => cmds.extend(v.iter().rev().map(|d| (mode, Item::Doc(d)))),
      Indent(d) => cmds.push((mode, Item::Doc(d))),
      Group(d, broken) => {
        if must_be_flat && *broken {
          return false;
        }
        cmds.push((if *broken { Mode::Break } else { mode }, Item::Doc(d)));
      }
      Conditional(alts) => {
        let alt = if mode == Mode::Break {
          alts.last().unwrap()
        } else {
          &alts[0]
        };
        cmds.push((mode, Item::Doc(alt)));
      }
      IfBreak(b, f) => cmds.push((mode, Item::Doc(if mode == Mode::Break { b } else { f }))),
      Line => {
        if mode == Mode::Break {
          return true;
        }
        rem -= 1;
      }
      SoftLine => {
        if mode == Mode::Break {
          return true;
        }
      }
      HardLine => return true,
    }
  }
}

pub fn print(doc: &Doc, max_width: usize) -> String {
  let mut out = String::new();
  let mut col = 0usize;
  let mut suffixes: Vec<&str> = Vec::new();
  let mut stack: Vec<Cmd> = vec![(0, Mode::Break, Item::Doc(doc))];

  let newline = |out: &mut String, col: &mut usize, suffixes: &mut Vec<&str>, ind: usize| {
    for s in suffixes.drain(..) {
      out.push_str(s);
    }
    out.truncate(out.trim_end_matches([' ', '\t']).len());
    out.push('\n');
    out.extend(std::iter::repeat_n(' ', ind));
    *col = ind;
  };

  while let Some((ind, mode, item)) = stack.pop() {
    let rem = max_width.saturating_sub(col);
    let doc = match item {
      Item::Fill(parts) => {
        let [content, rest @ ..] = parts else {
          continue;
        };
        let content_fits = fits(vec![(Mode::Flat, Item::Doc(content))], &[], rem, true);
        let content_mode = if content_fits {
          Mode::Flat
        } else {
          Mode::Break
        };
        let [sep, rest @ ..] = rest else {
          stack.push((ind, content_mode, Item::Doc(content)));
          continue;
        };
        if rest.is_empty() {
          stack.push((ind, content_mode, Item::Doc(sep)));
          stack.push((ind, content_mode, Item::Doc(content)));
          continue;
        }
        let pair = vec![
          (Mode::Flat, Item::Doc(&rest[0])),
          (Mode::Flat, Item::Doc(sep)),
          (Mode::Flat, Item::Doc(content)),
        ];
        let sep_mode = if fits(pair, &[], rem, true) {
          Mode::Flat
        } else {
          Mode::Break
        };
        stack.push((ind, mode, Item::Fill(rest)));
        stack.push((ind, sep_mode, Item::Doc(sep)));
        stack.push((ind, content_mode, Item::Doc(content)));
        continue;
      }
      Item::Doc(d) => d,
    };
    match doc {
      Nil | BreakParent => {}
      Text(s) => {
        out.push_str(s);
        col = match s.rfind('\n') {
          Some(ix) => width(&s[ix + 1..]),
          None => col + width(s),
        };
      }
      Concat(v) => stack.extend(v.iter().rev().map(|d| (ind, mode, Item::Doc(d)))),
      Fill(v) => stack.push((ind, mode, Item::Fill(v))),
      Indent(d) => stack.push((ind + INDENT, mode, Item::Doc(d))),
      Group(d, broken) => {
        let flat = mode == Mode::Flat && !broken
          || !broken && fits(vec![(Mode::Flat, Item::Doc(d))], &stack, rem, false);
        stack.push((
          ind,
          if flat { Mode::Flat } else { Mode::Break },
          Item::Doc(d),
        ));
      }
      Conditional(alts) => {
        if mode == Mode::Flat {
          stack.push((ind, Mode::Flat, Item::Doc(&alts[0])));
          continue;
        }
        let last = alts.len() - 1;
        let chosen = (0..last)
          .find(|&i| {
            fits(
              vec![(Mode::Flat, Item::Doc(&alts[i]))],
              &stack,
              rem,
              !alts[i].has_hard(),
            )
          })
          .map_or((Mode::Break, last), |i| (Mode::Flat, i));
        stack.push((ind, chosen.0, Item::Doc(&alts[chosen.1])));
      }
      IfBreak(b, f) => stack.push((
        ind,
        mode,
        Item::Doc(if mode == Mode::Break { b } else { f }),
      )),
      Line if mode == Mode::Flat => {
        out.push(' ');
        col += 1;
      }
      SoftLine if mode == Mode::Flat => {}
      Line | SoftLine | HardLine => newline(&mut out, &mut col, &mut suffixes, ind),
      LineSuffix(s) => suffixes.push(s),
    }
  }
  for s in suffixes {
    out.push_str(s);
  }
  out
}

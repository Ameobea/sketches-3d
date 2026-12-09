//! Type expression syntax shared by hints, `type` aliases and builtin signature strings.
//!
//! ```text
//! bare  := fn | union
//! union := atom ('|' atom)*
//! atom  := '<' bare '>' | ident ('<' bare (',' bare)* '>')?
//! fn    := '|' (param (',' param)*)? '|' ':' atom
//! param := (ident ':')? atom
//! ```
//!
//! Generic arguments must touch their name (`seq<int>`); `seq <int>` is two atoms.  Newlines are
//! only whitespace inside `<...>` or between a function type's pipes.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TypeExpr {
  Name {
    name: String,
    args: Vec<TypeExpr>,
  },
  Union(Vec<TypeExpr>),
  Fn {
    params: Vec<(Option<String>, TypeExpr)>,
    ret: Box<TypeExpr>,
  },
  /// `T: bound`, declaring a type variable inline.  Builtin signature strings only.
  Bounded {
    name: String,
    bound: Box<TypeExpr>,
  },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TypeParam {
  pub name: String,
  pub bound: Option<TypeExpr>,
}

struct Parser<'a> {
  s: &'a [u8],
  i: usize,
  depth: u32,
  inline_bounds: bool,
}

impl Parser<'_> {
  fn peek(&self) -> Option<u8> {
    self.s.get(self.i).copied()
  }

  fn ws(&mut self) {
    while let Some(b) = self.peek() {
      match b {
        b' ' | b'\t' => self.i += 1,
        b'\n' | b'\r' if self.depth > 0 => self.i += 1,
        _ => break,
      }
    }
  }

  fn eat(&mut self, b: u8) -> Option<()> {
    if self.peek() == Some(b) {
      self.i += 1;
      Some(())
    } else {
      None
    }
  }

  fn ident(&mut self) -> Option<String> {
    let start = self.i;
    if !matches!(self.peek()?, b'a'..=b'z' | b'A'..=b'Z' | b'_') {
      return None;
    }
    while matches!(
      self.peek(),
      Some(b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_')
    ) {
      self.i += 1;
    }
    Some(String::from_utf8_lossy(&self.s[start..self.i]).into_owned())
  }

  /// `ident ws ':'`, consumed only when all three are present.
  fn label(&mut self) -> Option<String> {
    let start = self.i;
    let labeled = self.ident().and_then(|name| {
      self.ws();
      self.eat(b':').map(|()| name)
    });
    if labeled.is_none() {
      self.i = start;
    }
    labeled
  }

  fn bare(&mut self) -> Option<TypeExpr> {
    if self.peek() == Some(b'|') {
      return self.fn_ty();
    }
    if self.inline_bounds {
      if let Some(name) = self.label() {
        self.ws();
        return Some(TypeExpr::Bounded {
          name,
          bound: Box::new(self.union()?),
        });
      }
    }
    self.union()
  }

  fn union(&mut self) -> Option<TypeExpr> {
    let mut members = vec![self.atom()?];
    loop {
      let (end, depth) = (self.i, self.depth);
      self.ws();
      let member = self.eat(b'|').and_then(|()| {
        self.ws();
        self.atom()
      });
      match member {
        Some(member) => members.push(member),
        None => {
          (self.i, self.depth) = (end, depth);
          break;
        }
      }
    }
    Some(if members.len() == 1 {
      members.pop().unwrap()
    } else {
      TypeExpr::Union(members)
    })
  }

  fn atom(&mut self) -> Option<TypeExpr> {
    if self.eat(b'<').is_some() {
      self.depth += 1;
      self.ws();
      let inner = self.bare()?;
      self.ws();
      self.eat(b'>')?;
      self.depth -= 1;
      return Some(inner);
    }
    let name = self.ident()?;
    let mut args = Vec::new();
    if self.eat(b'<').is_some() {
      self.depth += 1;
      loop {
        self.ws();
        args.push(self.bare()?);
        self.ws();
        if self.eat(b',').is_none() {
          break;
        }
      }
      self.eat(b'>')?;
      self.depth -= 1;
    }
    Some(TypeExpr::Name { name, args })
  }

  fn fn_ty(&mut self) -> Option<TypeExpr> {
    self.eat(b'|')?;
    self.depth += 1;
    let mut params = Vec::new();
    loop {
      self.ws();
      if self.peek() == Some(b'|') {
        break;
      }
      let label = self.label();
      self.ws();
      params.push((label, self.atom()?));
      self.ws();
      if self.eat(b',').is_none() {
        break;
      }
    }
    self.eat(b'|')?;
    self.depth -= 1;
    self.ws();
    self.eat(b':')?;
    self.ws();
    Some(TypeExpr::Fn {
      params,
      ret: Box::new(self.atom()?),
    })
  }

  fn type_params(&mut self) -> Option<Vec<TypeParam>> {
    self.eat(b'<')?;
    self.depth += 1;
    let mut params = Vec::new();
    loop {
      self.ws();
      let name = self.ident()?;
      self.ws();
      let bound = match self.eat(b':') {
        Some(()) => {
          self.ws();
          Some(self.union()?)
        }
        None => None,
      };
      params.push(TypeParam { name, bound });
      self.ws();
      if self.eat(b',').is_none() {
        break;
      }
    }
    self.eat(b'>')?;
    self.depth -= 1;
    Some(params)
  }
}

fn parser(src: &str, start: usize, inline_bounds: bool) -> Parser<'_> {
  Parser {
    s: src.as_bytes(),
    i: start,
    depth: 0,
    inline_bounds,
  }
}

/// Parses the longest type starting at `start`, returning it with its end offset.  `atom`
/// selects the single-atom form used between closure pipes and in return position.
pub fn parse_prefix(src: &str, start: usize, atom: bool) -> Option<(TypeExpr, usize)> {
  let mut p = parser(src, start, false);
  p.ws();
  let ty = if atom { p.atom() } else { p.bare() }?;
  Some((ty, p.i))
}

/// `<T, U: num>` starting at `start`.
pub fn parse_type_params_prefix(src: &str, start: usize) -> Option<(Vec<TypeParam>, usize)> {
  let mut p = parser(src, start, false);
  let params = p.type_params()?;
  Some((params, p.i))
}

fn parse_all(src: &str, inline_bounds: bool) -> Result<TypeExpr, String> {
  let mut p = parser(src, 0, inline_bounds);
  p.depth = 1;
  p.ws();
  let ty = p.bare();
  p.ws();
  match ty {
    Some(ty) if p.i == src.len() => Ok(ty),
    _ => Err(format!("invalid type `{src}` at offset {}", p.i)),
  }
}

pub fn parse(src: &str) -> Result<TypeExpr, String> {
  parse_all(src, false)
}

/// Builtin signature form: also accepts `T: bound` wherever a bare type is.
pub fn parse_sig(src: &str) -> Result<TypeExpr, String> {
  parse_all(src, true)
}

impl TypeExpr {
  pub fn name(name: &str) -> Self {
    TypeExpr::Name {
      name: name.to_owned(),
      args: Vec::new(),
    }
  }

  /// Replaces each bare name in `params` with the matching entry of `args`.
  pub fn substitute(&self, params: &[String], args: &[TypeExpr]) -> Self {
    let all = |tys: &[TypeExpr]| tys.iter().map(|ty| ty.substitute(params, args)).collect();
    match self {
      TypeExpr::Name { name, args: own } => match params.iter().position(|param| param == name) {
        Some(ix) if own.is_empty() => args[ix].clone(),
        _ => TypeExpr::Name {
          name: name.clone(),
          args: all(own),
        },
      },
      TypeExpr::Union(members) => TypeExpr::Union(all(members)),
      TypeExpr::Fn {
        params: fn_params,
        ret,
      } => TypeExpr::Fn {
        params: fn_params
          .iter()
          .map(|(label, ty)| (label.clone(), ty.substitute(params, args)))
          .collect(),
        ret: Box::new(ret.substitute(params, args)),
      },
      TypeExpr::Bounded { name, bound } => TypeExpr::Bounded {
        name: name.clone(),
        bound: Box::new(bound.substitute(params, args)),
      },
    }
  }

  fn fmt_atom(&self, f: &mut fmt::Formatter) -> fmt::Result {
    match self {
      TypeExpr::Name { .. } => write!(f, "{self}"),
      _ => write!(f, "<{self}>"),
    }
  }
}

impl fmt::Display for TypeExpr {
  fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
    match self {
      TypeExpr::Name { name, args } => {
        f.write_str(name)?;
        if !args.is_empty() {
          f.write_str("<")?;
          for (ix, arg) in args.iter().enumerate() {
            if ix > 0 {
              f.write_str(", ")?;
            }
            write!(f, "{arg}")?;
          }
          f.write_str(">")?;
        }
        Ok(())
      }
      TypeExpr::Union(members) => {
        for (ix, member) in members.iter().enumerate() {
          if ix > 0 {
            f.write_str(" | ")?;
          }
          member.fmt_atom(f)?;
        }
        Ok(())
      }
      TypeExpr::Fn { params, ret } => {
        f.write_str("|")?;
        for (ix, (label, ty)) in params.iter().enumerate() {
          if ix > 0 {
            f.write_str(", ")?;
          }
          if let Some(label) = label {
            write!(f, "{label}: ")?;
          }
          ty.fmt_atom(f)?;
        }
        f.write_str("|: ")?;
        ret.fmt_atom(f)
      }
      TypeExpr::Bounded { name, bound } => write!(f, "{name}: {bound}"),
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn round_trips() {
    for src in [
      "int",
      "int | str",
      "seq<int | str>",
      "seq<seq<vec3>>",
      "|x: int|: int",
      "|int, seq<T>|: vec2",
      "||: nil",
      "|x: <int | float>|: <vec2 | vec3>",
      "|cb: <|x: <int | float>|: <vec2 | vec3>>|: <|y: str|: nil>",
      "<|int|: int> | nil",
      "Cb<int, seq<_>>",
    ] {
      assert_eq!(parse(src).unwrap().to_string(), src);
    }
    assert_eq!(parse("<int>|< str >").unwrap().to_string(), "int | str");
    assert_eq!(
      parse_sig("seq<T: mesh | path>").unwrap().to_string(),
      "seq<T: mesh | path>"
    );
    for src in [
      "",
      "int |",
      "seq<",
      "|x: int|",
      "|x|: a | b extra",
      "seq <int>",
    ] {
      assert!(parse(src).is_err(), "{src}");
    }
  }

  fn rewritten(src: &str) -> String {
    use pest::Parser;
    let pre = crate::preprocess::preprocess(src).unwrap();
    if let Err(err) = crate::GSParser::parse(crate::Rule::program, &pre.rewritten) {
      panic!("{src}\n→ {}\n{err}", pre.rewritten);
    }
    pre.rewritten
  }

  #[test]
  fn hints_aliases_and_type_params_parse() {
    for src in [
      "x: int | str = 3",
      "xs: seq<int | str> = [1, 'a']",
      "type Cb = |x: <int | float>|: <vec2 | vec3>",
      "type Maybe<T> = seq<T> | nil",
      "g = |cb: Cb, n: int|: seq<vec2> { [] }",
      "h = |cb: <|x: <int | float>|: <vec2 | vec3>>|: <|y: str|: nil> { |y| nil }",
      "k = |x: int = 3, y: seq<int> = [1], z: <int | str> = 'a'|: int x + 1",
      "o = xs | filter(<T>|x: T| x) | map(|x: <int | str>| x)",
      "b = {\n  y: seq<int> = [1]\n  y\n}",
      "export e: <|int|: int> | nil = nil",
      // unchanged meanings
      "m = {k: |a| a, j: |a = 1| a + 1, l: 1 < 2, n: <T>|x: T| x}",
      "c = |a, b = if 1 < 2 { 1 } else { 2 }| a < b",
      "r = [1, 2] | map(|x| x < 3) | filter(|x| x > 1 || x < 0)",
      "type = 3\nt = {type: type}\nu = f(type=type)\nv = type == 3",
      "{a: b = 1} = m",
    ] {
      rewritten(src);
    }
    assert_eq!(
      rewritten("f: <|x: int|: int> = |x| x + 1"),
      "f: <|x: int|: int> = |x| {x + 1}"
    );
    assert_eq!(
      rewritten("f: |x: int|: int = |x| x + 1"),
      "f: |x: int|: int = |x| {x + 1}"
    );
    assert_eq!(
      rewritten("m = <T, U: num>|f: <|T|: U>, xs: seq<T>|: seq<U> xs -> f"),
      "m = <T, U: num>|f: <|T|: U>, xs: seq<T>|: seq<U> {xs -> f}"
    );
    assert_eq!(
      rewritten("id = (<T>|x: T| x)(1)"),
      "id = (<T>|x: T| {x})(1)"
    );
  }

  #[test]
  fn prefixes_stop_at_the_type() {
    fn end(src: &str, atom: bool) -> Option<&str> {
      parse_prefix(src, 0, atom).map(|(_, end)| &src[..end])
    }
    assert_eq!(end("int | str = 3", false), Some("int | str"));
    assert_eq!(end("int | str = 3", true), Some("int"));
    assert_eq!(end("seq<int> x < 3", true), Some("seq<int>"));
    assert_eq!(end("|a: int|: int = f", false), Some("|a: int|: int"));
    assert_eq!(end("a | |x| x", false), Some("a"));
    assert_eq!(end("|a| a", false), None);
    assert_eq!(end("|a = 1| a", false), None);
    assert_eq!(end("int\n| str", false), Some("int"));
    let (params, end) = parse_type_params_prefix("<T, U: num>|x: T|", 0).unwrap();
    assert_eq!((params.len(), end), (2, 11));
    assert_eq!(params[1].bound, Some(TypeExpr::name("num")));
  }
}

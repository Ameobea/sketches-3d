use geoscript::Rule;
use pest::iterators::Pair;

use super::{
  doc::{concat, group, if_break, indent, text, Doc, Doc::*},
  Comment,
};

type P<'a> = Pair<'a, Rule>;

/// Chains of this many pipeline operators always break, one stage per line.
const FORCED_CHAIN_OPS: usize = 2;
const PIPE_PREC: u8 = 3;
const RANGE_PREC: u8 = 7;

fn prec(op: Rule) -> u8 {
  match op {
    Rule::or_op | Rule::nullish_op => 1,
    Rule::and_op => 2,
    Rule::pipeline_op | Rule::map_op | Rule::par_map_op => PIPE_PREC,
    Rule::bit_and_op => 4,
    Rule::eq_op | Rule::neq_op => 5,
    Rule::lt_op | Rule::lte_op | Rule::gt_op | Rule::gte_op => 6,
    Rule::range_op | Rule::range_inclusive_op => RANGE_PREC,
    Rule::add_op | Rule::sub_op => 8,
    Rule::mul_op | Rule::div_op | Rule::mod_op => 9,
    r => unreachable!("not a binary operator: {r:?}"),
  }
}

fn collapse_ws(s: &str) -> String {
  s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn start(p: &P) -> usize {
  p.as_span().start()
}

fn end(p: &P) -> usize {
  p.as_span().end()
}

fn only_child<'a>(p: &P<'a>) -> P<'a> {
  p.clone().into_inner().next().unwrap()
}

/// Decoded-quote contents of a string literal, for comparing literals across quote styles.
pub(crate) fn string_contents(lit: &str) -> String {
  let mut out = String::new();
  let mut chars = lit[1..lit.len() - 1].chars();
  while let Some(c) = chars.next() {
    match (c, c == '\\') {
      (_, true) => match chars.next() {
        Some(q @ ('\'' | '"')) => out.push(q),
        Some(e) => {
          out.push('\\');
          out.push(e);
        }
        None => out.push('\\'),
      },
      _ => out.push(c),
    }
  }
  out
}

fn normalize_string(lit: &str) -> String {
  if lit.starts_with('\'') || lit.contains('\'') {
    return lit.to_owned();
  }
  format!("'{}'", lit[1..lit.len() - 1].replace("\\\"", "\""))
}

struct Operand<'a> {
  prefix: Vec<P<'a>>,
  term: P<'a>,
  open_range: Option<P<'a>>,
}

enum Tree {
  Leaf(usize),
  Bin(Box<Tree>, usize, Box<Tree>),
}

/// Operand range `lo..=hi`; splits at the last lowest-precedence op (all ops are left-assoc).
fn build_tree(precs: &[u8], lo: usize, hi: usize) -> Tree {
  if lo == hi {
    return Tree::Leaf(lo);
  }
  let split = (lo..hi).rev().min_by_key(|&k| precs[k]).unwrap();
  Tree::Bin(
    Box::new(build_tree(precs, lo, split)),
    split,
    Box::new(build_tree(precs, split + 1, hi)),
  )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListKind {
  Call,
  Array,
  Map,
}

pub(crate) struct Builder<'a> {
  src: &'a str,
  comments: Vec<Comment>,
  next: usize,
  shorthand_opens: &'a [usize],
}

impl<'a> Builder<'a> {
  pub fn new(src: &'a str, comments: Vec<Comment>, shorthand_opens: &'a [usize]) -> Self {
    Builder {
      src,
      comments,
      next: 0,
      shorthand_opens,
    }
  }

  fn comment_before(&self, pos: usize) -> Option<Comment> {
    self
      .comments
      .get(self.next)
      .filter(|c| c.start < pos)
      .copied()
  }

  fn take_comment(&mut self, c: Comment) -> Doc {
    self.next += 1;
    text(&self.src[c.start..c.end])
  }

  /// Pest spans can end in the whitespace and comments skipped before a failed trailing
  /// optional or repetition.
  fn end_of(&self, p: &P) -> usize {
    let s = start(p);
    let mut e = end(p);
    loop {
      e = s + self.src[s..e].trim_end().len();
      match self.comments.binary_search_by_key(&e, |c| c.end) {
        Ok(i) if self.comments[i].start >= s => e = self.comments[i].start,
        _ => return e,
      }
    }
  }

  fn text_of(&self, p: &P) -> &'a str {
    &self.src[start(p)..self.end_of(p)]
  }

  fn blank_between(&self, a: usize, b: usize) -> bool {
    self.src[a..b].matches('\n').nth(1).is_some()
  }

  /// A comment that ends the line `end` is on, past nothing but separators.
  fn trailing(&mut self, end: usize) -> Option<(Doc, usize)> {
    let c = *self.comments.get(self.next)?;
    let gap = self.src.get(end..c.start)?;
    if !gap
      .bytes()
      .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b',' | b';'))
    {
      return None;
    }
    self.next += 1;
    let suffix = Doc::LineSuffix(format!(" {}", &self.src[c.start..c.end]));
    Some((concat(vec![suffix, BreakParent]), c.end))
  }

  /// Fallback for comments in spots no construct claims: each on its own line before `s`.
  fn tok_at(&mut self, pos: usize, s: impl Into<String>) -> Doc {
    let mut v = Vec::new();
    while let Some(c) = self.comment_before(pos) {
      v.push(self.take_comment(c));
      v.push(HardLine);
    }
    v.push(text(s));
    concat(v)
  }

  fn tok(&mut self, p: &P) -> Doc {
    self.tok_at(start(p), self.text_of(p))
  }

  /// End of a statement's own text: some statement rules swallow a trailing `;` and newlines.
  fn stmt_end(&self, p: &P) -> usize {
    let t = self.text_of(p);
    start(p) + t.strip_suffix(';').map_or(t, str::trim_end).len()
  }

  pub fn program(mut self, p: P) -> Doc {
    let stmts: Vec<P> = p
      .into_inner()
      .filter(|p| p.as_rule() != Rule::EOI)
      .collect();
    self.stmts(&stmts, self.src.len(), false)
  }

  fn stmts(&mut self, stmts: &[P], close: usize, inline: bool) -> Doc {
    let mut v = Vec::new();
    let mut prev_end: Option<usize> = None;
    let own_line_comments =
      |b: &mut Self, v: &mut Vec<Doc>, prev_end: &mut Option<usize>, pos: usize| {
        while let Some(c) = b.comment_before(pos) {
          if let Some(pe) = *prev_end {
            v.push(HardLine);
            if b.blank_between(pe, c.start) {
              v.push(HardLine);
            }
          }
          v.push(b.take_comment(c));
          *prev_end = Some(c.end);
        }
      };
    for (i, s) in stmts.iter().enumerate() {
      own_line_comments(self, &mut v, &mut prev_end, start(s));
      if let Some(pe) = prev_end {
        if inline {
          v.push(text("; "));
        } else {
          v.push(HardLine);
          if self.blank_between(pe, start(s)) {
            v.push(HardLine);
          }
        }
      }
      v.push(self.statement(s, inline));
      // A statement starting with one of these would otherwise continue the previous one.
      if let Some(next) = stmts.get(i + 1) {
        if !inline && matches!(self.src.as_bytes()[start(next)], b'-' | b'+' | b'<' | b'|') {
          v.push(text(";"));
        }
      }
      let mut e = self.stmt_end(s);
      if let Some((d, ce)) = self.trailing(e) {
        v.push(d);
        e = ce;
      }
      prev_end = Some(e);
    }
    own_line_comments(self, &mut v, &mut prev_end, close);
    concat(v)
  }

  fn statement(&mut self, s: &P, inline: bool) -> Doc {
    let mut inner = s.clone().into_inner();
    match s.as_rule() {
      Rule::expr => self.stmt_expr(s, inline),
      Rule::assignment | Rule::export_statement => {
        let mut v = Vec::new();
        if s.as_rule() == Rule::export_statement {
          v.push(self.tok_at(start(s), "export "));
        }
        for c in inner {
          match c.as_rule() {
            Rule::ident => v.push(self.tok(&c)),
            Rule::type_hint => v.push(self.type_hint(&c)),
            _ => {
              v.push(text(" = "));
              v.push(self.stmt_expr(&c, inline));
            }
          }
        }
        concat(v)
      }
      Rule::destructure_assignment => {
        let pat = self.pattern(&inner.next().unwrap());
        let rhs = self.stmt_expr(&inner.next().unwrap(), inline);
        concat(vec![pat, text(" = "), rhs])
      }
      Rule::return_statement | Rule::break_statement => {
        let kw = if s.as_rule() == Rule::return_statement {
          "return"
        } else {
          "break"
        };
        let mut v = vec![self.tok_at(start(s), kw)];
        if let Some(e) = inner.next() {
          v.push(text(" "));
          v.push(self.stmt_expr(&e, inline));
        }
        concat(v)
      }
      Rule::import_statement => {
        let kw = self.tok_at(start(s), "import ");
        let pat = self.pattern(&inner.next().unwrap());
        let from = inner.next().unwrap();
        let from = self.tok_at(start(&from), normalize_string(from.as_str()));
        concat(vec![kw, pat, text(" from "), from])
      }
      Rule::type_alias => {
        let t = self.text_of(s);
        let t = t.strip_suffix(';').unwrap_or(t);
        self.tok_at(start(s), collapse_ws(t))
      }
      r => unreachable!("unexpected statement rule {r:?}"),
    }
  }

  fn type_hint(&mut self, p: &P) -> Doc {
    let ty = only_child(p);
    self.tok_at(start(p), format!(": {}", collapse_ws(self.text_of(&ty))))
  }

  fn stmt_expr(&mut self, p: &P, inline: bool) -> Doc {
    self.expr_at(p, inline, true)
  }

  fn expr(&mut self, p: &P, inline: bool) -> Doc {
    self.expr_at(p, inline, false)
  }

  /// `top`: the expr is a whole statement or assignment value, where long pipelines always break.
  fn expr_at(&mut self, p: &P, inline: bool, top: bool) -> Doc {
    let mut operands: Vec<Operand> = Vec::new();
    let mut ops: Vec<P> = Vec::new();
    let mut prefix = Vec::new();
    for c in p.clone().into_inner() {
      match c.as_rule() {
        Rule::neg_op | Rule::pos_op | Rule::negate_op => prefix.push(c),
        Rule::chained_term => operands.push(Operand {
          prefix: std::mem::take(&mut prefix),
          term: c,
          open_range: None,
        }),
        Rule::open_range_op => operands.last_mut().unwrap().open_range = Some(c),
        _ => ops.push(c),
      }
    }
    let precs: Vec<u8> = ops.iter().map(|o| prec(o.as_rule())).collect();
    let tree = build_tree(&precs, 0, operands.len() - 1);
    self.tree(&tree, &operands, &ops, &precs, inline, top)
  }

  #[allow(clippy::too_many_arguments)]
  fn tree(
    &mut self,
    t: &Tree,
    operands: &[Operand],
    ops: &[P],
    precs: &[u8],
    inline: bool,
    top: bool,
  ) -> Doc {
    let (lhs, k0) = match t {
      Tree::Leaf(i) => return self.operand(&operands[*i], inline),
      Tree::Bin(l, k, _) => (l, *k),
    };
    let p = precs[k0];
    let mut head = &**lhs;
    let mut rest = vec![t];
    while let Tree::Bin(l, k, _) = head {
      if precs[*k] != p {
        break;
      }
      rest.push(head);
      head = l;
    }
    rest.reverse();
    let head_node = head;
    let head = self.tree(head, operands, ops, precs, inline, false);

    if p == RANGE_PREC {
      let mut v = vec![head];
      for node in rest {
        let Tree::Bin(_, k, r) = node else {
          unreachable!()
        };
        v.push(self.tok(&ops[*k]));
        v.push(self.tree(r, operands, ops, precs, inline, false));
      }
      return concat(v);
    }

    let operand_end = |b: &Self, o: &Operand| b.end_of(o.open_range.as_ref().unwrap_or(&o.term));
    let operand_start = |o: &Operand| start(o.prefix.first().unwrap_or(&o.term));
    let author_broke = !inline
      && rest.iter().any(|n| {
        let Tree::Bin(_, k, _) = n else {
          unreachable!()
        };
        self.src[operand_end(self, &operands[*k])..operand_start(&operands[*k + 1])].contains('\n')
      });
    let forced = author_broke || top && !inline && p == PIPE_PREC && rest.len() >= FORCED_CHAIN_OPS;
    let mut tail = Vec::new();
    let mut had_comments = false;
    let mut last_rhs = Nil;
    for node in &rest {
      let Tree::Bin(_, k, r) = node else {
        unreachable!()
      };
      let op = &ops[*k];
      let mut hard = forced || self.ends_with_shorthand(&operands[*k]);
      if let Some((d, _)) = self.trailing(operand_end(self, &operands[*k])) {
        tail.push(d);
        had_comments = true;
      }
      while let Some(c) = self.comment_before(start(op)) {
        tail.push(HardLine);
        tail.push(self.take_comment(c));
        had_comments = true;
      }
      hard |= had_comments;
      tail.push(match (inline, hard) {
        (true, _) => text(" "),
        (_, true) => HardLine,
        _ => Line,
      });
      tail.push(self.tok(op));
      tail.push(text(" "));
      last_rhs = self.tree(r, operands, ops, precs, inline, false);
      tail.push(last_rhs.clone());
    }
    let single = rest.len() == 1 && !forced && !inline && !had_comments;
    let Tree::Bin(_, k, r) = rest[0] else {
      unreachable!()
    };
    let bracketed = |t: &Tree| matches!(t, Tree::Leaf(i) if self.ends_in_bracket(&operands[*i]));
    let hug_last = single
      && last_rhs.has_hard()
      && !head.has_hard()
      && bracketed(r)
      && !self.ends_with_shorthand(&operands[*k]);
    let hug_head =
      single && !hug_last && p != PIPE_PREC && !last_rhs.has_hard() && bracketed(head_node);
    let op_text = tail[tail.len() - 3].clone();
    let chain = group(concat(vec![head.clone(), indent(concat(tail))]));
    if hug_last {
      let hugged = concat(vec![head, text(" "), op_text, text(" "), last_rhs]);
      return Doc::Conditional(vec![hugged, chain]);
    }
    let head_hard = head.has_hard();
    let mut broken_head = head;
    if hug_head && broken_head.break_last_group() {
      let hugged = concat(vec![broken_head, text(" "), op_text, text(" "), last_rhs]);
      return Doc::Conditional(if head_hard {
        vec![hugged, chain]
      } else {
        vec![chain.clone(), hugged, chain]
      });
    }
    chain
  }

  /// A bare closure with a block body, call, array or map: something that can open on the
  /// line it starts on and close on a later one.
  fn ends_in_bracket(&self, o: &Operand) -> bool {
    if !o.prefix.is_empty() || o.open_range.is_some() || o.term.clone().into_inner().count() != 1 {
      return false;
    }
    let atom = only_child(&only_child(&o.term));
    match atom.as_rule() {
      Rule::closure => !self.is_shorthand(&atom),
      Rule::func_call | Rule::array_literal | Rule::map_literal => true,
      _ => false,
    }
  }

  /// A shorthand body runs to the end of its line, so whatever follows it must start a new one.
  fn ends_with_shorthand(&self, o: &Operand) -> bool {
    if o.open_range.is_some() || o.term.clone().into_inner().count() != 1 {
      return false;
    }
    let atom = only_child(&only_child(&o.term));
    atom.as_rule() == Rule::closure && self.is_shorthand(&atom)
  }

  fn is_shorthand(&self, closure: &P) -> bool {
    let body = closure.clone().into_inner().last().unwrap();
    self.shorthand_opens.binary_search(&start(&body)).is_ok()
  }

  fn operand(&mut self, o: &Operand, inline: bool) -> Doc {
    let mut v: Vec<Doc> = o.prefix.iter().map(|p| self.tok(p)).collect();
    let mut parts = o.term.clone().into_inner();
    v.push(self.atom(&only_child(&parts.next().unwrap()), inline));
    for postfix in parts {
      let pf = only_child(&postfix);
      match pf.as_rule() {
        Rule::static_field_access => {
          let field = only_child(&pf);
          v.push(self.tok_at(start(&pf), "."));
          v.push(self.tok(&field));
        }
        _ => {
          v.push(self.tok_at(start(&pf), "["));
          for (i, e) in pf.clone().into_inner().enumerate() {
            if i > 0 {
              v.push(text(", "));
            }
            v.push(self.expr(&e, false));
          }
          v.push(text("]"));
        }
      }
    }
    if let Some(r) = &o.open_range {
      v.push(self.tok(r));
    }
    concat(v)
  }

  fn atom(&mut self, p: &P, inline: bool) -> Doc {
    match p.as_rule() {
      Rule::map_literal => self.list(p, ListKind::Map, inline),
      Rule::array_literal => self.list(p, ListKind::Array, inline),
      Rule::func_call => self.list(p, ListKind::Call, inline),
      Rule::closure => self.closure(p, inline),
      Rule::block_expr => self.atom_block(p, inline),
      Rule::if_expression => self.if_expr(p, inline),
      Rule::single_quote_string_literal | Rule::double_quote_string_literal => {
        self.tok_at(start(p), normalize_string(p.as_str()))
      }
      Rule::expr => {
        let open = self.tok_at(start(p), "(");
        concat(vec![open, self.expr(p, false), text(")")])
      }
      Rule::fn_arg_default_val => self.atom(&only_child(p), inline),
      _ => self.tok(p),
    }
  }

  /// `{`, indented statements, `}`, and whether the source broke after `{`; ungrouped so an
  /// `if` chain can break all its blocks together.
  fn block_parts(&mut self, p: &P, inline: bool) -> (Doc, Doc, Doc, bool) {
    let stmts: Vec<P> = p.clone().into_inner().collect();
    let close = end(p) - 1;
    let open = self.tok_at(start(p), "{");
    if stmts.is_empty() && self.comment_before(close).is_none() {
      return (open, Nil, text("}"), false);
    }
    let force =
      !inline && self.src[start(p) + 1..stmts.first().map_or(close, start)].contains('\n');
    let body = self.stmts(&stmts, close, inline);
    if inline {
      return (concat(vec![open, text(" ")]), body, text(" }"), false);
    }
    (
      open,
      indent(concat(vec![Line, body])),
      concat(vec![Line, text("}")]),
      force,
    )
  }

  fn if_expr(&mut self, p: &P, inline: bool) -> Doc {
    let mut v = Vec::new();
    let mut force = false;
    let mut push_block = |b: &mut Self, v: &mut Vec<Doc>, blk: &P| {
      let (open, body, close, f) = b.block_parts(blk, inline);
      force |= f;
      v.extend([text(" "), open, body, close]);
    };
    for c in p.clone().into_inner() {
      match c.as_rule() {
        Rule::expr => {
          v.push(self.tok_at(start(p), "if "));
          v.push(self.expr(&c, inline));
        }
        Rule::block_expr => push_block(self, &mut v, &c),
        Rule::else_if_expr => {
          let mut inner = c.clone().into_inner();
          v.push(self.tok_at(start(&c), " else if "));
          v.push(self.expr(&inner.next().unwrap(), inline));
          push_block(self, &mut v, &inner.next().unwrap());
        }
        _ => {
          v.push(self.tok_at(start(&c), " else"));
          push_block(self, &mut v, &only_child(&c));
        }
      }
    }
    if force {
      v.push(BreakParent);
    }
    group(concat(v))
  }

  fn closure(&mut self, p: &P, inline: bool) -> Doc {
    let mut v = Vec::new();
    for c in p.clone().into_inner() {
      match c.as_rule() {
        Rule::type_params => v.push(self.tok_at(start(&c), collapse_ws(self.text_of(&c)))),
        Rule::fn_def_arg_list => {
          let open = self.tok_at(start(&c), "|");
          let mut params = Vec::new();
          for (i, arg) in c.clone().into_inner().enumerate() {
            if i > 0 {
              params.extend([text(","), if inline { text(" ") } else { Line }]);
            }
            for part in arg.into_inner() {
              match part.as_rule() {
                Rule::atom_type_hint => params.push(self.type_hint(&part)),
                Rule::fn_arg_default_val => {
                  params.push(text(" = "));
                  params.push(self.atom(&part, false));
                }
                _ => params.push(self.pattern(&part)),
              }
            }
          }
          v.push(if params.is_empty() || inline {
            concat(vec![open, concat(params), text("|")])
          } else {
            // No trailing comma: the grammar doesn't allow one in a parameter list.
            group(concat(vec![
              open,
              indent(concat(vec![SoftLine, concat(params)])),
              SoftLine,
              text("|"),
            ]))
          });
        }
        Rule::atom_type_hint => v.push(self.type_hint(&c)),
        _ if self.is_shorthand(p) => {
          v.push(text(" "));
          v.push(self.statement(&only_child(&c), true));
        }
        _ => {
          v.push(text(" "));
          v.push(self.atom_block(&c, inline));
        }
      }
    }
    concat(v)
  }

  fn atom_block(&mut self, p: &P, inline: bool) -> Doc {
    let (open, body, close, force) = self.block_parts(p, inline);
    group(concat(vec![
      open,
      body,
      close,
      if force { BreakParent } else { Nil },
    ]))
  }

  fn pattern(&mut self, p: &P) -> Doc {
    match p.as_rule() {
      Rule::array_destructure | Rule::map_destructure => {
        let map = p.as_rule() == Rule::map_destructure;
        let mut v = vec![self.tok_at(start(p), if map { "{ " } else { "[" })];
        for (i, e) in p.clone().into_inner().enumerate() {
          if i > 0 {
            v.push(text(", "));
          }
          v.push(self.pattern(&e));
        }
        if v.len() == 1 {
          return text(if map { "{}" } else { "[]" });
        }
        v.push(text(if map { " }" } else { "]" }));
        concat(v)
      }
      Rule::destructure_default => {
        let mut inner = p.clone().into_inner();
        let name = self.tok(&inner.next().unwrap());
        concat(vec![
          name,
          text(" = "),
          self.expr(&inner.next().unwrap(), false),
        ])
      }
      Rule::map_destructure_elem => self.pattern(&only_child(p)),
      Rule::map_destructure_kv => {
        let mut inner = p.clone().into_inner();
        let key = self.tok(&inner.next().unwrap());
        concat(vec![key, text(": "), self.pattern(&inner.next().unwrap())])
      }
      _ => self.tok(p),
    }
  }

  /// The sole term of an expr with no operators or postfixes.
  fn sole_atom<'b>(e: &P<'b>) -> Option<P<'b>> {
    let mut inner = e.clone().into_inner();
    let ct = inner.next()?;
    if inner.next().is_some()
      || ct.as_rule() != Rule::chained_term
      || ct.clone().into_inner().count() != 1
    {
      return None;
    }
    Some(only_child(&only_child(&ct)))
  }

  fn arg_value<'b>(item: &P<'b>) -> P<'b> {
    let v = match item.as_rule() {
      Rule::arg => only_child(item),
      _ => item.clone(),
    };
    match v.as_rule() {
      Rule::keyword_arg => v.into_inner().nth(1).unwrap(),
      _ => v,
    }
  }

  fn is_block_closure(&self, item: &P) -> bool {
    let v = Self::arg_value(item);
    v.as_rule() == Rule::expr
      && Self::sole_atom(&v).is_some_and(|a| a.as_rule() == Rule::closure && !self.is_shorthand(&a))
  }

  fn is_huggable(&self, item: &P) -> bool {
    let v = Self::arg_value(item);
    v.as_rule() == Rule::expr
      && Self::sole_atom(&v).is_some_and(|a| match a.as_rule() {
        Rule::closure => !self.is_shorthand(&a),
        Rule::array_literal | Rule::map_literal => true,
        _ => false,
      })
  }

  /// Literals, identifiers and calls of only those: elements packed several per line.
  fn is_simple(e: &P) -> bool {
    if e.as_rule() != Rule::expr {
      return false;
    }
    let mut inner = e.clone().into_inner();
    let mut first = inner.next();
    if first.as_ref().is_some_and(|f| f.as_rule() == Rule::neg_op) {
      first = inner.next();
    }
    let Some(ct) = first.filter(|ct| ct.as_rule() == Rule::chained_term) else {
      return false;
    };
    if inner.next().is_some() || ct.clone().into_inner().count() != 1 {
      return false;
    }
    let atom = only_child(&only_child(&ct));
    match atom.as_rule() {
      Rule::func_call => atom.into_inner().skip(1).all(|a| {
        let a = only_child(&a);
        a.as_rule() == Rule::expr
          && Self::is_simple(&a)
          && Self::sole_atom(&a).is_none_or(|t| t.as_rule() != Rule::func_call)
      }),
      Rule::float
      | Rule::int
      | Rule::hex_int
      | Rule::ident
      | Rule::bool_literal
      | Rule::nil_literal => true,
      Rule::single_quote_string_literal | Rule::double_quote_string_literal => true,
      _ => false,
    }
  }

  fn list_item(&mut self, item: &P, inline: bool) -> Doc {
    match item.as_rule() {
      Rule::arg => {
        let c = only_child(item);
        if c.as_rule() == Rule::keyword_arg {
          let mut kv = c.into_inner();
          let name = self.tok(&kv.next().unwrap());
          concat(vec![name, text("="), self.expr(&kv.next().unwrap(), false)])
        } else {
          self.expr(&c, false)
        }
      }
      Rule::array_splat | Rule::map_splat => {
        let star = self.tok_at(start(item), "*");
        concat(vec![star, self.expr(&only_child(item), inline)])
      }
      Rule::map_kv => {
        let mut kv = item.clone().into_inner();
        let key = kv.next().unwrap();
        let key = match key.as_rule() {
          Rule::map_computed_key => {
            let open = self.tok_at(start(&key), "[");
            concat(vec![open, self.expr(&only_child(&key), false), text("]")])
          }
          Rule::ident => self.tok(&key),
          _ => self.tok_at(start(&key), normalize_string(key.as_str())),
        };
        concat(vec![
          key,
          text(": "),
          self.expr(&kv.next().unwrap(), inline),
        ])
      }
      _ => self.expr(item, false),
    }
  }

  fn list(&mut self, p: &P, kind: ListKind, inline: bool) -> Doc {
    let mut inner = p.clone().into_inner().peekable();
    let open = match kind {
      ListKind::Call => {
        let s = inner.next().unwrap();
        self.tok(&s)
      }
      ListKind::Array => self.tok_at(start(p), "["),
      ListKind::Map => self.tok_at(start(p), "{"),
    };
    let close_str = match kind {
      ListKind::Call => ")",
      ListKind::Array => "]",
      ListKind::Map => "}",
    };
    let items: Vec<P> = inner.collect();
    let close = end(p) - 1;
    let open_end = items.first().map_or(close, start);
    if items.is_empty() && self.comment_before(close).is_none() {
      return concat(vec![open, text(close_str)]);
    }
    let open_end_src = match kind {
      ListKind::Call => start(p) + p.as_str().find('(').unwrap() + 1,
      _ => start(p) + 1,
    };
    // Maps can't break inside a shorthand body: only `(`/`[` let it continue past a newline.
    let inline = inline && kind == ListKind::Map;
    let force = !inline && self.src[open_end_src..open_end].contains('\n');

    let mut docs = Vec::with_capacity(items.len());
    let mut blank_before = Vec::with_capacity(items.len());
    let mut had_comments = false;
    let mut prev_end = open_end_src;
    for item in &items {
      let mut v = Vec::new();
      let first = self
        .comment_before(start(item))
        .map_or(start(item), |c| c.start);
      blank_before.push(self.blank_between(prev_end, first));
      while let Some(c) = self.comment_before(start(item)) {
        v.push(self.take_comment(c));
        v.push(HardLine);
        had_comments = true;
      }
      v.push(self.list_item(item, inline));
      prev_end = self.end_of(item);
      if let Some((d, ce)) = self.trailing(prev_end) {
        v.push(d);
        prev_end = ce;
        had_comments = true;
      }
      docs.push(concat(v));
    }
    let mut dangling = Vec::new();
    while let Some(c) = self.comment_before(close) {
      dangling.push(HardLine);
      dangling.push(self.take_comment(c));
      had_comments = true;
    }

    let line = || {
      if kind == ListKind::Map {
        Line
      } else {
        SoftLine
      }
    };
    if inline {
      let mut v = vec![open, text(" ")];
      for (i, d) in docs.into_iter().enumerate() {
        if i > 0 {
          v.push(text(", "));
        }
        v.push(d);
      }
      v.extend([text(" "), text(close_str)]);
      return concat(v);
    }

    let fill = kind == ListKind::Array
      && items.len() > 1
      && !had_comments
      && items.iter().all(Self::is_simple);
    let body = if fill {
      let mut parts = Vec::new();
      for (i, d) in docs.iter().enumerate() {
        if i > 0 {
          parts.push(concat(vec![text(","), Line]));
        }
        parts.push(d.clone());
      }
      Doc::Fill(parts)
    } else {
      let mut v = Vec::new();
      for (i, d) in docs.iter().enumerate() {
        if i > 0 {
          v.push(text(","));
          v.push(Line);
          if blank_before[i] {
            v.push(if_break(SoftLine, Nil));
          }
        }
        v.push(d.clone());
      }
      concat(v)
    };
    let mut expanded = group(concat(vec![
      open.clone(),
      indent(concat(vec![line(), body])),
      if_break(text(","), Nil),
      concat(dangling),
      line(),
      text(close_str),
      if force { BreakParent } else { Nil },
    ]));
    if kind != ListKind::Call || force || had_comments {
      return expanded;
    }

    let n = items.len();
    let hug_ix = if n >= 2
      && self.is_block_closure(&items[0])
      && !items[1..].iter().any(|i| self.is_block_closure(i))
    {
      0
    } else if self.is_huggable(&items[n - 1])
      && !items[..n - 1].iter().any(|i| self.is_block_closure(i))
      || n == 1
        && Self::sole_atom(&Self::arg_value(&items[0]))
          .is_some_and(|a| a.as_rule() == Rule::func_call)
    {
      n - 1
    } else {
      return expanded;
    };
    if docs
      .iter()
      .enumerate()
      .any(|(i, d)| i != hug_ix && d.has_hard())
    {
      return expanded;
    }
    let joined = |docs: Vec<Doc>| {
      let mut v = vec![open.clone()];
      for (i, d) in docs.into_iter().enumerate() {
        if i > 0 {
          v.push(text(", "));
        }
        v.push(d);
      }
      v.push(text(close_str));
      concat(v)
    };
    let mut hugged = docs.clone();
    hugged[hug_ix].break_last_group();
    expanded.break_last_group();
    Doc::Conditional(vec![joined(docs), joined(hugged), expanded])
  }
}

/**
 * Adapted from the Rust Lezer grammar to work around the range/float ambiguity:
 * https://github.com/lezer-parser/rust/blob/41493cbd5190c72212908cb66c372f4ae3a13cd1/src/tokens.js#L1
 */

import { ExternalTokenizer } from '@lezer/lr';
import {
  Float,
  OpenRange,
  TightLBrack,
  TightLParen,
  TypeAtom,
  TypeBare,
  TypeKw,
  TypeParams,
} from './geoscript.terms';

const Dot = 46;
const LBrack = 91;
const LParen = 40;
const Space = 32;
const Tab = 9;
const LF = 10;
const CR = 13;

const isNum = (ch: number) => ch >= 48 && ch <= 57;

const isNum_ = (ch: number) => isNum(ch) || ch == 95;

export const literalTokens = new ExternalTokenizer((input, _stack) => {
  if (!isNum(input.next)) {
    return;
  }

  let isFloat = false;
  do {
    input.advance();
  } while (isNum_(input.next));
  if (input.next == Dot) {
    isFloat = true;
    input.advance();
    if (isNum(input.next)) {
      do {
        input.advance();
      } while (isNum_(input.next));
    } else if (input.next == Dot || input.next > 0x7f || /\w/.test(String.fromCharCode(input.next))) {
      return;
    }
  }

  if (isFloat) {
    input.acceptToken(Float);
  }
});

const isOperandStart = (ch: number, next: number) =>
  /[\w@([{"']/.test(String.fromCharCode(ch)) ||
  ch == 43 ||
  (ch == 45 && next != 62) ||
  (ch == 33 && next != 61);

export const openRangeTokens = new ExternalTokenizer((input) => {
  if (input.next != Dot || input.peek(1) != Dot) return;
  let i = 2;
  if (input.peek(i) == 61) return;
  while (true) {
    const ch = input.peek(i);
    if (ch == Space || ch == Tab || ch == LF || ch == CR) i++;
    else if (ch == 47 && input.peek(i + 1) == 47) {
      while (input.peek(i) >= 0 && input.peek(i) != LF) i++;
    } else break;
  }
  if (!isOperandStart(input.peek(i), input.peek(i + 1))) input.acceptToken(OpenRange, 2);
});

// Diverges from the Pest runtime: Pest rejects `arr [0]` outright, but here we
// accept single-line whitespace before `[`/`(` to keep editor highlighting forgiving.
// Newlines are still hard separators (matching the runtime's `\n[`/`\n(` preprocessor).
// `stack.canShift` prevents emitting where these tokens aren't valid (e.g. `(` at the
// start of a function arg, which should begin a `ParenthesizedExpr`).
export const tightPostfixTokens = new ExternalTokenizer((input, stack) => {
  const ch = input.next;
  if (ch !== LBrack && ch !== LParen) return;
  let offset = -1;
  while (true) {
    const prev = input.peek(offset);
    if (prev < 0) return; // start of input
    if (prev === LF || prev === CR) return;
    if (prev !== Space && prev !== Tab) break;
    offset -= 1;
  }
  if (ch === LBrack && stack.canShift(TightLBrack)) {
    input.acceptToken(TightLBrack, 1);
  } else if (ch === LParen && stack.canShift(TightLParen)) {
    input.acceptToken(TightLParen, 1);
  }
});

const Pipe = 124;
const Lt = 60;
const Gt = 62;
const Colon = 58;
const Comma = 44;
const Eq = 61;

const isIdentStart = (ch: number) => (ch >= 97 && ch <= 122) || (ch >= 65 && ch <= 90) || ch == 95;
const isIdentChar = (ch: number) => isIdentStart(ch) || isNum(ch);

/**
 * Scanner for the type grammar of `type_expr.rs`, over offsets relative to the token start.
 * Each method returns the offset after what it matched, or -1.  `words` counts identifiers
 * and brackets, so a type that is a single name (which the grammar takes as an `Identifier`)
 * can be told apart.
 */
class TypeScanner {
  depth = 0;
  words = 0;

  constructor(private peek: (offset: number) => number) {}

  ws(i: number): number {
    while (true) {
      const ch = this.peek(i);
      if (ch == Space || ch == Tab || (this.depth > 0 && (ch == LF || ch == CR))) i++;
      else return i;
    }
  }

  ident(i: number): number {
    if (!isIdentStart(this.peek(i))) return -1;
    while (isIdentChar(this.peek(i))) i++;
    this.words++;
    return i;
  }

  /** `ident ws ':'`, or `i` unchanged when there is no label. */
  label(i: number): number {
    const words = this.words;
    const end = this.ident(i);
    const colon = end < 0 ? -1 : this.ws(end);
    if (colon >= 0 && this.peek(colon) == Colon) return colon + 1;
    this.words = words;
    return i;
  }

  bare(i: number): number {
    return this.peek(i) == Pipe ? this.fn(i) : this.union(i);
  }

  union(i: number): number {
    let end = this.atom(i);
    while (end >= 0) {
      const { depth, words } = this;
      const pipe = this.ws(end);
      const next = this.peek(pipe) == Pipe ? this.atom(this.ws(pipe + 1)) : -1;
      if (next < 0) {
        this.depth = depth;
        this.words = words;
        break;
      }
      end = next;
    }
    return end;
  }

  /** `open inner (',' inner)* '>'` with `i` at the opening bracket. */
  bracketed(i: number, inner: (i: number) => number, list: boolean): number {
    this.depth++;
    this.words += 2;
    i++;
    while (true) {
      i = inner(this.ws(i));
      if (i < 0) return -1;
      i = this.ws(i);
      if (!list || this.peek(i) != Comma) break;
      i++;
    }
    if (this.peek(i) != Gt) return -1;
    this.depth--;
    return i + 1;
  }

  atom(i: number): number {
    if (this.peek(i) == Lt) return this.bracketed(i, j => this.bare(j), false);
    const end = this.ident(i);
    return end >= 0 && this.peek(end) == Lt ? this.bracketed(end, j => this.bare(j), true) : end;
  }

  fn(i: number): number {
    this.depth++;
    this.words += 2;
    i = this.ws(i + 1);
    while (this.peek(i) != Pipe) {
      i = this.atom(this.ws(this.label(i)));
      if (i < 0) return -1;
      i = this.ws(i);
      if (this.peek(i) != Comma) break;
      i = this.ws(i + 1);
    }
    if (this.peek(i) != Pipe) return -1;
    this.depth--;
    i = this.ws(i + 1);
    return this.peek(i) == Colon ? this.atom(this.ws(i + 1)) : -1;
  }

  typeParams(i: number): number {
    if (this.peek(i) != Lt) return -1;
    const param = (j: number) => {
      const end = this.ident(j);
      const colon = end < 0 ? -1 : this.ws(end);
      return colon >= 0 && this.peek(colon) == Colon ? this.union(this.ws(colon + 1)) : end;
    };
    return this.bracketed(i, param, true);
  }
}

const isAssign = (peek: (offset: number) => number, i: number) => peek(i) == Eq && peek(i + 1) != Eq;

export const typeTokens = new ExternalTokenizer(
  (input, stack) => {
    const [kw, params, bare, atom] = [TypeKw, TypeParams, TypeBare, TypeAtom].map(term => stack.canShift(term));
    if (!kw && !params && !bare && !atom) return;
    const peek = (offset: number) => input.peek(offset);
    const scanner = new TypeScanner(peek);
    const inlineWs = (i: number) => {
      while (peek(i) == Space || peek(i) == Tab) i++;
      return i;
    };

    // `type Name =` or `type Name<`; anything else is the identifier `type`
    if (kw && [116, 121, 112, 101].every((ch, i) => peek(i) == ch) && inlineWs(4) > 4 && !isIdentChar(peek(-1))) {
      const name = scanner.ident(inlineWs(4));
      const after = name < 0 ? -1 : inlineWs(name);
      if (after >= 0 && (peek(after) == Lt || isAssign(peek, after))) {
        input.acceptToken(TypeKw, 4);
        return;
      }
    }

    if (params && input.next == Lt) {
      const end = scanner.typeParams(0);
      // a closure's prefix is followed by its `|`, an alias's by `=`
      const after = end < 0 ? -1 : inlineWs(end);
      if (after >= 0 && (peek(after) == Pipe || isAssign(peek, after))) input.acceptToken(TypeParams, end);
      return;
    }

    if (!bare && !atom) return;
    const end = bare ? scanner.bare(0) : scanner.atom(0);
    if (end < 0 || scanner.words < 2) return;
    let prev = -1;
    while (peek(prev) == Space || peek(prev) == Tab) prev--;
    // `name: T` is only a hint when an assignment follows; otherwise it is a map entry
    if (bare && peek(prev) == Colon && !isAssign(peek, inlineWs(end))) return;
    input.acceptToken(bare ? TypeBare : TypeAtom, end);
  },
  { contextual: true }
);

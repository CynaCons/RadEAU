//! TR-027 display filter expressions (SRS_trace_view §2a): a Wireshark-flavoured
//! filter over Trace rows. This is the core's parser and evaluator (file mode,
//! `trace_query {filter}`); `src/runtime/filterExpr.ts` is the UI's for the
//! ring. Both pass the one corpus `fixtures/filter-corpus.json`: the same
//! rows match, and a bad expression gives the same message at the same
//! position (counted in characters from 0).
//!
//! Grammar, loosest first:
//!
//! ```text
//! expr    := and (("||" | "or") and)*
//! and     := unary (("&&" | "and") unary)*
//! unary   := ("!" | "not") unary | "(" expr ")" | test
//! test    := name [op value | "in" "{" value ([","] value)* "}"]
//! op      := == != < <= > >= eq ne lt le gt ge contains matches
//! value   := "text" | word | 123 | 0x7B | 10.0.0.1 | 10.0.0.0/8 | 02:00:00:00:00:01
//! ```
//!
//! A bare protocol name (`someip`, `doip`, `arp`, …) tests the Protocol
//! class; a bare field tests that the row has it. A comparison on a field the
//! row lacks is false (`!=` included), so `!(f == v)` is the way to say "not
//! v or absent". Text comparisons ignore case.
use std::fmt;

use regex::{Regex, RegexBuilder};
use serde::Serialize;

use crate::codes::*;
use crate::frame::GenFrame;
use crate::rows::{protocol_label, row_protocol};

/// A rejected expression: what is wrong and where (character offset from 0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FilterError {
    pub message: String,
    pub pos: usize,
}

impl fmt::Display for FilterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at column {}", self.message, self.pos + 1)
    }
}

fn err<T>(message: impl Into<String>, pos: usize) -> Result<T, FilterError> {
    Err(FilterError {
        message: message.into(),
        pos,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Proto,
    Dir,
    Len,
    Name,
    Info,
    Src,
    Dst,
    Addr,
    Sport,
    Dport,
    Port,
    Vlan,
    SomeipService,
    SomeipMethod,
    SomeipSession,
    SomeipType,
    SomeipRc,
    DoipType,
    DoipSa,
    DoipTa,
    UdsSid,
    UdsNrc,
    CanId,
    CanChannel,
    CanFd,
    CanDlc,
    CanError,
    CanName,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Integer values.
    Num,
    /// An integer with a name (`someip.type`): numbers or names.
    NumEnum,
    /// A fixed set of names (`proto`, `dir`).
    StrEnum,
    /// Free text (`name`, `info`).
    Text,
    /// IPv4 / MAC addresses, or their text.
    Addr,
}

fn kind(f: Field) -> Kind {
    match f {
        Field::Proto | Field::Dir => Kind::StrEnum,
        Field::Name | Field::Info | Field::CanName => Kind::Text,
        Field::Src | Field::Dst | Field::Addr => Kind::Addr,
        Field::SomeipType => Kind::NumEnum,
        _ => Kind::Num,
    }
}

enum Lookup {
    Field(Field),
    Proto(u8),
    Ip,
    Uds,
}

/// Field names (with their Wireshark-style aliases) and protocol names.
fn lookup(word: &str) -> Option<Lookup> {
    use Field::*;
    let f = match word {
        "proto" | "protocol" => Proto,
        "dir" | "direction" => Dir,
        "len" | "frame.len" => Len,
        "name" => Name,
        "info" => Info,
        "src" | "ip.src" => Src,
        "dst" | "ip.dst" => Dst,
        "addr" | "ip.addr" => Addr,
        "sport" | "udp.srcport" | "tcp.srcport" => Sport,
        "dport" | "udp.dstport" | "tcp.dstport" => Dport,
        "port" | "udp.port" | "tcp.port" => Port,
        "vlan" | "vlan.id" => Vlan,
        "someip.service" | "someip.serviceid" => SomeipService,
        "someip.method" | "someip.methodid" => SomeipMethod,
        "someip.session" | "someip.sessionid" => SomeipSession,
        "someip.type" | "someip.messagetype" => SomeipType,
        "doip.type" | "doip.payload_type" => DoipType,
        "doip.sa" | "doip.source_address" => DoipSa,
        "doip.ta" | "doip.target_address" => DoipTa,
        "uds.sid" => UdsSid,
        "uds.nrc" => UdsNrc,
        "can.id" => CanId,
        "can.channel" => CanChannel,
        "can.fd" | "canfd" => CanFd,
        "can.dlc" | "can.len" => CanDlc,
        "can.error" => CanError,
        "can.name" => CanName,
        "someip.rc" | "someip.returncode" => SomeipRc,
        "ip" => return Some(Lookup::Ip),
        "uds" => return Some(Lookup::Uds),
        other => {
            return (0..PROTO_COUNT)
                .find(|&p| normalize_proto(protocol_label(p)) == other)
                .map(Lookup::Proto)
        }
    };
    Some(Lookup::Field(f))
}

const PROTO_COUNT: u8 = 31;

/// `SOME/IP` → `someip`, `gPTP` → `gptp`: how protocol names compare.
fn normalize_proto(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '/' | '-' | ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Contains,
    Matches,
}

fn word_op(w: &str) -> Option<Cmp> {
    Some(match w {
        "eq" => Cmp::Eq,
        "ne" => Cmp::Ne,
        "lt" => Cmp::Lt,
        "le" => Cmp::Le,
        "gt" => Cmp::Gt,
        "ge" => Cmp::Ge,
        "contains" => Cmp::Contains,
        "matches" => Cmp::Matches,
        _ => return None,
    })
}

const KEYWORDS: &[&str] = &[
    "and", "or", "not", "in", "eq", "ne", "lt", "le", "gt", "ge", "contains", "matches",
];

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    LParen,
    RParen,
    LBrace,
    RBrace,
    Comma,
    Op(Cmp),
    Not,
    And,
    Or,
    Word(String),
    Str(String),
    End,
}

#[derive(Clone, Debug)]
struct Token {
    tok: Tok,
    pos: usize,
    /// As typed, for messages.
    text: String,
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '/' | '-')
}

fn lex(chars: &[char]) -> Result<Vec<Token>, FilterError> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let next = chars.get(i + 1).copied();
        let two = |tok: Tok, text: &str| Token {
            tok,
            pos: i,
            text: text.into(),
        };
        let (token, width) = match (c, next) {
            ('(', _) => (two(Tok::LParen, "("), 1),
            (')', _) => (two(Tok::RParen, ")"), 1),
            ('{', _) => (two(Tok::LBrace, "{"), 1),
            ('}', _) => (two(Tok::RBrace, "}"), 1),
            (',', _) => (two(Tok::Comma, ","), 1),
            ('=', Some('=')) => (two(Tok::Op(Cmp::Eq), "=="), 2),
            ('!', Some('=')) => (two(Tok::Op(Cmp::Ne), "!="), 2),
            ('<', Some('=')) => (two(Tok::Op(Cmp::Le), "<="), 2),
            ('>', Some('=')) => (two(Tok::Op(Cmp::Ge), ">="), 2),
            ('<', _) => (two(Tok::Op(Cmp::Lt), "<"), 1),
            ('>', _) => (two(Tok::Op(Cmp::Gt), ">"), 1),
            ('!', _) => (two(Tok::Not, "!"), 1),
            ('&', Some('&')) => (two(Tok::And, "&&"), 2),
            ('|', Some('|')) => (two(Tok::Or, "||"), 2),
            ('=', _) => return err("unexpected '=', use '=='", i),
            ('&', _) => return err("unexpected '&', use '&&'", i),
            ('|', _) => return err("unexpected '|', use '||'", i),
            ('"', _) => {
                let mut j = i + 1;
                let mut s = String::new();
                loop {
                    match chars.get(j) {
                        None => return err("unterminated text", i),
                        Some('"') => break,
                        Some('\\') if j + 1 < chars.len() => {
                            s.push(chars[j + 1]);
                            j += 2;
                        }
                        Some(&ch) => {
                            s.push(ch);
                            j += 1;
                        }
                    }
                }
                let text: String = chars[i..=j].iter().collect();
                (
                    Token {
                        tok: Tok::Str(s),
                        pos: i,
                        text,
                    },
                    j + 1 - i,
                )
            }
            _ if is_word_char(c) => {
                let mut j = i;
                while j < chars.len() && is_word_char(chars[j]) {
                    j += 1;
                }
                let text: String = chars[i..j].iter().collect();
                let lower = text.to_ascii_lowercase();
                let tok = match lower.as_str() {
                    "and" => Tok::And,
                    "or" => Tok::Or,
                    "not" => Tok::Not,
                    w => word_op(w).map_or_else(|| Tok::Word(text.clone()), Tok::Op),
                };
                (Token { tok, pos: i, text }, j - i)
            }
            _ => return err(format!("unexpected character '{c}'"), i),
        };
        out.push(token);
        i += width;
    }
    out.push(Token {
        tok: Tok::End,
        pos: chars.len(),
        text: String::new(),
    });
    Ok(out)
}

/// A literal as written.
#[derive(Clone, Debug)]
enum Lit {
    Num(u64),
    Text(String),
    Ip { addr: u32, prefix: u8 },
    Mac(u64),
}

const MAX_NUMBER: u64 = 0xFFFF_FFFF;

fn parse_ipv4(w: &str) -> Option<(u32, u8)> {
    let (addr, prefix) = match w.split_once('/') {
        Some((a, p)) => {
            if p.is_empty() || p.len() > 2 || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let p: u8 = p.parse().ok()?;
            if p > 32 {
                return None;
            }
            (a, p)
        }
        None => (w, 32),
    };
    let parts: Vec<&str> = addr.split('.').collect();
    if parts.len() != 4 {
        return None;
    }
    let mut v = 0u32;
    for part in parts {
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let octet: u32 = part.parse().ok()?;
        if octet > 255 {
            return None;
        }
        v = (v << 8) | octet;
    }
    Some((v, prefix))
}

fn parse_mac(w: &str) -> Option<u64> {
    let parts: Vec<&str> = w.split([':', '-']).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut v = 0u64;
    for part in parts {
        if part.len() != 2 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        v = (v << 8) | u64::from_str_radix(part, 16).ok()?;
    }
    Some(v)
}

fn is_ident(w: &str) -> bool {
    let mut chars = w.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn classify_word(w: &str, pos: usize) -> Result<Lit, FilterError> {
    let lower = w.to_ascii_lowercase();
    let number = |digits: &str, radix: u32| -> Result<Lit, FilterError> {
        match u64::from_str_radix(digits, radix) {
            Ok(n) if n <= MAX_NUMBER => Ok(Lit::Num(n)),
            _ => err("number out of range", pos),
        }
    };
    if let Some(hex) = lower.strip_prefix("0x") {
        if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return number(hex, 16);
        }
    }
    if lower.bytes().all(|b| b.is_ascii_digit()) {
        return number(&lower, 10);
    }
    if let Some((addr, prefix)) = parse_ipv4(&lower) {
        return Ok(Lit::Ip { addr, prefix });
    }
    if let Some(mac) = parse_mac(&lower) {
        return Ok(Lit::Mac(mac));
    }
    if is_ident(w) {
        return Ok(Lit::Text(w.to_string()));
    }
    err(format!("invalid value '{w}'"), pos)
}

/// A checked value to compare with.
#[derive(Debug)]
enum Val {
    Num(u64),
    /// Lower-cased.
    Text(String),
    /// `Text` normalised as a protocol name.
    Proto(String),
    Ip {
        addr: u32,
        mask: u32,
    },
    Mac(u64),
}

#[derive(Debug)]
enum Expr {
    Or(Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Proto(u8),
    HasIp,
    Has(Field),
    Cmp(Field, Cmp, Val),
    In(Field, Vec<Val>),
    Contains(Field, String),
    Matches(Field, Regex),
}

/// A compiled filter expression.
#[derive(Debug)]
pub struct FilterExpr {
    expr: Expr,
    uses_text: bool,
}

/// The row text fields the core has: the Name and Type columns of
/// `trace_query` rows (`rows::frame_row`).
pub struct RowText<'a> {
    pub name: &'a str,
    pub info: &'a str,
}

/// Longest expression, in characters (the UI's bar holds as many).
const MAX_EXPR_CHARS: usize = 2_000;
/// Deepest `!` / `(` nesting: the parser and evaluator recurse on it.
const MAX_NESTING: usize = 64;

struct Parser {
    toks: Vec<Token>,
    at: usize,
    uses_text: bool,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.toks[self.at]
    }

    fn bump(&mut self) -> Token {
        let t = self.toks[self.at].clone();
        if self.at + 1 < self.toks.len() {
            self.at += 1;
        }
        t
    }

    fn or(&mut self) -> Result<Expr, FilterError> {
        let mut left = self.and()?;
        while self.peek().tok == Tok::Or {
            self.bump();
            let right = self.and()?;
            left = Expr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<Expr, FilterError> {
        let mut left = self.unary()?;
        while self.peek().tok == Tok::And {
            self.bump();
            let right = self.unary()?;
            left = Expr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, FilterError> {
        let t = self.bump();
        if matches!(t.tok, Tok::Not | Tok::LParen) {
            self.depth += 1;
            if self.depth > MAX_NESTING {
                return err("expression nested too deeply", t.pos);
            }
        }
        match t.tok {
            Tok::Not => {
                let inner = self.unary()?;
                self.depth -= 1;
                Ok(Expr::Not(Box::new(inner)))
            }
            Tok::LParen => {
                let inner = self.or()?;
                let close = self.peek().clone();
                if close.tok != Tok::RParen {
                    return err("expected ')'", close.pos);
                }
                self.bump();
                self.depth -= 1;
                Ok(inner)
            }
            Tok::Word(w) => self.test(&w, t.pos),
            _ => err("expected a field, protocol or '('", t.pos),
        }
    }

    fn test(&mut self, word: &str, pos: usize) -> Result<Expr, FilterError> {
        let lower = word.to_ascii_lowercase();
        if KEYWORDS.contains(&lower.as_str()) {
            return err("expected a field, protocol or '('", pos);
        }
        let found = match lookup(&lower) {
            Some(found) => found,
            None => return err(format!("unknown field or protocol '{word}'"), pos),
        };
        let next = self.peek().clone();
        let is_in = matches!(&next.tok, Tok::Word(w) if w.eq_ignore_ascii_case("in"));
        let op = match next.tok {
            Tok::Op(op) => Some(op),
            _ => None,
        };
        let field = match found {
            Lookup::Field(f) => f,
            Lookup::Proto(p) if op.is_none() && !is_in => return Ok(Expr::Proto(p)),
            Lookup::Ip if op.is_none() && !is_in => return Ok(Expr::HasIp),
            Lookup::Uds if op.is_none() && !is_in => return Ok(Expr::Has(Field::UdsSid)),
            _ => return err(format!("'{word}' takes no comparison"), next.pos),
        };
        if matches!(field, Field::Name | Field::Info | Field::CanName) {
            self.uses_text = true;
        }
        if is_in {
            self.bump();
            return self.set(field, word);
        }
        let Some(op) = op else {
            return Ok(Expr::Has(field));
        };
        self.bump();
        let v = self.bump();
        let lit = match &v.tok {
            Tok::Str(s) => Lit::Text(s.clone()),
            Tok::Word(w) => classify_word(w, v.pos)?,
            _ => return err(format!("expected a value after '{}'", next.text), v.pos),
        };
        self.check(field, word, op, &next, lit, v.pos)
    }

    fn set(&mut self, field: Field, word: &str) -> Result<Expr, FilterError> {
        let open = self.bump();
        if open.tok != Tok::LBrace {
            return err("expected '{' after 'in'", open.pos);
        }
        let mut vals = Vec::new();
        loop {
            let t = self.bump();
            let lit = match &t.tok {
                Tok::RBrace if vals.is_empty() => return err("empty set", t.pos),
                Tok::RBrace => break,
                Tok::Comma if !vals.is_empty() => continue,
                Tok::Str(s) => Lit::Text(s.clone()),
                Tok::Word(w) => classify_word(w, t.pos)?,
                Tok::End => return err("expected '}'", t.pos),
                _ => return err("expected a value or '}'", t.pos),
            };
            vals.push(equality_val(field, word, lit, t.pos)?);
        }
        Ok(Expr::In(field, vals))
    }

    fn check(
        &mut self,
        field: Field,
        word: &str,
        op: Cmp,
        op_tok: &Token,
        lit: Lit,
        vpos: usize,
    ) -> Result<Expr, FilterError> {
        let k = kind(field);
        let op_text = &op_tok.text;
        match op {
            Cmp::Eq | Cmp::Ne => Ok(Expr::Cmp(field, op, equality_val(field, word, lit, vpos)?)),
            Cmp::Lt | Cmp::Le | Cmp::Gt | Cmp::Ge => match (k, lit) {
                (Kind::Num | Kind::NumEnum, Lit::Num(n)) => Ok(Expr::Cmp(field, op, Val::Num(n))),
                (Kind::Num | Kind::NumEnum, _) => err(format!("'{op_text}' needs a number"), vpos),
                (Kind::Addr, Lit::Ip { addr, prefix: 32 }) => Ok(Expr::Cmp(
                    field,
                    op,
                    Val::Ip {
                        addr,
                        mask: u32::MAX,
                    },
                )),
                (Kind::Addr, _) => err(format!("'{op_text}' needs a single IPv4 address"), vpos),
                _ => err(
                    format!("'{op_text}' does not apply to '{word}'"),
                    op_tok.pos,
                ),
            },
            Cmp::Contains | Cmp::Matches => {
                if k == Kind::Num {
                    return err(
                        format!("'{op_text}' does not apply to '{word}'"),
                        op_tok.pos,
                    );
                }
                let Lit::Text(text) = lit else {
                    return err(format!("'{op_text}' needs text"), vpos);
                };
                if op == Cmp::Contains {
                    return Ok(Expr::Contains(field, text.to_lowercase()));
                }
                match compile_regex(&text) {
                    Ok(re) => Ok(Expr::Matches(field, re)),
                    Err(why) => err(why, vpos),
                }
            }
        }
    }
}

/// Why a `matches` pattern is refused (both parsers, the same words).
const REGEX_INVALID: &str = "invalid regular expression";
const REGEX_NESTED: &str = "nested repetition in regular expression";
const REGEX_COSTLY: &str = "too many repetitions in regular expression";
/// Open-ended repetitions (`*`, `+`, `{n,}`, `{n,m}` with m > n + 1) per
/// pattern, at most: k of them that overlap cost the UI's backtracking
/// engine about len^(k+1) steps on a row that does not match.
const REGEX_MAX_OPEN: u32 = 2;
/// Repetitions of any kind (`?` and `{n,n+1}` too) per pattern, at most.
const REGEX_MAX_VARIABLE: u32 = 4;
/// Groups deeper than this are refused (the `regex` crate stops at 250).
const REGEX_MAX_DEPTH: usize = 32;
/// The sum of the `{n,m}` counts of a pattern, at most.
const REGEX_MAX_COUNTS: u32 = 1_000;

/// Which engine a portable pattern is written out for.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
enum Dialect {
    /// The `regex` crate (this file).
    Rust,
    /// ECMAScript with the `iu` flags (`filterExpr.ts`).
    Js,
}

/// TR-027: the one regular expression dialect both parsers accept, checked
/// and written out for one engine so both match the same text: literals,
/// `.` `^` `$` `|`, `(…)` and `(?:…)`, classes with ranges, the escapes
/// `\d \w \s` (ASCII; `\D \W \S` outside classes), `\b \B`, `\t \n \r \f \v`,
/// `\xHH`, `\uHHHH` and escaped metacharacters, and the quantifiers `* + ?
/// {n} {n,} {n,m}` (optionally lazy). Everything else (look-around,
/// back-references, named groups, flags, POSIX classes, class set
/// operations, `\p{…}`, …) is refused: one engine or the other reads it
/// differently or not at all. A repeated group that holds a repetition or
/// an alternation (`(a+)+`, `(a|ab)*`) is refused too, and so is a pattern
/// with more than two open-ended or four variable repetitions: the UI's
/// backtracking engine takes exponential or high polynomial time on them,
/// on its UI thread (the core's engine cannot, but both parsers agree).
fn portable_regex(pattern: &str, dialect: Dialect) -> Result<String, &'static str> {
    fn hex(chars: &[char], at: usize, n: usize) -> Option<u32> {
        let digits = chars.get(at..at + n)?;
        if !digits.iter().all(char::is_ascii_hexdigit) {
            return None;
        }
        u32::from_str_radix(&digits.iter().collect::<String>(), 16).ok()
    }
    fn digits(chars: &[char], i: &mut usize) -> Option<u32> {
        let start = *i;
        while chars.get(*i).is_some_and(char::is_ascii_digit) {
            *i += 1;
        }
        if *i == start || *i - start > 4 {
            return None;
        }
        chars[start..*i].iter().collect::<String>().parse().ok()
    }
    /// One code point written as an escape both engines read.
    fn code(out: &mut String, cp: u32, dialect: Dialect) {
        match dialect {
            Dialect::Rust => out.push_str(&format!("\\x{{{cp:X}}}")),
            Dialect::Js => out.push_str(&format!("\\u{{{cp:X}}}")),
        }
    }
    /// An escape that stands for one character: its code point.
    fn char_escape(chars: &[char], i: &mut usize, class: bool) -> Option<u32> {
        let e = *chars.get(*i)?;
        *i += 1;
        let cp = match e {
            't' => 0x09,
            'n' => 0x0A,
            'v' => 0x0B,
            'f' => 0x0C,
            'r' => 0x0D,
            'x' => {
                let v = hex(chars, *i, 2)?;
                *i += 2;
                v
            }
            'u' => {
                let v = hex(chars, *i, 4)?;
                *i += 4;
                if (0xD800..=0xDFFF).contains(&v) {
                    return None;
                }
                v
            }
            '\\' | '.' | '^' | '$' | '|' | '?' | '*' | '+' | '(' | ')' | '[' | ']' | '{' | '}'
            | '/' => u32::from(e),
            '-' if class => u32::from(e),
            _ => {
                *i -= 1;
                return None;
            }
        };
        Some(cp)
    }
    const DIGIT: &str = "0-9";
    const WORD: &str = "0-9A-Za-z_";
    const SPACE: &str = "\\t\\n\\x0B\\x0C\\r ";

    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len() + 16);
    // Per open group: holds a quantifier or '|'.
    let mut risky: Vec<bool> = vec![false];
    // The last thing written can take a quantifier; `Some(r)` when it is a
    // group (holding a repetition or alternation when `r`).
    let mut atom = false;
    let mut group: Option<bool> = None;
    let mut counts = 0u32;
    let (mut open, mut variable) = (0u32, 0u32);
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        i += 1;
        match c {
            '\\' => {
                group = None;
                atom = true;
                match chars.get(i) {
                    Some('d') => out.push_str("[0-9]"),
                    Some('D') => out.push_str("[^0-9]"),
                    Some('w') => out.push_str("[0-9A-Za-z_]"),
                    Some('W') => out.push_str("[^0-9A-Za-z_]"),
                    Some('s') => out.push_str(&format!("[{SPACE}]")),
                    Some('S') => out.push_str(&format!("[^{SPACE}]")),
                    Some(&b @ ('b' | 'B')) => {
                        out.push_str(match (dialect, b) {
                            (Dialect::Rust, 'b') => "(?-u:\\b)",
                            (Dialect::Rust, _) => "(?-u:\\B)",
                            (Dialect::Js, 'b') => "\\b",
                            (Dialect::Js, _) => "\\B",
                        });
                        atom = false;
                    }
                    _ => {
                        let cp = char_escape(&chars, &mut i, false).ok_or(REGEX_INVALID)?;
                        code(&mut out, cp, dialect);
                        continue;
                    }
                }
                i += 1;
            }
            '[' => {
                out.push('[');
                if chars.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                let mut items = 0;
                loop {
                    let Some(&k) = chars.get(i) else {
                        return Err(REGEX_INVALID);
                    };
                    i += 1;
                    // A single character of the class, or a class escape.
                    let single = match k {
                        ']' if items > 0 => break,
                        ']' | '[' => return Err(REGEX_INVALID),
                        '&' | '-' | '~' if chars.get(i) == Some(&k) => return Err(REGEX_INVALID),
                        '-' if items > 0 && chars.get(i) != Some(&']') => {
                            return Err(REGEX_INVALID)
                        }
                        '\\' => match chars.get(i) {
                            Some(&e @ ('d' | 'w' | 's')) => {
                                i += 1;
                                out.push_str(match e {
                                    'd' => DIGIT,
                                    'w' => WORD,
                                    _ => SPACE,
                                });
                                items += 1;
                                if chars.get(i) == Some(&'-') && chars.get(i + 1) != Some(&']') {
                                    return Err(REGEX_INVALID);
                                }
                                continue;
                            }
                            _ => char_escape(&chars, &mut i, true).ok_or(REGEX_INVALID)?,
                        },
                        _ => u32::from(k),
                    };
                    items += 1;
                    code(&mut out, single, dialect);
                    // A range `a-z` (a `-` before `]` is literal).
                    if chars.get(i) == Some(&'-') && chars.get(i + 1).is_some_and(|n| *n != ']') {
                        i += 1;
                        let end = match chars[i] {
                            '\\' => {
                                i += 1;
                                char_escape(&chars, &mut i, true).ok_or(REGEX_INVALID)?
                            }
                            '[' | ']' => return Err(REGEX_INVALID),
                            '-' | '&' | '~' if chars.get(i + 1) == Some(&chars[i]) => {
                                return Err(REGEX_INVALID)
                            }
                            e => {
                                i += 1;
                                u32::from(e)
                            }
                        };
                        if end < single {
                            return Err(REGEX_INVALID);
                        }
                        out.push('-');
                        code(&mut out, end, dialect);
                    }
                }
                out.push(']');
                atom = true;
                group = None;
            }
            '(' => {
                if chars.get(i) == Some(&'?') {
                    if chars.get(i + 1) != Some(&':') {
                        return Err(REGEX_INVALID);
                    }
                    i += 2;
                    out.push_str("(?:");
                } else {
                    out.push('(');
                }
                risky.push(false);
                if risky.len() > REGEX_MAX_DEPTH + 1 {
                    return Err(REGEX_INVALID);
                }
                atom = false;
                group = None;
            }
            ')' => {
                if risky.len() < 2 {
                    return Err(REGEX_INVALID);
                }
                let r = risky.pop().unwrap_or(false);
                if let Some(parent) = risky.last_mut() {
                    *parent |= r;
                }
                out.push(')');
                atom = true;
                group = Some(r);
            }
            '|' => {
                if let Some(top) = risky.last_mut() {
                    *top = true;
                }
                out.push('|');
                atom = false;
                group = None;
            }
            '*' | '+' | '?' | '{' => {
                if !atom {
                    return Err(REGEX_INVALID);
                }
                // (repeats more than once, open-ended, variable)
                let (repeats, open_ended, varies) = match c {
                    '{' => {
                        let n = digits(&chars, &mut i).ok_or(REGEX_INVALID)?;
                        let m = if chars.get(i) == Some(&',') {
                            i += 1;
                            if chars.get(i) == Some(&'}') {
                                None
                            } else {
                                Some(digits(&chars, &mut i).ok_or(REGEX_INVALID)?)
                            }
                        } else {
                            Some(n)
                        };
                        if chars.get(i) != Some(&'}') || m.is_some_and(|m| m < n) {
                            return Err(REGEX_INVALID);
                        }
                        i += 1;
                        counts += m.unwrap_or(n).max(n);
                        if counts > REGEX_MAX_COUNTS {
                            return Err(REGEX_INVALID);
                        }
                        out.push_str(&match m {
                            Some(m) if m == n => format!("{{{n}}}"),
                            Some(m) => format!("{{{n},{m}}}"),
                            None => format!("{{{n},}}"),
                        });
                        (
                            m.is_none_or(|m| m > 1),
                            m.is_none_or(|m| m > n + 1),
                            m != Some(n),
                        )
                    }
                    '?' => {
                        out.push('?');
                        (false, false, true)
                    }
                    _ => {
                        out.push(c);
                        (true, true, true)
                    }
                };
                if chars.get(i) == Some(&'?') {
                    out.push('?');
                    i += 1;
                }
                if repeats && group == Some(true) {
                    return Err(REGEX_NESTED);
                }
                open += u32::from(open_ended);
                variable += u32::from(varies);
                if open > REGEX_MAX_OPEN || variable > REGEX_MAX_VARIABLE {
                    return Err(REGEX_COSTLY);
                }
                if let Some(top) = risky.last_mut() {
                    *top = true;
                }
                atom = false;
                group = None;
            }
            '}' | ']' => return Err(REGEX_INVALID),
            '.' => {
                out.push_str(match dialect {
                    Dialect::Rust => "[^\\n\\r\\x{2028}\\x{2029}]",
                    Dialect::Js => ".",
                });
                atom = true;
                group = None;
            }
            '^' | '$' => {
                out.push(c);
                atom = false;
                group = None;
            }
            _ => {
                code(&mut out, u32::from(c), dialect);
                atom = true;
                group = None;
            }
        }
    }
    if risky.len() != 1 {
        return Err(REGEX_INVALID);
    }
    Ok(out)
}

fn compile_regex(pattern: &str) -> Result<Regex, &'static str> {
    let portable = portable_regex(pattern, Dialect::Rust)?;
    RegexBuilder::new(&portable)
        .case_insensitive(true)
        .size_limit(8 << 20)
        .build()
        .map_err(|_| REGEX_INVALID)
}

fn equality_val(field: Field, word: &str, lit: Lit, pos: usize) -> Result<Val, FilterError> {
    match (kind(field), lit) {
        (Kind::Num, Lit::Num(n)) | (Kind::NumEnum, Lit::Num(n)) => Ok(Val::Num(n)),
        (Kind::Num, _) => err(format!("'{word}' compares with numbers"), pos),
        (Kind::NumEnum, Lit::Text(t)) => Ok(Val::Text(t.to_lowercase())),
        (Kind::NumEnum, _) => err(format!("'{word}' compares with numbers or names"), pos),
        (Kind::StrEnum, Lit::Text(t)) if field == Field::Proto => {
            Ok(Val::Proto(normalize_proto(&t)))
        }
        (Kind::StrEnum | Kind::Text, Lit::Text(t)) => Ok(Val::Text(t.to_lowercase())),
        (Kind::StrEnum | Kind::Text, _) => err(format!("'{word}' compares with text"), pos),
        (Kind::Addr, Lit::Ip { addr, prefix }) => {
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - u32::from(prefix))
            };
            Ok(Val::Ip {
                addr: addr & mask,
                mask,
            })
        }
        (Kind::Addr, Lit::Mac(m)) => Ok(Val::Mac(m)),
        (Kind::Addr, Lit::Text(t)) => Ok(Val::Text(t.to_lowercase())),
        (Kind::Addr, Lit::Num(_)) => err(format!("'{word}' compares with addresses or text"), pos),
    }
}

/// Parses `src` into a filter, or names what is wrong and where.
pub fn parse(src: &str) -> Result<FilterExpr, FilterError> {
    let chars: Vec<char> = src.chars().collect();
    if chars.len() > MAX_EXPR_CHARS {
        return err(
            format!("expression longer than {MAX_EXPR_CHARS} characters"),
            MAX_EXPR_CHARS,
        );
    }
    let toks = lex(&chars)?;
    let mut p = Parser {
        toks,
        at: 0,
        uses_text: false,
        depth: 0,
    };
    let expr = p.or()?;
    let rest = p.peek();
    if rest.tok != Tok::End {
        return err(format!("unexpected '{}'", rest.text), rest.pos);
    }
    Ok(FilterExpr {
        expr,
        uses_text: p.uses_text,
    })
}

const PORT_CLASSES: &[u8] = &[
    PROTO_UDP, PROTO_TCP, PROTO_DHCP, PROTO_DNS, PROTO_NTP, PROTO_SSDP, PROTO_HTTP, PROTO_TLS,
    PROTO_SSH, PROTO_SCTP, PROTO_TFTP, PROTO_SNMP,
];

/// SOME/IP message type on the wire, from the row's type code.
fn someip_wire_type(base: u8) -> Option<(u64, &'static str)> {
    Some(match base {
        SOMEIP_TY_REQUEST => (0x00, "request"),
        SOMEIP_TY_REQUEST_NO_RETURN => (0x01, "requestnoreturn"),
        SOMEIP_TY_NOTIFICATION => (0x02, "notification"),
        SOMEIP_TY_RESPONSE => (0x80, "response"),
        SOMEIP_TY_ERROR => (0x81, "error"),
        _ => return None,
    })
}

/// DoIP payload type (ISO 13400) from the row's type code.
fn doip_payload_type(ty: u8) -> Option<u64> {
    match ty {
        0..=8 => Some(u64::from(ty)),
        9..=12 => Some(0x4001 + u64::from(ty - 9)),
        13..=15 => Some(0x8001 + u64::from(ty - 13)),
        _ => None,
    }
}

fn uds_sid(f: &GenFrame) -> Option<u64> {
    (f.proto == PROTO_DOIP && f.msg_type == DOIP_TY_DIAG && f.session >= 0)
        .then_some(f.session as u64)
}

/// Integer values of a field (two for `port`); empty when the row lacks it.
fn nums(field: Field, f: &GenFrame) -> Vec<u64> {
    let ports = PORT_CLASSES.contains(&f.proto);
    let someip = f.proto == PROTO_SOMEIP || f.proto == PROTO_SD;
    let doip = f.proto == PROTO_DOIP;
    let one = |cond: bool, v: u64| if cond { vec![v] } else { Vec::new() };
    match field {
        Field::Len => vec![u64::from(f.wire_len)],
        Field::Sport => one(ports, u64::from(f.svc)),
        Field::Dport => one(ports, u64::from(f.method)),
        Field::Port if ports => vec![u64::from(f.svc), u64::from(f.method)],
        Field::Vlan => one(f.vlan >= 0, f.vlan as u64),
        Field::SomeipService => one(someip, u64::from(f.svc)),
        Field::SomeipMethod => one(someip, u64::from(f.method)),
        Field::SomeipSession => one(someip && f.session >= 0, f.session as u64),
        Field::SomeipType if f.proto == PROTO_SOMEIP => {
            someip_wire_type(someip_base_ty(f.msg_type))
                .map(|(n, _)| vec![n])
                .unwrap_or_default()
        }
        Field::SomeipRc => one(someip && f.rc >= 0, f.rc as u64),
        Field::DoipType if doip => doip_payload_type(f.msg_type).into_iter().collect(),
        Field::DoipSa => one(
            doip && matches!(
                f.msg_type,
                DOIP_TY_VEHICLE_ANNOUNCE
                    | DOIP_TY_ROUTING_ACT_REQ
                    | DOIP_TY_ALIVE_RES
                    | DOIP_TY_DIAG
                    | DOIP_TY_DIAG_ACK
                    | DOIP_TY_DIAG_NACK
            ),
            u64::from(f.svc),
        ),
        Field::DoipTa => one(
            doip && matches!(
                f.msg_type,
                DOIP_TY_DIAG | DOIP_TY_DIAG_ACK | DOIP_TY_DIAG_NACK
            ),
            u64::from(f.method),
        ),
        Field::UdsSid => uds_sid(f).into_iter().collect(),
        Field::UdsNrc => {
            let shown = (f.wire_len as usize).saturating_sub(usize::from(f.payload_off));
            one(uds_sid(f) == Some(0x7f) && shown > 6, u64::from(f.snap[6]))
        }
        Field::CanId => one(
            f.proto == PROTO_CAN,
            u64::from(f.svc & !CAN_SV_EXTENDED) << 16 | u64::from(f.method),
        ),
        Field::CanChannel => one(f.proto == PROTO_CAN, u64::from(f.bus.channel)),
        Field::CanFd => one(
            f.proto == PROTO_CAN,
            u64::from(f.msg_type & CAN_TY_FLAG_FD != 0),
        ),
        Field::CanDlc => one(f.proto == PROTO_CAN, u64::from(f.wire_len)),
        Field::CanError => one(
            f.proto == PROTO_CAN,
            u64::from(f.msg_type & CAN_TY_KIND_MASK == CAN_TY_ERROR),
        ),
        _ => Vec::new(),
    }
}

fn ipv4_text(v: u32) -> String {
    let b = v.to_be_bytes();
    format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

fn mac_text(v: u64) -> String {
    (0..6)
        .rev()
        .map(|n| format!("{:02x}", (v >> (n * 8)) & 0xff))
        .collect::<Vec<_>>()
        .join(":")
}

/// The text a `contains` / `matches` / text `==` reads; empty when absent.
fn texts(field: Field, f: &GenFrame, t: &RowText) -> Vec<String> {
    match field {
        Field::Proto => vec![row_protocol(f).to_string()],
        Field::CanName if f.proto == PROTO_CAN && !t.name.is_empty() => vec![t.name.to_string()],
        Field::Dir => vec![crate::rows::dir_label(f.dir).to_string()],
        Field::Name => vec![t.name.to_string()],
        Field::Info => vec![t.info.to_string()],
        Field::Src if f.bus.is_ethernet() => vec![src_text(f)],
        Field::Dst => ips(Field::Dst, f).into_iter().map(ipv4_text).collect(),
        Field::Addr if f.bus.is_ethernet() => {
            let mut v = vec![src_text(f)];
            v.extend(ips(Field::Dst, f).into_iter().map(ipv4_text));
            v
        }
        Field::SomeipType if f.proto == PROTO_SOMEIP => {
            someip_wire_type(someip_base_ty(f.msg_type))
                .map(|(_, name)| vec![name.to_string()])
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

fn src_text(f: &GenFrame) -> String {
    if f.src_ip != 0 {
        ipv4_text(f.src_ip)
    } else {
        mac_text(f.src_mac)
    }
}

fn ips(field: Field, f: &GenFrame) -> Vec<u32> {
    let src = (f.src_ip != 0).then_some(f.src_ip);
    let dst = (f.dst_ip != 0).then_some(f.dst_ip);
    match field {
        Field::Src => src.into_iter().collect(),
        Field::Dst => dst.into_iter().collect(),
        Field::Addr => src.into_iter().chain(dst).collect(),
        _ => Vec::new(),
    }
}

fn macs(field: Field, f: &GenFrame) -> Vec<u64> {
    match field {
        _ if !f.bus.is_ethernet() => Vec::new(),
        Field::Src | Field::Addr => vec![f.src_mac],
        _ => Vec::new(),
    }
}

fn present(field: Field, f: &GenFrame, t: &RowText) -> bool {
    // CN-012: `can.fd` and `can.error` alone are flags.
    if matches!(field, Field::CanFd | Field::CanError) {
        return nums(field, f) == [1];
    }
    match kind(field) {
        Kind::Num | Kind::NumEnum => !nums(field, f).is_empty(),
        _ => !texts(field, f, t).is_empty(),
    }
}

fn equals(field: Field, v: &Val, f: &GenFrame, t: &RowText) -> bool {
    match v {
        Val::Num(n) => nums(field, f).contains(n),
        Val::Text(s) => texts(field, f, t).iter().any(|x| x.to_lowercase() == *s),
        Val::Proto(s) => normalize_proto(row_protocol(f)) == *s,
        Val::Ip { addr, mask } => ips(field, f).iter().any(|ip| ip & mask == *addr),
        Val::Mac(m) => macs(field, f).contains(m),
    }
}

impl FilterExpr {
    /// True when the expression reads `name` or `info`, which the caller
    /// must then fill in [`RowText`].
    pub fn uses_text(&self) -> bool {
        self.uses_text
    }

    pub fn matches(&self, f: &GenFrame, t: &RowText) -> bool {
        eval(&self.expr, f, t)
    }
}

fn eval(e: &Expr, f: &GenFrame, t: &RowText) -> bool {
    match e {
        Expr::Or(a, b) => eval(a, f, t) || eval(b, f, t),
        Expr::And(a, b) => eval(a, f, t) && eval(b, f, t),
        Expr::Not(a) => !eval(a, f, t),
        Expr::Proto(p) => f.proto == *p,
        Expr::HasIp => f.src_ip != 0,
        Expr::Has(field) => present(*field, f, t),
        Expr::Cmp(field, op, v) => match op {
            Cmp::Eq => equals(*field, v, f, t),
            Cmp::Ne => present(*field, f, t) && !equals(*field, v, f, t),
            Cmp::Lt | Cmp::Le | Cmp::Gt | Cmp::Ge => {
                let values: Vec<u64> = match v {
                    Val::Ip { .. } => ips(*field, f).into_iter().map(u64::from).collect(),
                    _ => nums(*field, f),
                };
                let rhs = match v {
                    Val::Num(n) => *n,
                    Val::Ip { addr, .. } => u64::from(*addr),
                    _ => return false,
                };
                values.iter().any(|&x| match op {
                    Cmp::Lt => x < rhs,
                    Cmp::Le => x <= rhs,
                    Cmp::Gt => x > rhs,
                    _ => x >= rhs,
                })
            }
            Cmp::Contains | Cmp::Matches => false,
        },
        Expr::In(field, vals) => vals.iter().any(|v| equals(*field, v, f, t)),
        Expr::Contains(field, needle) => texts(*field, f, t)
            .iter()
            .any(|x| x.to_lowercase().contains(needle.as_str())),
        Expr::Matches(field, re) => texts(*field, f, t).iter().any(|x| re.is_match(x)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::SNAP_LEN;
    use serde_json::Value;

    fn corpus() -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/filter-corpus.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn ip(v: &Value) -> u32 {
        v.as_str()
            .filter(|s| !s.is_empty())
            .map_or(0, |s| parse_ipv4(s).unwrap().0)
    }

    /// A corpus row as the core sees it: a classified frame and its text.
    fn row(r: &Value) -> (u64, GenFrame, String, String) {
        let pb: Vec<u8> = r["pb"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b.as_u64().unwrap() as u8)
            .collect();
        let mut snap = [0u8; SNAP_LEN];
        snap[..pb.len()].copy_from_slice(&pb);
        let dir = match r["dir"].as_str().unwrap() {
            "rx" => DIR_RX,
            "tx" => DIR_TX,
            _ => 255,
        };
        let proto = r["p"].as_u64().unwrap() as u8;
        let bus = if proto == PROTO_CAN {
            crate::frame::Bus {
                kind: crate::frame::BusKind::Can,
                channel: r["ch"].as_u64().unwrap() as u8,
            }
        } else {
            Default::default()
        };
        let frame = GenFrame {
            bus,
            idx: r["id"].as_u64().unwrap(),
            t_s: 0.0,
            dir,
            src_ep: 0,
            proto,
            svc: r["sv"].as_u64().unwrap() as u16,
            method: r["m"].as_u64().unwrap() as u16,
            msg_type: r["ty"].as_u64().unwrap() as u8,
            session: r["se"].as_i64().unwrap() as i32,
            wire_len: r["len"].as_u64().unwrap() as u32,
            snap,
            src_ip: ip(&r["sa"]),
            dst_ip: ip(&r["da"]),
            src_mac: parse_mac(r["sm"].as_str().unwrap()).unwrap(),
            vlan: r["vl"].as_i64().unwrap() as i16,
            payload_off: r["po"].as_u64().unwrap() as u16,
            rc: r["rc"].as_i64().unwrap_or(-1) as i16,
            more: None,
        };
        (
            frame.idx,
            frame,
            r["name"].as_str().unwrap().to_string(),
            r["info"].as_str().unwrap().to_string(),
        )
    }

    #[test]
    fn tr_027_corpus_valid_expressions_match_the_listed_rows() {
        // TR-027: the shared corpus (also run by filterExpr.test.ts).
        let c = corpus();
        let rows: Vec<_> = c["rows"].as_array().unwrap().iter().map(row).collect();
        let valid = c["valid"].as_array().unwrap();
        assert!(valid.len() >= 40, "{}", valid.len());
        for case in valid {
            let src = case["expr"].as_str().unwrap();
            let expr = parse(src).unwrap_or_else(|e| panic!("{src}: {e}"));
            let got: Vec<u64> = rows
                .iter()
                .filter(|(_, f, name, info)| expr.matches(f, &RowText { name, info }))
                .map(|(id, ..)| *id)
                .collect();
            let want: Vec<u64> = case["match"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .collect();
            assert_eq!(got, want, "{src}");
        }
    }

    #[test]
    fn cn_012_corpus_can_expressions_match_the_listed_rows() {
        let c = corpus();
        let rows: Vec<_> = c["canRows"].as_array().unwrap().iter().map(row).collect();
        for case in c["can"].as_array().unwrap() {
            let src = case["expr"].as_str().unwrap();
            let expr = parse(src).unwrap_or_else(|e| panic!("{src}: {e}"));
            let got: Vec<u64> = rows
                .iter()
                .filter(|(_, f, name, info)| expr.matches(f, &RowText { name, info }))
                .map(|(id, ..)| *id)
                .collect();
            assert_eq!(serde_json::json!(got), case["match"], "{src}");
        }
    }

    #[test]
    fn tr_027_corpus_invalid_expressions_name_the_position() {
        // TR-027: a bad expression is refused with its message and position.
        let c = corpus();
        let invalid = c["invalid"].as_array().unwrap();
        assert!(invalid.len() >= 20, "{}", invalid.len());
        for case in invalid {
            let src = case["expr"].as_str().unwrap();
            let e = parse(src).err().unwrap_or_else(|| panic!("{src} parsed"));
            assert_eq!(e.message, case["message"].as_str().unwrap(), "{src}");
            assert_eq!(e.pos as u64, case["pos"].as_u64().unwrap(), "{src}");
        }
    }

    #[test]
    fn tr_027_regex_dialect_is_written_alike_and_refused_alike() {
        // TR-027: both parsers read `matches` patterns as one dialect; the
        // corpus pins the ECMAScript each writes (filterExpr.test.ts checks
        // portableRegex against the same list) and every accepted pattern
        // compiles here.
        let c = corpus();
        let cases = c["regex"].as_array().unwrap();
        assert!(cases.len() >= 80, "{}", cases.len());
        for case in cases {
            let p = case["pattern"].as_str().unwrap();
            match (portable_regex(p, Dialect::Js), case["js"].as_str()) {
                (Ok(js), Some(want)) => {
                    assert_eq!(js, want, "{p}");
                    assert!(compile_regex(p).is_ok(), "{p}");
                }
                (Err(why), None) => {
                    assert_eq!(why, case["refused"].as_str().unwrap(), "{p}");
                    assert_eq!(compile_regex(p).err(), Some(why), "{p}");
                }
                (got, _) => panic!("{p}: {got:?}"),
            }
        }
        // The widest pattern the limits allow still compiles.
        assert!(compile_regex(&format!("{}{}", r"\w{500}", r".{500}")).is_ok());
    }

    #[test]
    fn tr_027_hostile_expressions_are_refused_not_overflowed() {
        // TR-027 / TR-028: `trace_query {filter}` takes any string from an
        // agent; deep nesting and long input are refused, not recursed on.
        for src in ["!".repeat(100_000), "(".repeat(100_000)] {
            let e = parse(&src).unwrap_err();
            assert_eq!(e.pos, MAX_EXPR_CHARS, "{}", e.message);
        }
        let deep = format!("{}udp", "!".repeat(MAX_NESTING + 1));
        assert_eq!(
            parse(&deep).unwrap_err(),
            FilterError {
                message: "expression nested too deeply".into(),
                pos: MAX_NESTING
            }
        );
        assert!(parse(&format!("{}udp", "!".repeat(MAX_NESTING))).is_ok());
    }

    #[test]
    fn tr_027_and_binds_tighter_than_or_and_not_tightest() {
        // TR-027: precedence, independent of the corpus.
        let f = GenFrame {
            bus: Default::default(),
            idx: 1,
            t_s: 0.0,
            dir: DIR_RX,
            src_ep: 0,
            proto: PROTO_UDP,
            svc: 1,
            method: 2,
            msg_type: 0,
            session: -1,
            wire_len: 60,
            snap: [0; SNAP_LEN],
            src_ip: 0,
            dst_ip: 0,
            src_mac: 0,
            vlan: -1,
            payload_off: 42,
            rc: -1,
            more: None,
        };
        let t = RowText { name: "", info: "" };
        let m = |s: &str| parse(s).unwrap().matches(&f, &t);
        assert!(m("udp || tcp && len > 100"));
        assert!(!m("(udp || tcp) && len > 100"));
        assert!(!m("!udp || tcp"));
        assert!(m("!(tcp && udp)"));
        assert!(m("not tcp and udp"));
    }
}

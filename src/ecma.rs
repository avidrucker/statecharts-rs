//! A small ECMAScript subset for charts loaded from SCXML.
//!
//! Supported: literals, arrays, objects, member access, arithmetic, comparison,
//! logic, `?:`, `in`, `typeof`, `In()`, `Math`, and the common read-only string
//! and array methods. Scripts may declare and assign variables. Functions, loops
//! and regular expressions are not supported; using one is an `error.execution`.
//!
//! Values are JSON, with three consequences: `null` and `undefined` are the same
//! value, `NaN` and infinities are errors, and objects compare by content.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use serde_json::{Map, Value};

use crate::data::{get_path, set_path, Op};
use crate::expr::{Context, ExecError, ExecutionModel};

type Result<T> = std::result::Result<T, ExecError>;

/// Nesting limit, so hostile input cannot overflow the stack.
const MAX_DEPTH: usize = 64;

/// Limit for chains such as `a.b.c`, which nest without brackets. It includes what is
/// nested inside them.
const MAX_HEIGHT: usize = 100;

/// The [`ExecutionModel`] for the SCXML `ecmascript` data model (a subset).
#[derive(Debug, Default)]
pub struct EcmaModel {
    parsed: RwLock<HashMap<String, Arc<Ast>>>,
}

impl ExecutionModel for EcmaModel {
    fn evaluate(&self, source: &str, ctx: &Context<'_>) -> Result<Value> {
        let cached =
            self.parsed.read().unwrap_or_else(PoisonError::into_inner).get(source).cloned();
        let ast = match cached {
            Some(ast) => ast,
            None => {
                let ast = Arc::new(parse_expression(source)?);
                self.parsed
                    .write()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(source.to_string(), ast.clone());
                ast
            }
        };
        eval(&ast, ctx).map_err(|e| ExecError::new(format!("{source:?}: {e}")))
    }

    fn run_script(&self, source: &str, ctx: &Context<'_>) -> Result<Vec<Op>> {
        // Later statements must see earlier ones, so work on a copy.
        let mut data = ctx.data.clone();
        let mut ops = Vec::new();
        for s in parse_script(source)? {
            if s.declare_only && get_path(&data, &s.location).is_some() {
                continue; // `var x;` keeps the value that x has
            }
            let step = (|| {
                let value = eval(&s.value, &Context { data: &data, ..*ctx })?;
                match s.op {
                    None => Ok(value),
                    Some(op) => {
                        let old = get_path(&data, &s.location).cloned().unwrap_or(Value::Null);
                        binary(op, &old, &value)
                    }
                }
            })()
            .and_then(|value| set_path(&mut data, &s.location, value.clone()).map(|()| value));
            match step {
                Ok(value) => ops.push(Op::Assign(s.location, value)),
                Err(e) => return Err(e.with_done(ops)),
            }
        }
        Ok(ops)
    }
}

// ---- Lexer ---------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    Punct(&'static str),
    End,
}

struct Token {
    tok: Tok,
    newline_before: bool,
}

// Longest first.
const PUNCT: [&str; 36] = [
    "===", "!==", "&&", "||", "==", "!=", "<=", ">=", "++", "--", "+=", "-=", "*=", "/=", "%=",
    "=>", "(", ")", "[", "]", "{", "}", ".", ",", ";", ":", "?", "+", "-", "*", "/", "%", "<", ">",
    "!", "=",
];

fn lex(src: &str) -> Result<Vec<Token>> {
    let mut out = Vec::new();
    let mut rest = src;
    let mut newline_before = false;
    'outer: while let Some(c) = rest.chars().next() {
        if c.is_whitespace() {
            newline_before |= c == '\n';
            rest = &rest[c.len_utf8()..];
            continue;
        }
        if rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
            continue;
        }
        if let Some(body) = rest.strip_prefix("/*") {
            let end = body.find("*/").ok_or("unterminated comment")?;
            newline_before |= body[..end].contains('\n');
            rest = &body[end + 2..];
            continue;
        }
        let nl = std::mem::take(&mut newline_before);
        let mut push = |tok| out.push(Token { tok, newline_before: nl });
        let starts_number =
            c.is_ascii_digit() || (c == '.' && rest[1..].starts_with(|d: char| d.is_ascii_digit()));
        if starts_number {
            let (n, len) = lex_number(rest)?;
            push(Tok::Num(n));
            rest = &rest[len..];
        } else if c == '"' || c == '\'' {
            let (s, len) = lex_string(rest, c)?;
            push(Tok::Str(s));
            rest = &rest[len..];
        } else if c.is_alphabetic() || c == '_' || c == '$' {
            let len = rest
                .find(|d: char| !(d.is_alphanumeric() || d == '_' || d == '$'))
                .unwrap_or(rest.len());
            push(Tok::Ident(rest[..len].into()));
            rest = &rest[len..];
        } else {
            for p in PUNCT {
                if let Some(r) = rest.strip_prefix(p) {
                    push(Tok::Punct(p));
                    rest = r;
                    continue 'outer;
                }
            }
            return Err(format!("unexpected character {c:?}").into());
        }
    }
    out.push(Token { tok: Tok::End, newline_before });
    Ok(out)
}

fn lex_number(s: &str) -> Result<(f64, usize)> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        let len = hex.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(hex.len());
        let n = u64::from_str_radix(&hex[..len], 16).map_err(|e| e.to_string())?;
        return Ok((n as f64, len + 2));
    }
    let b = s.as_bytes();
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let mut i = digits(0);
    if b.get(i) == Some(&b'.') {
        i = digits(i + 1);
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
        let end = digits(i + 1 + sign);
        if end > i + 1 + sign {
            i = end;
        }
    }
    Ok((s[..i].parse::<f64>().map_err(|e| e.to_string())?, i))
}

fn lex_string(s: &str, quote: char) -> Result<(String, usize)> {
    let mut out = String::new();
    let mut chars = s.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        if c == quote {
            return Ok((out, i + 1));
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some((_, e)) = chars.next() else { break };
        out.push(match e {
            'n' => '\n',
            't' => '\t',
            'r' => '\r',
            'b' => '\u{8}',
            'f' => '\u{c}',
            '0' => '\0',
            'u' | 'x' => {
                let hex: String =
                    chars.by_ref().take(if e == 'u' { 4 } else { 2 }).map(|(_, c)| c).collect();
                u32::from_str_radix(&hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or("invalid escape in string")?
            }
            other => other,
        });
    }
    Err("unterminated string".into())
}

// ---- Parser --------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Le,
    Gt,
    Ge,
    In,
}

#[derive(Debug)]
enum Ast {
    Lit(Value),
    Ident(String),
    Array(Vec<Ast>),
    Object(Vec<(String, Ast)>),
    Member(Box<Ast>, Box<Ast>),
    Call(Box<Ast>, Vec<Ast>),
    Not(Box<Ast>),
    Neg(Box<Ast>),
    Plus(Box<Ast>),
    TypeOf(Box<Ast>),
    /// `a + b - c`, applied from left to right. A list, because a tree of a long chain
    /// would be too deep to walk.
    Chain(Box<Ast>, Vec<(Link, Ast)>),
    Cond(Box<Ast>, Box<Ast>, Box<Ast>),
}

#[derive(Clone, Copy, Debug)]
enum Link {
    And,
    Or,
    Op(BinOp),
}

/// How deep the tree is.
fn height(ast: &Ast) -> usize {
    1 + match ast {
        Ast::Lit(_) | Ast::Ident(_) => 0,
        Ast::Array(items) => tallest(items),
        Ast::Object(fields) => tallest(fields.iter().map(|(_, v)| v)),
        Ast::Member(object, key) => height(object).max(height(key)),
        Ast::Call(callee, args) => height(callee).max(tallest(args)),
        Ast::Not(e) | Ast::Neg(e) | Ast::Plus(e) | Ast::TypeOf(e) => height(e),
        Ast::Chain(first, rest) => height(first).max(tallest(rest.iter().map(|(_, v)| v))),
        Ast::Cond(a, b, c) => height(a).max(height(b)).max(height(c)),
    }
}

fn tallest<'a>(items: impl IntoIterator<Item = &'a Ast>) -> usize {
    items.into_iter().map(height).max().unwrap_or(0)
}

struct Statement {
    location: String,
    op: Option<BinOp>,
    value: Ast,
    /// `var x;` with no value: x becomes undefined only if it isn't there yet.
    declare_only: bool,
}

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    depth: usize,
}

const RESERVED: [&str; 20] = [
    "return",
    "function",
    "var",
    "let",
    "const",
    "if",
    "else",
    "for",
    "while",
    "do",
    "new",
    "delete",
    "this",
    "class",
    "throw",
    "try",
    "catch",
    "switch",
    "void",
    "instanceof",
];

fn parse_expression(src: &str) -> Result<Ast> {
    let mut p = Parser { toks: lex(src)?, pos: 0, depth: 0 };
    let ast = p.ternary().map_err(|e| ExecError::new(format!("{src:?}: {e}")))?;
    match p.peek() {
        Tok::End => Ok(ast),
        t => Err(format!("{src:?}: unexpected {t:?}").into()),
    }
}

fn parse_script(src: &str) -> Result<Vec<Statement>> {
    let mut p = Parser { toks: lex(src)?, pos: 0, depth: 0 };
    let mut out = Vec::new();
    loop {
        while p.eat(";") {}
        if *p.peek() == Tok::End {
            return Ok(out);
        }
        p.statement(&mut out)?;
        let ended = matches!(p.peek(), Tok::Punct(";") | Tok::End) || p.toks[p.pos].newline_before;
        if !ended {
            return Err(format!("script: unexpected {:?}", p.peek()).into());
        }
    }
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }

    fn next(&mut self) -> Tok {
        let t = self.toks[self.pos].tok.clone();
        if t != Tok::End {
            self.pos += 1;
        }
        t
    }

    fn eat(&mut self, p: &str) -> bool {
        let hit = matches!(self.peek(), Tok::Punct(q) if *q == p);
        if hit {
            self.pos += 1;
        }
        hit
    }

    fn expect(&mut self, p: &str) -> Result<()> {
        if self.eat(p) {
            return Ok(());
        }
        Err(format!("expected {p:?}, found {:?}", self.peek()).into())
    }

    fn eat_word(&mut self, w: &str) -> bool {
        let hit = matches!(self.peek(), Tok::Ident(i) if i == w);
        if hit {
            self.pos += 1;
        }
        hit
    }

    fn statement(&mut self, out: &mut Vec<Statement>) -> Result<()> {
        if self.eat_word("var") || self.eat_word("let") || self.eat_word("const") {
            loop {
                let location = self.variable()?;
                if self.eat("=") {
                    out.push(Statement {
                        location,
                        op: None,
                        value: self.ternary()?,
                        declare_only: false,
                    });
                } else {
                    out.push(Statement {
                        location,
                        op: None,
                        value: Ast::Lit(Value::Null),
                        declare_only: true,
                    });
                }
                if !self.eat(",") {
                    return Ok(());
                }
            }
        }
        let mut location = self.variable()?;
        loop {
            if self.eat(".") {
                let Tok::Ident(name) = self.next() else {
                    return Err("script: expected a property name".into());
                };
                location = format!("{location}.{name}");
            } else if self.eat("[") {
                location = match self.next() {
                    Tok::Num(n) if n >= 0.0 && n.fract() == 0.0 => format!("{location}[{n}]"),
                    Tok::Str(s) => format!("{location}[{}]", Value::String(s)),
                    t => return Err(format!("script: unsupported index {t:?}").into()),
                };
                self.expect("]")?;
            } else {
                break;
            }
        }
        let one = || Ast::Lit(1.into());
        let (op, value) = match self.next() {
            Tok::Punct("=") => (None, self.ternary()?),
            Tok::Punct("+=") => (Some(BinOp::Add), self.ternary()?),
            Tok::Punct("-=") => (Some(BinOp::Sub), self.ternary()?),
            Tok::Punct("*=") => (Some(BinOp::Mul), self.ternary()?),
            Tok::Punct("/=") => (Some(BinOp::Div), self.ternary()?),
            Tok::Punct("%=") => (Some(BinOp::Rem), self.ternary()?),
            Tok::Punct("++") => (Some(BinOp::Add), one()),
            Tok::Punct("--") => (Some(BinOp::Sub), one()),
            t => return Err(format!("script: only assignments are supported, found {t:?}").into()),
        };
        out.push(Statement { location, op, value, declare_only: false });
        Ok(())
    }

    fn variable(&mut self) -> Result<String> {
        match self.next() {
            Tok::Ident(n) if !RESERVED.contains(&n.as_str()) => Ok(n),
            t => Err(format!("script: unsupported statement at {t:?}").into()),
        }
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("expression is nested too deeply".into());
        }
        let out = f(self);
        self.depth -= 1;
        out
    }

    fn ternary(&mut self) -> Result<Ast> {
        self.nested(|p| {
            let cond = p.binary(0)?;
            if !p.eat("?") {
                return Ok(cond);
            }
            let yes = p.ternary()?;
            p.expect(":")?;
            let no = p.ternary()?;
            Ok(Ast::Cond(cond.into(), yes.into(), no.into()))
        })
    }

    fn binary(&mut self, min: u8) -> Result<Ast> {
        let first = self.unary()?;
        let mut rest = Vec::new();
        loop {
            let (level, link) = match self.peek() {
                Tok::Punct("||") => (1, Link::Or),
                Tok::Punct("&&") => (2, Link::And),
                Tok::Punct("==") => (3, Link::Op(BinOp::Eq)),
                Tok::Punct("!=") => (3, Link::Op(BinOp::Ne)),
                Tok::Punct("===") => (3, Link::Op(BinOp::StrictEq)),
                Tok::Punct("!==") => (3, Link::Op(BinOp::StrictNe)),
                Tok::Punct("<") => (4, Link::Op(BinOp::Lt)),
                Tok::Punct("<=") => (4, Link::Op(BinOp::Le)),
                Tok::Punct(">") => (4, Link::Op(BinOp::Gt)),
                Tok::Punct(">=") => (4, Link::Op(BinOp::Ge)),
                Tok::Ident(w) if w == "in" => (4, Link::Op(BinOp::In)),
                Tok::Punct("+") => (5, Link::Op(BinOp::Add)),
                Tok::Punct("-") => (5, Link::Op(BinOp::Sub)),
                Tok::Punct("*") => (6, Link::Op(BinOp::Mul)),
                Tok::Punct("/") => (6, Link::Op(BinOp::Div)),
                Tok::Punct("%") => (6, Link::Op(BinOp::Rem)),
                _ => break,
            };
            if level <= min {
                break;
            }
            if rest.len() == 1000 {
                return Err("expression is too long".into());
            }
            self.pos += 1;
            rest.push((link, self.nested(|p| p.binary(level))?));
        }
        Ok(if rest.is_empty() { first } else { Ast::Chain(first.into(), rest) })
    }

    fn unary(&mut self) -> Result<Ast> {
        self.nested(|p| {
            if p.eat("!") {
                Ok(Ast::Not(p.unary()?.into()))
            } else if p.eat("-") {
                Ok(Ast::Neg(p.unary()?.into()))
            } else if p.eat("+") {
                Ok(Ast::Plus(p.unary()?.into()))
            } else if p.eat_word("typeof") {
                Ok(Ast::TypeOf(p.unary()?.into()))
            } else {
                p.postfix()
            }
        })
    }

    fn postfix(&mut self) -> Result<Ast> {
        let mut e = self.primary()?;
        let mut tall = height(&e);
        loop {
            if self.eat(".") {
                let Tok::Ident(name) = self.next() else {
                    return Err("expected a property name".into());
                };
                e = Ast::Member(e.into(), Ast::Lit(name.into()).into());
                tall += 1;
            } else if self.eat("[") {
                let key = self.ternary()?;
                self.expect("]")?;
                tall = 1 + tall.max(height(&key));
                e = Ast::Member(e.into(), key.into());
            } else if self.eat("(") {
                let args = self.list(")")?;
                tall = 1 + tall.max(tallest(&args));
                e = Ast::Call(e.into(), args);
            } else {
                return Ok(e);
            }
            if tall > MAX_HEIGHT {
                return Err("expression is nested too deeply".into());
            }
        }
    }

    fn list(&mut self, close: &str) -> Result<Vec<Ast>> {
        let mut out = Vec::new();
        while !self.eat(close) {
            out.push(self.ternary()?);
            if !self.eat(",") {
                self.expect(close)?;
                break;
            }
        }
        Ok(out)
    }

    fn primary(&mut self) -> Result<Ast> {
        Ok(match self.next() {
            Tok::Num(n) => Ast::Lit(number(n)?),
            Tok::Str(s) => Ast::Lit(s.into()),
            Tok::Punct("(") => {
                let e = self.ternary()?;
                self.expect(")")?;
                e
            }
            Tok::Punct("[") => Ast::Array(self.list("]")?),
            Tok::Punct("{") => {
                let mut fields = Vec::new();
                while !self.eat("}") {
                    let key = match self.next() {
                        Tok::Ident(k) | Tok::Str(k) => k,
                        Tok::Num(n) => to_string(&number(n)?),
                        t => return Err(format!("invalid object key {t:?}").into()),
                    };
                    self.expect(":")?;
                    fields.push((key, self.ternary()?));
                    if !self.eat(",") {
                        self.expect("}")?;
                        break;
                    }
                }
                Ast::Object(fields)
            }
            Tok::Ident(w) => match w.as_str() {
                "true" => Ast::Lit(true.into()),
                "false" => Ast::Lit(false.into()),
                "null" | "undefined" => Ast::Lit(Value::Null),
                w if RESERVED.contains(&w) => return Err(format!("{w:?} is not supported").into()),
                _ => Ast::Ident(w),
            },
            t => return Err(format!("unexpected {t:?}").into()),
        })
    }
}

// ---- Values --------------------------------------------------------------

/// Whole numbers are stored as integers so that counters serialize as `3`, not `3.0`.
fn number(n: f64) -> Result<Value> {
    const MAX_SAFE: f64 = 9_007_199_254_740_991.0;
    if !n.is_finite() {
        return Err("the result is not a finite number".into());
    }
    if n.fract() == 0.0 && n.abs() <= MAX_SAFE {
        return Ok((n as i64).into());
    }
    Ok(n.into())
}

/// `None` is NaN. The result may be infinite, which counts in a comparison but is an
/// error as a value.
fn to_number(v: &Value) -> Option<f64> {
    match v {
        Value::Null | Value::Object(_) => None,
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => text_to_number(s),
        Value::Array(a) => text_to_number(&join(a, ",")),
    }
}

/// All of the text has to be a number, unlike for `parseFloat`.
fn text_to_number(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return Some(0.0);
    }
    let radix = match s.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => return float_prefix(s).filter(|(_, len)| *len == s.len()).map(|(n, _)| n),
    };
    digits_prefix(&s[2..], radix).filter(|(_, len)| *len == s.len() - 2).map(|(n, _)| n)
}

/// The decimal number at the start of the text, and its length.
fn float_prefix(s: &str) -> Option<(f64, usize)> {
    let b = s.as_bytes();
    let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let sign = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    if s[sign..].starts_with("Infinity") {
        let n = if b[0] == b'-' { f64::NEG_INFINITY } else { f64::INFINITY };
        return Some((n, sign + "Infinity".len()));
    }
    let whole = digits(sign);
    let mut end = sign + whole;
    let mut fraction = 0;
    if b.get(end) == Some(&b'.') {
        fraction = digits(end + 1);
        if whole + fraction > 0 {
            end += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return None;
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let sign = usize::from(matches!(b.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits(b.len().min(end + 1 + sign));
        if exponent > 0 {
            end += 1 + sign + exponent;
        }
    }
    s[..end].parse().ok().map(|n| (n, end))
}

/// The whole number at the start of the text, without a sign, and its length.
fn digits_prefix(s: &str, radix: u32) -> Option<(f64, usize)> {
    let len = s.chars().take_while(|c| c.is_digit(radix)).count();
    if radix == 10 {
        return s[..len].parse().ok().map(|n| (n, len));
    }
    let digits = s[..len].chars().filter_map(|c| c.to_digit(radix));
    let n = digits.fold(0.0, |n, d| n * f64::from(radix) + f64::from(d));
    (len > 0).then_some((n, len))
}

fn parse_int(v: &Value, radix: Option<&Value>) -> Option<f64> {
    let text = to_string(v);
    let text = text.trim_start();
    let (negative, text) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let radix = radix.and_then(to_number).map_or(0, |r| r.trunc() as i64);
    let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X"));
    let (radix, text) = match (radix, hex) {
        (0 | 16, Some(rest)) => (16, rest),
        (0, None) => (10, text),
        (r, _) => (u32::try_from(r).ok().filter(|r| (2..=36).contains(r))?, text),
    };
    let (n, _) = digits_prefix(text, radix)?;
    Some(if negative { -n } else { n })
}

/// Numbers as JavaScript writes them: digits up to 1e21 and down to 1e-6, else an exponent.
fn number_to_string(n: &serde_json::Number) -> String {
    let Some(x) = n.as_f64().filter(|_| n.is_f64()) else { return n.to_string() };
    let scientific = format!("{x:e}");
    let Some((digits, exponent)) = scientific.split_once('e') else { return scientific };
    match exponent.parse::<i32>() {
        Ok(-6..=20) => x.to_string(),
        Ok(e) if e > 0 => format!("{digits}e+{e}"),
        _ => scientific,
    }
}

fn to_string(v: &Value) -> String {
    match v {
        Value::Null => "undefined".into(),
        Value::String(s) => s.clone(),
        Value::Array(a) => join(a, ","),
        Value::Object(_) => "[object Object]".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number_to_string(n),
    }
}

fn join(items: &[Value], sep: &str) -> String {
    let parts: Vec<String> =
        items.iter().map(|v| if v.is_null() { String::new() } else { to_string(v) }).collect();
    parts.join(sep)
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => a == b,
    }
}

fn loose_eq(a: &Value, b: &Value) -> bool {
    let scalar = |v: &Value| matches!(v, Value::Bool(_) | Value::Number(_) | Value::String(_));
    match (a, b) {
        // An array or object next to a plain value is compared as text.
        (Value::Array(_) | Value::Object(_), _) if scalar(b) => loose_eq(&to_string(a).into(), b),
        (_, Value::Array(_) | Value::Object(_)) if scalar(a) => loose_eq(a, &to_string(b).into()),
        _ if std::mem::discriminant(a) != std::mem::discriminant(b) && scalar(a) && scalar(b) => {
            matches!((to_number(a), to_number(b)), (Some(x), Some(y)) if x == y)
        }
        _ => strict_eq(a, b),
    }
}

fn binary(op: BinOp, a: &Value, b: &Value) -> Result<Value> {
    let arithmetic = |f: fn(f64, f64) -> f64| match (to_number(a), to_number(b)) {
        (Some(x), Some(y)) => number(f(x, y)),
        _ => Err(format!("{a} and {b} are not both numbers").into()),
    };
    let compare = |f: fn(std::cmp::Ordering) -> bool| {
        let plain = |v: &Value| match v {
            Value::Array(_) | Value::Object(_) => to_string(v).into(),
            v => v.clone(),
        };
        let (a, b) = (&plain(a), &plain(b));
        let ord = match (a, b) {
            (Value::String(x), Value::String(y)) => Some(x.encode_utf16().cmp(y.encode_utf16())),
            _ => to_number(a).zip(to_number(b)).and_then(|(x, y)| x.partial_cmp(&y)),
        };
        Ok(ord.is_some_and(f).into())
    };
    match op {
        BinOp::Add => {
            let text =
                |v: &Value| matches!(v, Value::String(_) | Value::Array(_) | Value::Object(_));
            if text(a) || text(b) {
                Ok((to_string(a) + &to_string(b)).into())
            } else {
                arithmetic(|x, y| x + y)
            }
        }
        BinOp::Sub => arithmetic(|x, y| x - y),
        BinOp::Mul => arithmetic(|x, y| x * y),
        BinOp::Div => arithmetic(|x, y| x / y),
        BinOp::Rem => arithmetic(|x, y| x % y),
        BinOp::Eq => Ok(loose_eq(a, b).into()),
        BinOp::Ne => Ok((!loose_eq(a, b)).into()),
        BinOp::StrictEq => Ok(strict_eq(a, b).into()),
        BinOp::StrictNe => Ok((!strict_eq(a, b)).into()),
        BinOp::Lt => compare(|o| o.is_lt()),
        BinOp::Le => compare(|o| o.is_le()),
        BinOp::Gt => compare(|o| o.is_gt()),
        BinOp::Ge => compare(|o| o.is_ge()),
        BinOp::In => match b {
            Value::Object(m) => Ok(m.contains_key(&to_string(a)).into()),
            Value::Array(v) => Ok(index(a).is_some_and(|i| i < v.len()).into()),
            _ => Err(format!("cannot use 'in' on {b}").into()),
        },
    }
}

/// The array index that a key names, as in JavaScript: by its text, so `a[-0]` and
/// `a['1']` are elements, and `a[true]`, `a['']` and `a['01']` are not.
fn index(v: &Value) -> Option<usize> {
    let name = to_string(v);
    let canonical = !name.is_empty()
        && name.len() <= 15
        && name.bytes().all(|b| b.is_ascii_digit())
        && (name == "0" || !name.starts_with('0'));
    canonical.then(|| name.parse().ok()).flatten()
}

// ---- Evaluation ----------------------------------------------------------

fn lookup(name: &str, ctx: &Context<'_>) -> Option<Value> {
    ctx.system_variable(name).or_else(|| ctx.data.get(name).cloned())
}

fn eval(ast: &Ast, ctx: &Context<'_>) -> Result<Value> {
    Ok(match ast {
        Ast::Lit(v) => v.clone(),
        Ast::Ident(n) => lookup(n, ctx).ok_or_else(|| format!("{n} is not defined"))?,
        Ast::Array(items) => {
            Value::Array(items.iter().map(|i| eval(i, ctx)).collect::<Result<_>>()?)
        }
        Ast::Object(fields) => {
            let mut m = Map::new();
            for (k, v) in fields {
                m.insert(k.clone(), eval(v, ctx)?);
            }
            Value::Object(m)
        }
        Ast::Member(object, key) => {
            if matches!((&**object, &**key), (Ast::Ident(o), Ast::Lit(k)) if o == "Math" && k == "PI")
            {
                return Ok(std::f64::consts::PI.into());
            }
            member(&eval(object, ctx)?, &eval(key, ctx)?)?
        }
        Ast::Call(callee, args) => call(callee, args, ctx)?,
        Ast::Not(e) => (!truthy(&eval(e, ctx)?)).into(),
        Ast::Neg(e) => {
            let v = eval(e, ctx)?;
            number(-to_number(&v).ok_or_else(|| format!("{v} is not a number"))?)?
        }
        Ast::Plus(e) => {
            let v = eval(e, ctx)?;
            number(to_number(&v).ok_or_else(|| format!("{v} is not a number"))?)?
        }
        Ast::TypeOf(e) => {
            // `typeof` is the one place an unknown name is allowed.
            let v = match &**e {
                Ast::Ident(n) => lookup(n, ctx).unwrap_or(Value::Null),
                e => eval(e, ctx)?,
            };
            match v {
                Value::Null => "undefined",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) | Value::Object(_) => "object",
            }
            .into()
        }
        Ast::Chain(first, rest) => {
            let mut left = eval(first, ctx)?;
            for (link, right) in rest {
                left = match link {
                    Link::And if !truthy(&left) => left,
                    Link::Or if truthy(&left) => left,
                    Link::And | Link::Or => eval(right, ctx)?,
                    Link::Op(op) => binary(*op, &left, &eval(right, ctx)?)?,
                };
            }
            left
        }
        Ast::Cond(c, a, b) => eval(if truthy(&eval(c, ctx)?) { a } else { b }, ctx)?,
    })
}

fn member(object: &Value, key: &Value) -> Result<Value> {
    let length = key.as_str() == Some("length");
    Ok(match object {
        Value::Null => return Err(format!("cannot read {key} of undefined").into()),
        Value::Object(m) => m.get(&to_string(key)).cloned().unwrap_or(Value::Null),
        Value::Array(a) if length => a.len().into(),
        Value::Array(a) => index(key).and_then(|i| a.get(i)).cloned().unwrap_or(Value::Null),
        Value::String(s) if length => s.encode_utf16().count().into(),
        Value::String(s) => match index(key) {
            Some(i) if i < units(s).len() => text(&units(s)[i..=i])?,
            _ => Value::Null,
        },
        Value::Bool(_) | Value::Number(_) => Value::Null,
    })
}

/// Resolve JavaScript slice arguments, where negative values count from the end.
fn slice_range(len: usize, args: &[Value]) -> std::ops::Range<usize> {
    let at = |v: Option<&Value>, default: usize| match v.and_then(to_number) {
        Some(n) if n < 0.0 => len.saturating_sub(-n as usize),
        Some(n) => (n as usize).min(len),
        None => default,
    };
    let start = at(args.first(), 0);
    start..at(args.get(1), len).max(start)
}

fn call(callee: &Ast, args: &[Ast], ctx: &Context<'_>) -> Result<Value> {
    let args: Vec<Value> = args.iter().map(|a| eval(a, ctx)).collect::<Result<_>>()?;
    let arg = args.first().unwrap_or(&Value::Null);
    let num = |v: &Value| to_number(v).ok_or_else(|| format!("{v} is not a number"));
    match callee {
        Ast::Ident(f) => match f.as_str() {
            "In" => Ok(ctx.in_state(&to_string(arg)).into()),
            "String" if args.is_empty() => Ok("".into()),
            "String" => Ok(to_string(arg).into()),
            "Boolean" => Ok(truthy(arg).into()),
            "Number" if args.is_empty() => Ok(0.into()),
            "Number" => number(num(arg)?),
            "parseFloat" => match float_prefix(to_string(arg).trim_start()) {
                Some((n, _)) => number(n),
                None => Err(format!("parseFloat({arg}) is not a number").into()),
            },
            "parseInt" => match parse_int(arg, args.get(1)) {
                Some(n) => number(n),
                None => Err(format!("parseInt({arg}) is not a number").into()),
            },
            _ => Err(format!("{f} is not a function").into()),
        },
        Ast::Member(object, name) => {
            let Ast::Lit(Value::String(name)) = &**name else {
                return Err("unsupported call".into());
            };
            match &**object {
                Ast::Ident(o) if o == "Math" => return math(name, &args),
                Ast::Ident(o) if o == "JSON" && name == "stringify" => {
                    return Ok(arg.to_string().into())
                }
                Ast::Ident(o) if o == "Array" && name == "isArray" => {
                    return Ok(arg.is_array().into())
                }
                Ast::Ident(o) if o == "Object" && name == "keys" => {
                    let m = arg.as_object().ok_or("Object.keys needs an object")?;
                    return Ok(m.keys().cloned().map(Value::String).collect());
                }
                _ => {}
            }
            match eval(object, ctx)? {
                Value::String(s) => string_method(&s, name, &args),
                Value::Array(a) => array_method(a, name, &args),
                v if name == "toString" && !v.is_null() => Ok(to_string(&v).into()),
                v => Err(format!("{v} has no method {name}").into()),
            }
        }
        _ => Err("unsupported call".into()),
    }
}

fn math(name: &str, args: &[Value]) -> Result<Value> {
    let nums: Vec<f64> = args
        .iter()
        .map(|v| to_number(v).ok_or_else(|| ExecError::new(format!("{v} is not a number"))))
        .collect::<Result<_>>()?;
    let first = || nums.first().copied().ok_or("Math: missing argument");
    number(match name {
        "abs" => first()?.abs(),
        "floor" => first()?.floor(),
        "ceil" => first()?.ceil(),
        // JavaScript rounds halves up, not away from zero.
        "round" => {
            let n = first()?;
            n.floor() + f64::from(u8::from(n - n.floor() >= 0.5))
        }
        "trunc" => first()?.trunc(),
        "sqrt" => first()?.sqrt(),
        "pow" => first()?.powf(*nums.get(1).ok_or("Math.pow: missing argument")?),
        "min" => nums.iter().copied().fold(f64::INFINITY, f64::min),
        "max" => nums.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        _ => return Err(format!("Math.{name} is not supported").into()),
    })
}

/// JavaScript counts text in UTF-16 units, so an emoji takes two places.
fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// Half of an emoji is a string in JavaScript, but can't be stored here.
fn text(units: &[u16]) -> Result<Value> {
    Ok(String::from_utf16(units).map_err(|_| "the position is inside a character")?.into())
}

/// A position argument, between 0 and `len`.
fn position(v: Option<&Value>, len: usize, default: usize) -> usize {
    v.and_then(to_number).map_or(default, |n| (n.max(0.0) as usize).min(len))
}

fn find(all: &[u16], part: &[u16], from: usize) -> Option<usize> {
    (from..=all.len()).find(|&i| all[i..].starts_with(part))
}

fn string_method(s: &str, name: &str, args: &[Value]) -> Result<Value> {
    let all = units(s);
    let len = all.len();
    // Without an argument, these look for the text "undefined", as JavaScript does.
    let arg = units(&args.first().map_or("undefined".into(), to_string));
    let second = args.get(1);
    Ok(match name {
        "toString" => s.into(),
        "toUpperCase" => s.to_uppercase().into(),
        "toLowerCase" => s.to_lowercase().into(),
        // JavaScript also counts the byte order mark as white space, but not U+0085.
        "trim" => {
            s.trim_matches(|c: char| c == '\u{feff}' || c.is_whitespace() && c != '\u{85}').into()
        }
        "includes" => find(&all, &arg, position(second, len, 0)).is_some().into(),
        "startsWith" => all[position(second, len, 0)..].starts_with(&arg).into(),
        "endsWith" => all[..position(second, len, len)].ends_with(&arg).into(),
        "indexOf" => find(&all, &arg, position(second, len, 0)).map_or((-1).into(), Value::from),
        "concat" => args.iter().fold(s.to_string(), |acc, a| acc + &to_string(a)).into(),
        "charAt" => {
            let at = args.first().and_then(to_number).unwrap_or(0.0).trunc();
            let at = if at < 0.0 { len } else { (at as usize).min(len) };
            text(&all[at..len.min(at + 1)])?
        }
        "slice" => text(&all[slice_range(len, args)])?,
        "substring" => {
            // Reversed bounds are swapped.
            let (a, b) = (position(args.first(), len, 0), position(second, len, len));
            text(&all[a.min(b)..a.max(b)])?
        }
        "split" => {
            // ToUint32, so -1 means no limit.
            let limit = match second {
                None | Some(Value::Null) => usize::MAX,
                Some(v) => to_number(v)
                    .filter(|n| n.is_finite())
                    .map_or(0, |n| (n.trunc().rem_euclid(4294967296.0)) as usize),
            };
            let parts: Vec<Value> = match args.first() {
                None => vec![s.into()],
                Some(by) if to_string(by).is_empty() => {
                    all.iter().map(|u| text(&[*u])).collect::<Result<_>>()?
                }
                Some(by) => s.split(&to_string(by)).map(Value::from).collect(),
            };
            parts.into_iter().take(limit).collect()
        }
        _ => return Err(format!("String.{name} is not supported").into()),
    })
}

fn array_method(mut a: Vec<Value>, name: &str, args: &[Value]) -> Result<Value> {
    let position = |a: &[Value]| {
        // As for `slice`, a negative start counts from the end.
        let from = slice_range(a.len(), args.get(1..).unwrap_or(&[])).start;
        let found = |v| strict_eq(v, args.first().unwrap_or(&Value::Null));
        (from..a.len()).find(|&i| found(&a[i]))
    };
    Ok(match name {
        "concat" => {
            for v in args {
                match v {
                    Value::Array(b) => a.extend(b.iter().cloned()),
                    v => a.push(v.clone()),
                }
            }
            Value::Array(a)
        }
        "slice" => Value::Array(a[slice_range(a.len(), args)].to_vec()),
        "indexOf" => position(&a).map_or((-1).into(), Value::from),
        "includes" => position(&a).is_some().into(),
        "join" => join(&a, &args.first().map_or(",".into(), to_string)).into(),
        "toString" => join(&a, ",").into(),
        _ => return Err(format!("Array.{name} is not supported").into()),
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::json;

    use super::*;
    use crate::{state, statechart, Event};

    fn run<T>(f: impl FnOnce(&Context<'_>) -> T) -> T {
        let chart = statechart().child(state("s")).child(state("t")).build().unwrap();
        let data = json!({"n": 3, "s": "abc", "a": [1, 2], "o": {"k": 1}, "u": null});
        let event = Event::new("go").with_data(json!({"x": 5}));
        let active = BTreeSet::from([1]);
        f(&Context {
            chart: &chart,
            data: data.as_object().unwrap(),
            event: Some(&event),
            active: &active,
            session_id: "sid",
        })
    }

    fn ok(src: &str) -> Value {
        run(|c| EcmaModel::default().evaluate(src, c)).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Rule: W3C SCXML B.2; ECMA-262: the evaluator MUST give JavaScript's value for arithmetic,
    ///   string concatenation, comparisons, logical operators, ?:, typeof, in, In(), _event,
    ///   _sessionid, arrays, object literals, Math, escapes and comments.
    /// Given: n = 3, s = "abc", a = [1, 2], o = {k: ...}, u = null, event go with data x = 5, session
    ///   sid, state s active; 27 expressions.
    /// When: each is evaluated.
    /// Then: each gives its value in the table.
    /// Kind: standard
    /// Catches: wrong precedence, coercion, or a missing operator or built-in.
    #[test]
    fn expressions() {
        for (src, want) in [
            ("1 + 2 * 3 - 4 / 2", json!(5)),
            ("7 % 4 + 0x10", json!(19)),
            ("10 - 3 - 2", json!(5)),
            ("1 / 4", json!(0.25)),
            ("'a' + 1 + 2", json!("a12")),
            ("1 + 2 + 'a'", json!("3a")),
            ("-n + +'4'", json!(1)),
            ("n == '3' && n !== '3'", json!(true)),
            ("!u || n", json!(true)),
            ("u || 'default'", json!("default")),
            ("0 || 'x' && 'y'", json!("y")),
            ("n > 2 ? 'big' : 'small'", json!("big")),
            ("typeof missing === 'undefined'", json!(true)),
            ("typeof o + typeof s + typeof n + typeof true", json!("objectstringnumberboolean")),
            ("_event.data.x + _event['data']['x']", json!(10)),
            ("_event.name + _sessionid", json!("gosid")),
            ("'k' in o && !('z' in o)", json!(true)),
            ("In('s') && !In('t') && !In('nope')", json!(true)),
            ("[].concat(a, [3], 4)", json!([1, 2, 3, 4])),
            ("a.indexOf(2) + a.length", json!(3)),
            ("s.slice(-2) + s.substring(2, 0) + s.length", json!("bcab3")),
            ("{x: 1, 'y z': [n]}", json!({"x": 1, "y z": [3]})),
            ("Math.max(1, n, 2) + Math.round(-2.5) + Math.floor(1.9)", json!(2)),
            ("'b' > 'a' && '10' < 9 == false", json!(true)),
            ("\"q\\\"\\u0041\"", json!("q\"A")),
            ("o.missing", json!(null)),
            ("(1 /* c */ + 2) // d", json!(3)),
        ] {
            assert_eq!(ok(src), want, "{src}");
        }
    }

    /// Rule: src/ecma.rs; README.md, Differences from JavaScript: syntax errors, undeclared names,
    ///   properties of null, 1/0 (infinity), 'a' * 2 (NaN), unknown functions, assignment in an
    ///   expression, and lone surrogates MUST be errors.
    /// Given: 17 such sources.
    /// When: each is evaluated.
    /// Then: each is an error.
    /// Kind: project
    /// Catches: an evaluator that gives a value where the subset promises an error.
    #[test]
    fn errors() {
        for src in [
            "",
            "return",
            "missing",
            "u.x",
            "1 +",
            "(1",
            "1 2",
            "'open",
            "1/0",
            "'a' * 2",
            "f(1)",
            "s.nope()",
            "@",
            "function(){}",
            "n = 4",
            "'\\uD800'",
            "a[",
        ] {
            assert!(run(|c| EcmaModel::default().evaluate(src, c)).is_err(), "{src:?}");
        }
    }

    /// Rule: src/expr.rs: input with 100,000 nested openers, and a chain of 5000 operators, MUST be
    ///   an error, and MUST NOT overflow the stack.
    /// Given: "(", "[", "!", "-", "1+(", "a[", "typeof " each repeated 100,000 times; "1+" 5000
    ///   times.
    /// When: each is evaluated.
    /// Then: each is an error.
    /// Kind: project
    /// Catches: a recursive parser without a depth or length limit.
    #[test]
    fn hostile_nesting_is_an_error_not_a_crash() {
        for src in ["(", "[", "!", "-", "1+(", "a[", "typeof "].map(|s| s.repeat(100_000)) {
            assert!(run(|c| EcmaModel::default().evaluate(&src, c)).is_err());
        }
        assert!(run(|c| EcmaModel::default().evaluate(&"1+".repeat(5000), c)).is_err());
    }

    /// Rule: src/ecma.rs, run_script: a script MUST become Ops in order: var with and without a
    ///   value, compound assignment, property writes, ++; calls, if, for, two statements on one
    ///   line, and an assignment without a value MUST be errors.
    /// Given: n = 3, o, a = [1, ...]; the script var x = n + 1, y; x *= 2; o.k = x; a[0]++ with a
    ///   comment; and five bad scripts.
    /// When: each is run.
    /// Then: x = 4, y = null, x = 8, o.k = 8, a[0] = 2, in that order; each bad script is an error.
    /// Kind: project
    /// Catches: statements dropped, reordered, or unsupported ones accepted.
    #[test]
    fn scripts() {
        let ops = |src: &str| run(|c| EcmaModel::default().run_script(src, c));
        assert_eq!(
            ops("var x = n + 1, y; x *= 2\n o.k = x; a[0]++; // done").unwrap(),
            vec![
                Op::assign("x", 4),
                Op::assign("y", Value::Null),
                Op::assign("x", 8),
                Op::assign("o.k", 8),
                Op::assign("a[0]", 2),
            ]
        );
        for src in ["f()", "if (x) y = 1", "x = 1 y = 2", "for(;;) {}", "x ="] {
            assert!(ops(src).is_err(), "{src}");
        }
    }
}

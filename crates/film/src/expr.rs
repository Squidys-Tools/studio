//! The expression language shots, poses and cues are written in: numbers, `+ - * /`,
//! parentheses, calls, dotted names (`t`, `camera.distance`, `blot.camera.target`),
//! `$param` and `@anchor` / `@anchor.field`.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Num(f64),
    Path(Vec<String>),
    Param(String),
    Anchor(String, Option<String>),
    Neg(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    /// `[x, y]` in JSON.
    Vec2(Box<Expr>, Box<Expr>),
    /// `.x` or `.y` of a vector-valued expression; made when a vector field is split.
    Member(Box<Expr>, &'static str),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Num(f64),
    Vec2(f64, f64),
}

impl Value {
    pub fn num(self) -> Result<f64, String> {
        match self {
            Value::Num(n) => Ok(n),
            Value::Vec2(..) => Err("expected a number, got a vector".into()),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Num(n) => write!(f, "{n}"),
            Value::Vec2(x, y) => write!(f, "[{x}, {y}]"),
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct ParseError {
    pub source: String,
    pub pos: usize,
    pub msg: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} in `{}` at column {}",
            self.msg,
            self.source,
            self.pos + 1
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Param(String),
    Anchor(String),
    Dot,
    Comma,
    LParen,
    RParen,
    Op(Op),
}

fn lex(src: &str) -> Result<Vec<(usize, Tok)>, ParseError> {
    let err = |pos: usize, msg: &str| ParseError {
        source: src.to_string(),
        pos,
        msg: msg.to_string(),
    };
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let ident_char = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    while i < bytes.len() {
        let c = bytes[i];
        let start = i;
        match c {
            b' ' | b'\t' | b'\n' | b'\r' => {
                i += 1;
                continue;
            }
            b'0'..=b'9' => {
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                    i += 1;
                    if i < bytes.len() && (bytes[i] == b'-' || bytes[i] == b'+') {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let n = src[start..i]
                    .parse::<f64>()
                    .map_err(|_| err(start, "bad number"))?;
                out.push((start, Tok::Num(n)));
                continue;
            }
            b'$' | b'@' => {
                i += 1;
                // Anchor names may hold hyphens (`hero-card`), but only between letters, so
                // `@a-1` still reads as a subtraction.
                while i < bytes.len()
                    && (ident_char(bytes[i])
                        || (c == b'@'
                            && bytes[i] == b'-'
                            && i + 1 < bytes.len()
                            && bytes[i + 1].is_ascii_alphabetic()))
                {
                    i += 1;
                }
                if i == start + 1 {
                    return Err(err(start, "expected a name"));
                }
                let name = src[start + 1..i].to_string();
                out.push((
                    start,
                    if c == b'$' {
                        Tok::Param(name)
                    } else {
                        Tok::Anchor(name)
                    },
                ));
                continue;
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                while i < bytes.len() && ident_char(bytes[i]) {
                    i += 1;
                }
                out.push((start, Tok::Ident(src[start..i].to_string())));
                continue;
            }
            b'.' => out.push((start, Tok::Dot)),
            b',' => out.push((start, Tok::Comma)),
            b'(' => out.push((start, Tok::LParen)),
            b')' => out.push((start, Tok::RParen)),
            b'+' => out.push((start, Tok::Op(Op::Add))),
            b'-' => out.push((start, Tok::Op(Op::Sub))),
            b'*' => out.push((start, Tok::Op(Op::Mul))),
            b'/' => out.push((start, Tok::Op(Op::Div))),
            _ => return Err(err(start, &format!("unexpected `{}`", c as char))),
        }
        i += 1;
    }
    Ok(out)
}

struct Parser<'a> {
    src: &'a str,
    toks: Vec<(usize, Tok)>,
    i: usize,
}

impl Parser<'_> {
    fn err(&self, msg: &str) -> ParseError {
        ParseError {
            source: self.src.to_string(),
            pos: self.toks.get(self.i).map_or(self.src.len(), |t| t.0),
            msg: msg.to_string(),
        }
    }
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.i).map(|t| &t.1)
    }
    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.i).map(|t| t.1.clone());
        self.i += 1;
        t
    }
    fn sum(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.product()?;
        while let Some(Tok::Op(op @ (Op::Add | Op::Sub))) = self.peek().cloned() {
            self.i += 1;
            left = Expr::Bin(op, Box::new(left), Box::new(self.product()?));
        }
        Ok(left)
    }
    fn product(&mut self) -> Result<Expr, ParseError> {
        let mut left = self.unary()?;
        while let Some(Tok::Op(op @ (Op::Mul | Op::Div))) = self.peek().cloned() {
            self.i += 1;
            left = Expr::Bin(op, Box::new(left), Box::new(self.unary()?));
        }
        Ok(left)
    }
    fn unary(&mut self) -> Result<Expr, ParseError> {
        if self.peek() == Some(&Tok::Op(Op::Sub)) {
            self.i += 1;
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        self.primary()
    }
    fn name_after_dot(&mut self) -> Result<String, ParseError> {
        match self.next() {
            Some(Tok::Ident(name)) => Ok(name),
            _ => {
                self.i -= 1;
                Err(self.err("expected a name after `.`"))
            }
        }
    }
    fn primary(&mut self) -> Result<Expr, ParseError> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Expr::Num(n)),
            Some(Tok::Param(name)) => Ok(Expr::Param(name)),
            Some(Tok::Anchor(name)) => {
                let field = if self.peek() == Some(&Tok::Dot) {
                    self.i += 1;
                    Some(self.name_after_dot()?)
                } else {
                    None
                };
                Ok(Expr::Anchor(name, field))
            }
            Some(Tok::LParen) => {
                let inner = self.sum()?;
                if self.next() != Some(Tok::RParen) {
                    self.i -= 1;
                    return Err(self.err("expected `)`"));
                }
                Ok(inner)
            }
            Some(Tok::Ident(first)) => {
                let mut path = vec![first];
                while self.peek() == Some(&Tok::Dot) {
                    self.i += 1;
                    path.push(self.name_after_dot()?);
                }
                if self.peek() == Some(&Tok::LParen) && path.len() == 1 {
                    self.i += 1;
                    let mut args = Vec::new();
                    if self.peek() != Some(&Tok::RParen) {
                        loop {
                            args.push(self.sum()?);
                            match self.next() {
                                Some(Tok::Comma) => continue,
                                Some(Tok::RParen) => break,
                                _ => {
                                    self.i -= 1;
                                    return Err(self.err("expected `,` or `)`"));
                                }
                            }
                        }
                    } else {
                        self.i += 1;
                    }
                    return Ok(Expr::Call(path.pop().unwrap(), args));
                }
                Ok(Expr::Path(path))
            }
            _ => {
                self.i -= 1;
                // An expression that stops after an operator is often a `$name` the shell
                // expanded to nothing.
                if self.i >= self.toks.len()
                    && self
                        .src
                        .trim_end()
                        .ends_with(['+', '-', '*', '/', '(', ','])
                {
                    return Err(self.err(
                        "expected a value (it ends early: a `$name` written in a shell may have been expanded away; single-quote it)",
                    ));
                }
                Err(self.err("expected a value"))
            }
        }
    }
}

pub fn parse(src: &str) -> Result<Expr, ParseError> {
    let toks = lex(src)?;
    let mut parser = Parser { src, toks, i: 0 };
    let expr = parser.sum()?;
    if parser.i < parser.toks.len() {
        return Err(parser.err("unexpected input"));
    }
    Ok(expr)
}

/// Builtin functions and their arity. `focus` reads the frame's camera, so the evaluator
/// handles it; the rest are pure.
pub const FUNCTIONS: &[(&str, usize)] = &[
    ("sin", 1),
    ("cos", 1),
    ("tan", 1),
    ("abs", 1),
    ("sqrt", 1),
    ("floor", 1),
    ("ceil", 1),
    ("round", 1),
    ("min", 2),
    ("max", 2),
    ("pow", 2),
    ("clamp", 3),
    ("clamp01", 1),
    ("lerp", 3),
    ("linear", 1),
    ("inCubic", 1),
    ("outCubic", 1),
    ("inOutCubic", 1),
    ("progress", 3),
    ("ramp", 3),
    ("vec", 2),
    ("focus", 1),
];

pub fn clamp01(x: f64) -> f64 {
    x.clamp(0.0, 1.0)
}
pub fn lerp(a: f64, b: f64, u: f64) -> f64 {
    a + (b - a) * u
}
pub fn in_out_cubic(u: f64) -> f64 {
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        1.0 - (-2.0 * u + 2.0).powf(3.0) / 2.0
    }
}
pub fn out_cubic(u: f64) -> f64 {
    1.0 - (1.0 - u).powf(3.0)
}

pub fn call(name: &str, args: &[Value]) -> Result<Value, String> {
    let n = |i: usize| args[i].num();
    let f1 = |f: fn(f64) -> f64| Ok(Value::Num(f(n(0)?)));
    match name {
        "sin" => f1(f64::sin),
        "cos" => f1(f64::cos),
        "tan" => f1(f64::tan),
        "abs" => f1(f64::abs),
        "sqrt" => f1(f64::sqrt),
        "floor" => f1(f64::floor),
        "ceil" => f1(f64::ceil),
        "round" => f1(f64::round),
        "min" => Ok(Value::Num(n(0)?.min(n(1)?))),
        "max" => Ok(Value::Num(n(0)?.max(n(1)?))),
        "pow" => Ok(Value::Num(n(0)?.powf(n(1)?))),
        "clamp" => Ok(Value::Num(n(0)?.clamp(n(1)?, n(2)?))),
        "clamp01" => f1(clamp01),
        "linear" => f1(|u| u),
        "inCubic" => f1(|u| u * u * u),
        "outCubic" => f1(out_cubic),
        "inOutCubic" => f1(in_out_cubic),
        "progress" => Ok(Value::Num(clamp01((n(0)? - n(1)?) / (n(2)? - n(1)?)))),
        "ramp" => Ok(Value::Num(in_out_cubic(clamp01(
            (n(0)? - n(1)?) / (n(2)? - n(1)?),
        )))),
        "vec" => Ok(Value::Vec2(n(0)?, n(1)?)),
        "lerp" => {
            let k = n(2)?;
            match (args[0], args[1]) {
                (Value::Num(a), Value::Num(b)) => Ok(Value::Num(lerp(a, b, k))),
                (Value::Vec2(ax, ay), Value::Vec2(bx, by)) => {
                    Ok(Value::Vec2(lerp(ax, bx, k), lerp(ay, by, k)))
                }
                _ => Err("lerp needs two numbers or two vectors".into()),
            }
        }
        _ => Err(format!("unknown function `{name}`")),
    }
}

pub fn binary(op: Op, a: Value, b: Value) -> Result<Value, String> {
    use Value::{Num, Vec2};
    let f = |x: f64, y: f64| match op {
        Op::Add => x + y,
        Op::Sub => x - y,
        Op::Mul => x * y,
        Op::Div => x / y,
    };
    match (a, b, op) {
        (Num(x), Num(y), _) => Ok(Num(f(x, y))),
        (Vec2(ax, ay), Vec2(bx, by), Op::Add | Op::Sub) => Ok(Vec2(f(ax, bx), f(ay, by))),
        (Vec2(ax, ay), Num(k), Op::Mul | Op::Div) => Ok(Vec2(f(ax, k), f(ay, k))),
        (Num(k), Vec2(bx, by), Op::Mul) => Ok(Vec2(k * bx, k * by)),
        _ => Err("cannot combine a number and a vector that way".into()),
    }
}

/// Every name an expression reads, for static checks: `(kind, name)` with kind one of
/// `path`, `param`, `anchor`, `call`.
pub fn visit<'a>(expr: &'a Expr, out: &mut Vec<(&'static str, String, Option<&'a [Expr]>)>) {
    match expr {
        Expr::Num(_) => {}
        Expr::Path(p) => out.push(("path", p.join("."), None)),
        Expr::Param(p) => out.push(("param", p.clone(), None)),
        Expr::Anchor(a, field) => out.push((
            "anchor",
            match field {
                Some(f) => format!("{a}.{f}"),
                None => a.clone(),
            },
            None,
        )),
        Expr::Neg(e) | Expr::Member(e, _) => visit(e, out),
        Expr::Bin(_, a, b) | Expr::Vec2(a, b) => {
            visit(a, out);
            visit(b, out);
        }
        Expr::Call(name, args) => {
            out.push(("call", name.clone(), Some(args)));
            for a in args {
                visit(a, out);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_precedence_and_names() {
        let e = parse("blot.camera.distance + 6 - 6 * inOutCubic(u)").unwrap();
        let Expr::Bin(Op::Sub, left, _) = e else {
            panic!()
        };
        assert!(matches!(*left, Expr::Bin(Op::Add, _, _)));
        assert_eq!(
            parse("@hero-card.x - 5").unwrap(),
            Expr::Bin(
                Op::Sub,
                Box::new(Expr::Anchor("hero-card".into(), Some("x".into()))),
                Box::new(Expr::Num(5.0))
            )
        );
        assert_eq!(
            parse("-$a").unwrap(),
            Expr::Neg(Box::new(Expr::Param("a".into())))
        );
    }

    #[test]
    fn reports_where_parsing_failed() {
        let e = parse("lerp(1, 2").unwrap_err();
        assert_eq!(
            e.to_string(),
            "expected `,` or `)` in `lerp(1, 2` at column 10"
        );
        assert!(parse("1 +").is_err());
        assert!(parse("a.").is_err());
    }
}

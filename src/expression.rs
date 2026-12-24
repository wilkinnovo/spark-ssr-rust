//! Small, bounded, pure HTML expression language. No eval, calls, writes,
//! dynamic property access, JS runtime, or access outside the provided data.
use crate::Result;
use serde_json::{Value, json};
#[derive(Clone, Debug)]
pub(crate) enum Expr {
    Literal(Value),
    Path(String),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Binary(Box<Expr>, String, Box<Expr>),
    Choose(Box<Expr>, Box<Expr>, Box<Expr>),
}
#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Word(String),
    Lit(Value),
    Op(String),
    End,
}
fn lex(s: &str) -> Result<Vec<Tok>> {
    if s.len() > 1024 {
        return Err("HTML expression exceeds 1024 bytes".into());
    }
    let b = s.as_bytes();
    let mut i = 0;
    let mut ts = Vec::new();
    while i < b.len() {
        if ts.len() >= 128 {
            return Err("HTML expression has too many tokens".into());
        }
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        let start = i;
        if matches!(b[i], b'\'' | b'"') {
            let quote = b[i];
            i += 1;
            let mut val = String::new();
            let mut end = false;
            while i < b.len() {
                let c = s[i..].chars().next().unwrap();
                i += c.len_utf8();
                if c as u32 == quote as u32 {
                    end = true;
                    break;
                }
                if c == '\\' {
                    let e = s[i..]
                        .chars()
                        .next()
                        .ok_or("unterminated expression escape")?;
                    i += e.len_utf8();
                    val.push(match e {
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        '\\' => '\\',
                        '\'' => '\'',
                        '"' => '"',
                        _ => return Err("unsupported expression escape".into()),
                    });
                } else {
                    val.push(c)
                }
            }
            if !end {
                return Err("unterminated expression string".into());
            }
            ts.push(Tok::Lit(json!(val)));
            continue;
        }
        if b[i].is_ascii_digit() {
            i += 1;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1
            }
            ts.push(Tok::Lit(serde_json::from_str(&s[start..i])?));
            continue;
        }
        if b[i].is_ascii_alphabetic() || b[i] == b'_' {
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'.') {
                i += 1
            }
            let w = &s[start..i];
            if w.split('.').any(|p| {
                p.is_empty() || !(p.as_bytes()[0].is_ascii_alphabetic() || p.starts_with('_'))
            }) {
                return Err("invalid expression path".into());
            }
            ts.push(match w {
                "true" => Tok::Lit(json!(true)),
                "false" => Tok::Lit(json!(false)),
                "null" => Tok::Lit(Value::Null),
                _ => Tok::Word(w.into()),
            });
            continue;
        }
        let op = [
            "===", "!==", "==", "!=", "<=", ">=", "&&", "||", "??", "<", ">", "+", "-", "*", "/",
            "%", "!", "?", ":", "(", ")",
        ]
        .into_iter()
        .find(|op| s[i..].starts_with(op))
        .ok_or("unsupported HTML expression token")?;
        i += op.len();
        ts.push(Tok::Op(op.into()));
    }
    ts.push(Tok::End);
    Ok(ts)
}
struct Parser {
    tokens: Vec<Tok>,
    pos: usize,
}
impl Parser {
    fn is(&self, s: &str) -> bool {
        matches!(&self.tokens[self.pos],Tok::Op(op) if op==s)
    }
    fn eat(&mut self, s: &str) -> bool {
        if self.is(s) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn need(&mut self, s: &str) -> Result<()> {
        if self.eat(s) {
            Ok(())
        } else {
            Err(format!("expected {s} in HTML expression").into())
        }
    }
    fn primary(&mut self) -> Result<Expr> {
        if self.eat("!") {
            return Ok(Expr::Not(Box::new(self.primary()?)));
        }
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.primary()?)));
        }
        if self.eat("(") {
            let e = self.parse(0)?;
            self.need(")")?;
            return Ok(e);
        }
        let t = self
            .tokens
            .get(self.pos)
            .ok_or("missing expression")?
            .clone();
        match t {
            Tok::Lit(v) => {
                self.pos += 1;
                Ok(Expr::Literal(v))
            }
            Tok::Word(s) => {
                self.pos += 1;
                Ok(Expr::Path(s))
            }
            _ => Err("expected a scalar or data path".into()),
        }
    }
    fn parse(&mut self, min: u8) -> Result<Expr> {
        let mut left = self.primary()?;
        while let Tok::Op(op) = self.tokens[self.pos].clone() {
            let prec = match op.as_str() {
                "??" | "||" => 1,
                "&&" => 2,
                "==" | "===" | "!=" | "!==" => 3,
                "<" | ">" | "<=" | ">=" => 4,
                "+" | "-" => 5,
                "*" | "/" | "%" => 6,
                _ => break,
            };
            if prec < min {
                break;
            }
            self.pos += 1;
            let right = self.parse(prec + 1)?;
            left = Expr::Binary(Box::new(left), op, Box::new(right));
        }
        if min == 0 && self.eat("?") {
            let yes = self.parse(0)?;
            self.need(":")?;
            let no = self.parse(0)?;
            left = Expr::Choose(Box::new(left), Box::new(yes), Box::new(no))
        }
        Ok(left)
    }
}
pub(crate) fn truth(v: &Value) -> bool {
    match v {
        Value::Array(a) => !a.is_empty(),
        Value::Object(a) => !a.is_empty(),
        Value::Bool(v) => *v,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.),
        Value::String(s) => !s.is_empty(),
        Value::Null => false,
    }
}
pub(crate) fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}
fn number(n: f64) -> Value {
    if !n.is_finite() {
        return Value::Null;
    }
    if n.fract() == 0. && n >= i64::MIN as f64 && n < i64::MAX as f64 {
        json!(n as i64)
    } else {
        json!(n)
    }
}
impl Expr {
    pub(crate) fn parse(input: &str) -> Result<Self> {
        let mut p = Parser {
            tokens: lex(input)?,
            pos: 0,
        };
        let v = p.parse(0)?;
        if p.tokens[p.pos] != Tok::End {
            return Err("unexpected HTML expression suffix".into());
        }
        Ok(v)
    }
    pub(crate) fn roots(&self, out: &mut std::collections::BTreeSet<String>) {
        match self {
            Self::Path(p) => {
                out.insert(p.split('.').next().unwrap_or(p).to_owned());
            }
            Self::Literal(_) => {}
            Self::Not(a) | Self::Neg(a) => a.roots(out),
            Self::Binary(a, _, b) => {
                a.roots(out);
                b.roots(out);
            }
            Self::Choose(a, b, c) => {
                a.roots(out);
                b.roots(out);
                c.roots(out);
            }
        }
    }
    pub(crate) fn session_only(&self) -> bool {
        match self {
            Self::Literal(_) => true,
            Self::Path(p) => p == "session" || p.starts_with("session."),
            Self::Not(e) | Self::Neg(e) => e.session_only(),
            Self::Binary(a, _, b) => a.session_only() && b.session_only(),
            Self::Choose(a, b, c) => a.session_only() && b.session_only() && c.session_only(),
        }
    }
    pub(crate) fn eval(&self, lookup: &impl Fn(&str) -> Option<Value>) -> Value {
        match self {
            Self::Literal(v) => v.clone(),
            Self::Path(p) => lookup(p)
                .or_else(|| {
                    p.strip_suffix(".length")
                        .and_then(lookup)
                        .and_then(|v| match v {
                            Value::Array(a) => Some(json!(a.len())),
                            Value::String(s) => Some(json!(s.encode_utf16().count())),
                            _ => None,
                        })
                })
                .unwrap_or(Value::Null),
            Self::Not(e) => json!(!truth(&e.eval(lookup))),
            Self::Neg(e) => e
                .eval(lookup)
                .as_f64()
                .map(|v| number(-v))
                .unwrap_or(Value::Null),
            Self::Choose(c, y, n) => {
                if truth(&c.eval(lookup)) {
                    y.eval(lookup)
                } else {
                    n.eval(lookup)
                }
            }
            Self::Binary(a, op, b) => {
                let left = a.eval(lookup);
                match op.as_str() {
                    "||" => return if truth(&left) { left } else { b.eval(lookup) },
                    "&&" => return if truth(&left) { b.eval(lookup) } else { left },
                    "??" => return if left.is_null() { b.eval(lookup) } else { left },
                    _ => {}
                }
                let right = b.eval(lookup);
                let nums = left.as_f64().zip(right.as_f64());
                let eq = nums.map_or(left == right, |(a, b)| a == b);
                match op.as_str() {
                    "==" | "===" => json!(eq),
                    "!=" | "!==" => json!(!eq),
                    "<" => json!(nums.is_some_and(|(a, b)| a < b)),
                    ">" => json!(nums.is_some_and(|(a, b)| a > b)),
                    "<=" => json!(nums.is_some_and(|(a, b)| a <= b)),
                    ">=" => json!(nums.is_some_and(|(a, b)| a >= b)),
                    "+" if left.is_string() || right.is_string() => {
                        json!(scalar(&left) + &scalar(&right))
                    }
                    "+" | "-" | "*" | "/" | "%" => nums
                        .map(|(a, b)| {
                            number(match op.as_str() {
                                "+" => a + b,
                                "-" => a - b,
                                "*" => a * b,
                                "/" => a / b,
                                _ => a % b,
                            })
                        })
                        .unwrap_or(Value::Null),
                    _ => Value::Null,
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pure_expressions() {
        let find = |p: &str| match p {
            "a" => Some(json!(2)),
            "b" => Some(json!(3)),
            "rows" => Some(json!([1, 2])),
            _ => None,
        };
        for (expr, result) in [
            ("a < b && rows.length === 2 ? 'yes' : 'no'", json!("yes")),
            ("a+b*2", json!(8)),
            ("missing ?? 'fallback'", json!("fallback")),
            ("false || 'x'", json!("x")),
        ] {
            assert_eq!(Expr::parse(expr).unwrap().eval(&find), result, "{expr}")
        }
        assert!(Expr::parse("fetch('https://example.invalid')").is_err());
        assert!(Expr::parse("a=7").is_err());
    }
}

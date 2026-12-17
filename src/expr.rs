//! The small part of JavaScript that Maestro flows use inside `${…}`: variables, text, numbers, comparisons,
//! `&&`/`||`/`!`, `a ? b : c`, common string methods, and `output.x = …`. Anything else is an error that names it,
//! never a wrong value.

use anyhow::{Result, bail};
use std::collections::HashMap;

pub type Vars = HashMap<String, String>;

#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Text(String),
    Num(f64),
    Bool(bool),
    Undefined,
}

impl Val {
    pub fn truthy(&self) -> bool {
        match self {
            Val::Text(s) => !s.is_empty(),
            Val::Num(n) => *n != 0.0 && !n.is_nan(),
            Val::Bool(b) => *b,
            Val::Undefined => false,
        }
    }

    pub fn text(&self) -> String {
        match self {
            Val::Text(s) => s.clone(),
            Val::Num(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", *n as i64),
            Val::Num(n) => n.to_string(),
            Val::Bool(b) => b.to_string(),
            Val::Undefined => "undefined".into(),
        }
    }

    fn num(&self) -> f64 {
        match self {
            Val::Text(s) if s.trim().is_empty() => 0.0,
            Val::Text(s) => s.trim().parse().unwrap_or(f64::NAN),
            Val::Num(n) => *n,
            Val::Bool(b) => f64::from(u8::from(*b)),
            Val::Undefined => f64::NAN,
        }
    }

    fn same(&self, o: &Val, strict: bool) -> bool {
        match (self, o) {
            (Val::Text(a), Val::Text(b)) => a == b,
            (Val::Undefined, Val::Undefined) => true,
            (Val::Undefined, _) | (_, Val::Undefined) => false,
            (Val::Bool(a), Val::Bool(b)) => a == b,
            (Val::Num(a), Val::Num(b)) => a == b,
            _ => !strict && self.num() == o.num(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Text(String),
    Num(f64),
    Name(String),
    Op(&'static str),
}

const OPS: &[&str] = &[
    "===", "!==", "==", "!=", "<=", ">=", "&&", "||", "??", "<", ">", "=", "+", "-", "*", "/", "%", "!", "?", ":", "(", ")", ",", ".", ";",
];

fn tokens(src: &str) -> Result<Vec<Tok>> {
    let c: Vec<char> = src.chars().collect();
    let (mut i, mut out) = (0, vec![]);
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if matches!(ch, '"' | '\'' | '`') {
            let mut s = String::new();
            i += 1;
            while i < c.len() && c[i] != ch {
                if c[i] == '\\' && i + 1 < c.len() {
                    i += 1;
                    s.push(match c[i] {
                        'n' => '\n',
                        't' => '\t',
                        x => x,
                    });
                } else {
                    s.push(c[i]);
                }
                i += 1;
            }
            if i >= c.len() {
                bail!("text that does not end in `{src}`");
            }
            if ch == '`' && s.contains("${") {
                bail!("`{src}`: template text inside an expression is not supported; join with +");
            }
            i += 1;
            out.push(Tok::Text(s));
        } else if ch.is_ascii_digit() {
            let from = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.' && c.get(i + 1).is_some_and(char::is_ascii_digit)) {
                i += 1;
            }
            out.push(Tok::Num(c[from..i].iter().collect::<String>().parse()?));
        } else if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let from = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '$') {
                i += 1;
            }
            out.push(Tok::Name(c[from..i].iter().collect()));
        } else {
            let rest: String = c[i..c.len().min(i + 3)].iter().collect();
            let Some(op) = OPS.iter().find(|o| rest.starts_with(**o)) else {
                bail!("`{ch}` in `{src}` is JavaScript graphene does not run");
            };
            i += op.len();
            out.push(Tok::Op(op));
        }
    }
    Ok(out)
}

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Tok>,
    at: usize,
    lookup: &'a dyn Fn(&str) -> Option<String>,
}

impl Parser<'_> {
    fn eat(&mut self, op: &str) -> bool {
        let hit = matches!(self.toks.get(self.at), Some(Tok::Op(o)) if *o == op);
        self.at += usize::from(hit);
        hit
    }

    fn need(&mut self, op: &str) -> Result<()> {
        if !self.eat(op) {
            bail!("expected `{op}` in `{}`", self.src);
        }
        Ok(())
    }

    fn any(&mut self, ops: &[&'static str]) -> Option<&'static str> {
        ops.iter().copied().find(|o| self.eat(o))
    }

    // (Both sides are always worked out: nothing here has side effects.)
    fn ternary(&mut self) -> Result<Val> {
        let cond = self.or()?;
        if !self.eat("?") {
            return Ok(cond);
        }
        let yes = self.ternary()?;
        self.need(":")?;
        let no = self.ternary()?;
        Ok(if cond.truthy() { yes } else { no })
    }

    fn or(&mut self) -> Result<Val> {
        let mut a = self.and()?;
        while let Some(op) = self.any(&["||", "??"]) {
            let b = self.and()?;
            let keep = if op == "||" { a.truthy() } else { a != Val::Undefined };
            a = if keep { a } else { b };
        }
        Ok(a)
    }

    fn and(&mut self) -> Result<Val> {
        let mut a = self.equal()?;
        while self.eat("&&") {
            let b = self.equal()?;
            a = if a.truthy() { b } else { a };
        }
        Ok(a)
    }

    fn equal(&mut self) -> Result<Val> {
        let mut a = self.order()?;
        while let Some(op) = self.any(&["===", "!==", "==", "!="]) {
            let b = self.order()?;
            a = Val::Bool(a.same(&b, op.len() == 3) == !op.starts_with('!'));
        }
        Ok(a)
    }

    fn order(&mut self) -> Result<Val> {
        let mut a = self.sum()?;
        while let Some(op) = self.any(&["<=", ">=", "<", ">"]) {
            let b = self.sum()?;
            let ord = match (&a, &b) {
                (Val::Text(x), Val::Text(y)) => Some(x.cmp(y)),
                _ => a.num().partial_cmp(&b.num()),
            };
            a = Val::Bool(ord.is_some_and(|o| match op {
                "<" => o.is_lt(),
                ">" => o.is_gt(),
                "<=" => o.is_le(),
                _ => o.is_ge(),
            }));
        }
        Ok(a)
    }

    fn sum(&mut self) -> Result<Val> {
        let mut a = self.product()?;
        while let Some(op) = self.any(&["+", "-"]) {
            let b = self.product()?;
            a = match (op, &a, &b) {
                ("+", Val::Text(_), _) | ("+", _, Val::Text(_)) => Val::Text(a.text() + &b.text()),
                ("+", ..) => Val::Num(a.num() + b.num()),
                _ => Val::Num(a.num() - b.num()),
            };
        }
        Ok(a)
    }

    fn product(&mut self) -> Result<Val> {
        let mut a = self.unary()?;
        while let Some(op) = self.any(&["*", "/", "%"]) {
            let b = self.unary()?.num();
            a = Val::Num(match op {
                "*" => a.num() * b,
                "/" => a.num() / b,
                _ => a.num() % b,
            });
        }
        Ok(a)
    }

    fn unary(&mut self) -> Result<Val> {
        if self.eat("!") {
            return Ok(Val::Bool(!self.unary()?.truthy()));
        }
        if self.eat("-") {
            return Ok(Val::Num(-self.unary()?.num()));
        }
        self.value()
    }

    fn args(&mut self) -> Result<Vec<Val>> {
        let mut out = vec![];
        if self.eat(")") {
            return Ok(out);
        }
        loop {
            out.push(self.ternary()?);
            if self.eat(")") {
                return Ok(out);
            }
            self.need(",")?;
        }
    }

    fn value(&mut self) -> Result<Val> {
        let tok = self.toks.get(self.at).cloned();
        self.at += 1;
        let mut v = match tok {
            Some(Tok::Text(s)) => Val::Text(s),
            Some(Tok::Num(n)) => Val::Num(n),
            Some(Tok::Op("(")) => {
                let v = self.ternary()?;
                self.need(")")?;
                v
            }
            Some(Tok::Name(name)) => self.name(name)?,
            _ => bail!("`{}` is not an expression graphene can work out", self.src),
        };
        while self.eat(".") {
            let Some(Tok::Name(m)) = self.toks.get(self.at).cloned() else { bail!("a name is missing after `.` in `{}`", self.src) };
            self.at += 1;
            let args = if self.eat("(") { Some(self.args()?) } else { None };
            v = self.member(&v, &m, args)?;
        }
        Ok(v)
    }

    fn name(&mut self, name: String) -> Result<Val> {
        match name.as_str() {
            "true" => return Ok(Val::Bool(true)),
            "false" => return Ok(Val::Bool(false)),
            "undefined" | "null" => return Ok(Val::Undefined),
            _ => {}
        }
        if self.eat("(") {
            let a = self.args()?;
            let x = a.first().cloned().unwrap_or(Val::Undefined);
            return Ok(match name.as_str() {
                "parseInt" => {
                    let t = x.text();
                    let t = t.trim();
                    let n = t.char_indices().take_while(|(i, c)| c.is_ascii_digit() || *i == 0 && *c == '-').count();
                    Val::Num(t[..n].parse().unwrap_or(f64::NAN))
                }
                "parseFloat" | "Number" => Val::Num(x.num()),
                "String" => Val::Text(x.text()),
                "Boolean" => Val::Bool(x.truthy()),
                _ => bail!("`{name}(…)` in `{}` is JavaScript graphene does not run", self.src),
            });
        }
        // `output.x` and `maestro.x` are names of their own. (`json(…)`, objects and lists are not supported.)
        if matches!(name.as_str(), "output" | "maestro") {
            let mut full = name;
            while let (Some(Tok::Op(".")), Some(Tok::Name(n))) = (self.toks.get(self.at), self.toks.get(self.at + 1)) {
                // A method or property of the value, not part of its name.
                if n == "length" || matches!(self.toks.get(self.at + 2), Some(Tok::Op("("))) {
                    break;
                }
                full = format!("{full}.{n}");
                self.at += 2;
            }
            return Ok((self.lookup)(&full).map_or(Val::Undefined, Val::Text));
        }
        Ok((self.lookup)(&name).map_or(Val::Undefined, Val::Text))
    }

    fn member(&self, v: &Val, m: &str, args: Option<Vec<Val>>) -> Result<Val> {
        if *v == Val::Undefined {
            bail!("`{}`: `.{m}` of something that has no value", self.src);
        }
        let s = v.text();
        let arg = |i: usize| args.as_ref().and_then(|a| a.get(i)).map(Val::text).unwrap_or_default();
        let at = |i: usize, or: usize| args.as_ref().and_then(|a| a.get(i)).map_or(or, |v| (v.num().max(0.0) as usize).min(or));
        let n = s.chars().count();
        Ok(match (m, args.is_some()) {
            ("length", false) => Val::Num(n as f64),
            ("trim", true) => Val::Text(s.trim().into()),
            ("toLowerCase", true) => Val::Text(s.to_lowercase()),
            ("toUpperCase", true) => Val::Text(s.to_uppercase()),
            ("toString", true) => Val::Text(s),
            ("includes", true) => Val::Bool(s.contains(&arg(0))),
            ("startsWith", true) => Val::Bool(s.starts_with(&arg(0))),
            ("endsWith", true) => Val::Bool(s.ends_with(&arg(0))),
            ("replace", true) => Val::Text(s.replacen(&arg(0), &arg(1), 1)),
            ("replaceAll", true) => Val::Text(s.replace(&arg(0), &arg(1))),
            ("substring" | "slice", true) if args.as_ref().is_some_and(|a| a.iter().all(|x| x.num() >= 0.0)) => {
                let (a, b) = (at(0, n), at(1, n));
                Val::Text(s.chars().skip(a).take(b.saturating_sub(a)).collect())
            }
            _ => bail!("`.{m}` in `{}` is JavaScript graphene does not run", self.src),
        })
    }
}

/// The value of `src`. `lookup` gives variables (`NAME`, `output.x`, `maestro.copiedText`).
pub fn eval(src: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<Val> {
    let mut p = Parser { src, toks: tokens(src)?, at: 0, lookup };
    let v = p.ternary()?;
    if p.at < p.toks.len() {
        bail!("`{src}` is more JavaScript than graphene runs");
    }
    Ok(v)
}

/// Run `output.x = …; output.y = …`, or work out a single expression. Assigned names go into `set`.
pub fn run(src: &str, lookup: &dyn Fn(&str) -> Option<String>, set: &mut Vars) -> Result<Val> {
    let toks = tokens(src)?;
    let mut last = Val::Undefined;
    for stmt in toks.split(|t| *t == Tok::Op(";")).filter(|s| !s.is_empty()) {
        let eq = stmt.iter().position(|t| *t == Tok::Op("="));
        let (name, value) = match eq {
            Some(i) => {
                let name: String = stmt[..i]
                    .iter()
                    .map(|t| match t {
                        Tok::Name(n) => Ok(n.as_str()),
                        Tok::Op(".") => Ok("."),
                        _ => bail!("`{src}` is more JavaScript than graphene runs"),
                    })
                    .collect::<Result<_>>()?;
                if !name.starts_with("output.") && name != "maestro.copiedText" {
                    bail!("`{src}`: only `output.…` can be set");
                }
                (Some(name), &stmt[i + 1..])
            }
            None => (None, stmt),
        };
        let find = |n: &str| set.get(n).cloned().or_else(|| lookup(n));
        let mut p = Parser { src, toks: value.to_vec(), at: 0, lookup: &find };
        last = p.ternary()?;
        if p.at < p.toks.len() {
            bail!("`{src}` is more JavaScript than graphene runs");
        }
        if let Some(name) = name {
            set.insert(name, last.text());
        }
    }
    Ok(last)
}

/// The text up to the `}` that closes a `${`, quotes and nested braces respected, and what follows it.
fn until_close(s: &str) -> Option<(&str, &str)> {
    let (mut depth, mut quote, mut esc) = (0, None, false);
    for (i, c) in s.char_indices() {
        match quote {
            Some(_) if esc => esc = false,
            Some(_) if c == '\\' => esc = true,
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None => match c {
                '"' | '\'' | '`' => quote = Some(c),
                '{' => depth += 1,
                '}' if depth == 0 => return Some((&s[..i], &s[i + 1..])),
                '}' => depth -= 1,
                _ => {}
            },
        }
    }
    None
}

/// The expressions in the `${…}` of a text.
pub fn parts(s: &str) -> Vec<&str> {
    let (mut out, mut rest) = (vec![], s);
    while let Some((e, after)) = rest.find("${").and_then(|i| until_close(&rest[i + 2..])) {
        out.push(e);
        rest = after;
    }
    out
}

/// Replace every `${…}` in `s` by its value. A variable without one is an error that names it.
pub fn expand(s: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<String> {
    let (mut out, mut rest) = (String::new(), s);
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let Some((e, after)) = until_close(&rest[i + 2..]) else { bail!("`${{` without its `}}` in `{s}`") };
        match eval(e.trim(), lookup)? {
            Val::Undefined => bail!("${{{}}} has no value: pass it with `-e {}=…` or set it in the environment", e.trim(), e.trim()),
            v => out.push_str(&v.text()),
        }
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(n: &str) -> Option<String> {
        match n {
            "USER" => Some("asha".into()),
            "COUNT" => Some("3".into()),
            "output.total" => Some("250".into()),
            "maestro.copiedText" => Some(" Rs 250 ".into()),
            _ => None,
        }
    }

    #[test]
    fn works_out_what_flows_use() {
        for (src, want) in [
            ("USER || \"guest\"", "asha"),
            ("NOBODY || 'guest'", "guest"),
            ("'Hi ' + USER + '!'", "Hi asha!"),
            ("parseInt(COUNT) + 1", "4"),
            ("COUNT + 1", "31"),
            ("output.total == 250", "true"),
            ("output.total === 250", "false"),
            ("maestro.copiedText.trim().replace('Rs ', '') == output.total && !false", "true"),
            ("USER.length > 3 ? 'long' : 'short'", "long"),
            ("output.total.length", "3"),
            ("(1 + 2) * 3 - 4 / 2", "7"),
            ("USER.toUpperCase().substring(0, 2)", "AS"),
            ("NOBODY == null", "true"),
            ("parseInt('12px')", "12"),
        ] {
            assert_eq!(eval(src, &look).unwrap().text(), want, "{src}");
        }
    }

    #[test]
    fn never_guesses() {
        for src in ["http.get('x')", "[1, 2]", "USER.split(',')", "Math.random()", "1 +", "'open", "new Date()", "NOBODY.length"] {
            assert!(eval(src, &look).is_err(), "{src}");
        }
        let e = format!("{:#}", expand("Hi ${NOBODY}", &look).unwrap_err());
        assert!(e.contains("NOBODY") && e.contains("-e"), "{e}");
    }

    #[test]
    fn expands_and_assigns() {
        assert_eq!(expand("a ${USER} b ${'}' + COUNT} c", &look).unwrap(), "a asha b }3 c");
        assert_eq!(parts("x ${A || '}'} ${B}"), ["A || '}'", "B"]);
        let mut set = Vars::new();
        run("output.a = maestro.copiedText.trim(); output.b = output.a + '!'", &look, &mut set).unwrap();
        assert_eq!((set["output.a"].as_str(), set["output.b"].as_str()), ("Rs 250", "Rs 250!"));
        assert!(run("x = 1", &look, &mut set).is_err());
    }
}

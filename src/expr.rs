//! `${…}` in the texts of Maestro flows: where it starts and ends, and the variables it names. What is inside is
//! JavaScript (see `js.rs`); a plain name is looked up without it.

use anyhow::{Result, bail};
use std::collections::HashMap;

pub type Vars = HashMap<String, String>;

/// What an expression came to.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Val {
    pub text: String,
    pub truthy: bool,
    /// `undefined` or `null`.
    pub missing: bool,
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

/// The names a piece of JavaScript uses that may be variables of the flow: not properties (`a.name`), not the words of
/// the language, not what is inside quotes.
pub fn names(code: &str) -> Vec<String> {
    const OWN: &[&str] =
        &["output", "maestro", "http", "json", "console", "faker", "JSON", "Math", "Date", "String", "Number", "Object", "Array"];
    const WORDS: &[&str] = &[
        "var",
        "let",
        "const",
        "function",
        "return",
        "if",
        "else",
        "for",
        "while",
        "do",
        "of",
        "in",
        "new",
        "true",
        "false",
        "null",
        "undefined",
        "typeof",
        "throw",
        "try",
        "catch",
        "finally",
        "this",
        "async",
        "await",
        "break",
        "continue",
        "switch",
        "case",
        "class",
    ];
    let c: Vec<char> = code.chars().collect();
    let word = |ch: char| ch.is_alphanumeric() || ch == '_' || ch == '$';
    let (mut out, mut i, mut before): (Vec<String>, usize, char) = (vec![], 0, ' ');
    while i < c.len() {
        match c[i] {
            q @ ('"' | '\'') => {
                i += 1;
                while i < c.len() && c[i] != q && c[i] != '\n' {
                    i += 1 + usize::from(c[i] == '\\');
                }
                i += 1;
                before = q;
            }
            '/' if c.get(i + 1) == Some(&'/') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            ch if word(ch) => {
                let from = i;
                while i < c.len() && word(c[i]) {
                    i += 1;
                }
                let name: String = c[from..i].iter().collect();
                // (`...NAME` is a name, `x.NAME` is not.)
                let property = before == '.' && !(from >= 3 && c[from - 3..from] == ['.', '.', '.']);
                if !property
                    && name != "$"
                    && !ch.is_ascii_digit()
                    && !OWN.contains(&name.as_str())
                    && !WORDS.contains(&name.as_str())
                    && !out.contains(&name)
                {
                    out.push(name);
                }
                before = ch;
            }
            ch => {
                if !ch.is_whitespace() {
                    before = ch;
                }
                i += 1;
            }
        }
    }
    out
}

/// Is this only the name of a variable?
pub fn is_name(code: &str) -> bool {
    !code.is_empty() && !code.starts_with(|c: char| c.is_ascii_digit()) && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Replace every `${…}` in `s` by its value, which `eval` works out. One without a value is an error that names it.
pub fn expand(s: &str, eval: &dyn Fn(&str) -> Result<Val>) -> Result<String> {
    let (mut out, mut rest) = (String::new(), s);
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        let Some((e, after)) = until_close(&rest[i + 2..]) else { bail!("`${{` without its `}}` in `{s}`") };
        let e = e.trim();
        match eval(e)? {
            v if v.missing && is_name(e) => bail!("${{{e}}} has no value: pass it with `-e {e}=…` or set it in the environment"),
            v if v.missing => bail!("${{{e}}} has no value"),
            v => out.push_str(&v.text),
        }
        rest = after;
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_in_texts() {
        let eval = |e: &str| Ok(Val { text: format!("<{e}>"), truthy: true, missing: e == "GONE" });
        assert_eq!(expand("a ${NAME} b ${ {a: '}'}.a } $5", &eval).unwrap(), "a <NAME> b <{a: '}'}.a> $5");
        assert!(expand("${GONE}", &eval).unwrap_err().to_string().contains("-e GONE="));
        assert!(expand("${NAME", &eval).is_err());
        assert_eq!(parts("${a} x ${b + '}'}"), ["a", "b + '}'"]);
    }

    #[test]
    fn finds_the_names_in_code() {
        assert_eq!(
            names("const a = MY_NAME.toUpperCase() + output.TOKEN + 'NOT_THIS' // NOR_THIS\n + `${URL}/x`"),
            ["a", "MY_NAME", "URL", "x"]
        );
        assert_eq!(names("[...LIST, 5]"), ["LIST"]);
    }
}

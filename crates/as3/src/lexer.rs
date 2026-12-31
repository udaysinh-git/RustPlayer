//! Splits source into words, numbers, text and signs.

use std::collections::HashSet;

use crate::{Fault, Parsed};

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Word(String),
    Number(f64),
    Text(String),
    Regex(String, String),
    Sign(&'static str),
    End,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: Kind,
    pub at: usize,
    /// The first token on its line. It can then end a statement before it.
    pub starts_line: bool,
}

/// Longer ones first, so that they win.
const SIGNS: [&str; 57] = [
    ">>>=", "===", "!==", ">>>", "<<=", ">>=", "&&=", "||=", "...", "&&", "||", "==", "!=", "<=", ">=",
    "<<", ">>", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "::", "..", ".<", "{", "}",
    "(", ")", "[", "]", ";", ",", "<", ">", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "?", ":", "=",
    ".", "@", "#", "\\",
];

pub fn words(text: &str) -> HashSet<String> {
    let tokens = tokens(text).unwrap_or_default();
    let word = |t: Token| match t.kind {
        Kind::Word(word) => Some(word),
        _ => None,
    };
    tokens.into_iter().filter_map(word).collect()
}

fn fault<T>(at: usize, message: &str) -> Parsed<T> {
    Err(Fault { at, message: message.into() })
}

/// True if the token before means that a value comes next, so that `/` starts a
/// regular expression.
fn value_next(before: Option<&Token>) -> bool {
    match before.map(|t| &t.kind) {
        None => true,
        Some(Kind::Sign(sign)) => !matches!(*sign, ")" | "]" | "}" | "++" | "--"),
        Some(Kind::Word(word)) => matches!(
            word.as_str(),
            "return" | "typeof" | "case" | "in" | "is" | "as" | "instanceof" | "delete" | "void" | "throw" | "new"
                | "else" | "do"
        ),
        _ => false,
    }
}

pub fn tokens(text: &str) -> Parsed<Vec<Token>> {
    let bytes = text.as_bytes();
    let mut out: Vec<Token> = Vec::new();
    let mut at = if text.starts_with('\u{FEFF}') { 3 } else { 0 };
    let mut starts_line = true;
    loop {
        // Spaces and comments.
        let Some(c) = text[at..].chars().next() else { break };
        if c.is_whitespace() || c == '\u{FEFF}' {
            starts_line |= matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
            at += c.len_utf8();
            continue;
        }
        if text[at..].starts_with("//") {
            at = text[at..].find(['\n', '\r']).map_or(text.len(), |n| at + n);
            continue;
        }
        if text[at..].starts_with("/*") {
            let Some(length) = text[at + 2..].find("*/") else {
                return fault(at, "this comment never ends");
            };
            starts_line |= text[at..at + 2 + length].contains(['\n', '\r']);
            at += length + 4;
            continue;
        }
        let start = at;
        let kind = if c.is_alphabetic() || c == '_' || c == '$' {
            let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
            at = text[at..].find(|c| !is_part(c)).map_or(text.len(), |n| at + n);
            Kind::Word(text[start..at].into())
        } else if c.is_ascii_digit() || (c == '.' && bytes.get(at + 1).is_some_and(u8::is_ascii_digit)) {
            let (value, end) = number(text, at)?;
            at = end;
            Kind::Number(value)
        } else if c == '"' || c == '\'' {
            let (value, end) = string(text, at)?;
            at = end;
            Kind::Text(value)
        } else if c == '/' && value_next(out.last()) {
            let (pattern, flags, end) = regex(text, at)?;
            at = end;
            Kind::Regex(pattern, flags)
        } else {
            let after_new = matches!(out.last(), Some(Token { kind: Kind::Word(w), .. }) if w == "new");
            let next = text[at + c.len_utf8()..].chars().next();
            if c == '<'
                && !after_new
                && value_next(out.last())
                && next.is_some_and(|n| n.is_alphabetic() || matches!(n, '_' | '>' | '!' | '?' | '{'))
            {
                return fault(at, "XML inside code is not supported yet. Use new XML(\"...\") instead");
            }
            let Some(sign) = SIGNS.iter().find(|s| text[at..].starts_with(**s)) else {
                return fault(at, &format!("'{c}' does not belong here"));
            };
            at += sign.len();
            Kind::Sign(sign)
        };
        out.push(Token { kind, at: start, starts_line });
        starts_line = false;
    }
    out.push(Token { kind: Kind::End, at: text.len(), starts_line: true });
    Ok(out)
}

fn number(text: &str, start: usize) -> Parsed<(f64, usize)> {
    let bytes = text.as_bytes();
    let run = |from: usize, is: fn(&u8) -> bool| {
        from + bytes[from..].iter().take_while(|b| is(b)).count()
    };
    if text[start..].starts_with("0x") || text[start..].starts_with("0X") {
        let end = run(start + 2, u8::is_ascii_hexdigit);
        if end == start + 2 {
            return fault(start, "this number has no digits");
        }
        let digit = |total: f64, b: &u8| total * 16.0 + (*b as char).to_digit(16).unwrap_or(0) as f64;
        return Ok((bytes[start + 2..end].iter().fold(0.0, digit), end));
    }
    let mut end = run(start, u8::is_ascii_digit);
    if bytes.get(end) == Some(&b'.') {
        end = run(end + 1, u8::is_ascii_digit);
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let sign = matches!(bytes.get(end + 1), Some(b'+' | b'-')) as usize;
        let last = run((end + 1 + sign).min(bytes.len()), u8::is_ascii_digit);
        if last > end + 1 + sign {
            end = last;
        }
    }
    match text[start..end].parse() {
        Ok(value) => Ok((value, end)),
        Err(_) => fault(start, "this number is not written correctly"),
    }
}

fn string(text: &str, start: usize) -> Parsed<(String, usize)> {
    let mut out = String::new();
    let mut units: Vec<u16> = Vec::new();
    let mut chars = text[start..].char_indices();
    let quote = chars.next().map(|(_, c)| c);
    while let Some((offset, c)) = chars.next() {
        let mut unit = None;
        let mut add = None;
        if Some(c) == quote {
            out.push_str(&String::from_utf16_lossy(&units));
            return Ok((out, start + offset + 1));
        } else if c == '\n' || c == '\r' {
            break;
        } else if c == '\\' {
            let Some((_, escape)) = chars.next() else { break };
            match escape {
                'n' => add = Some('\n'),
                't' => add = Some('\t'),
                'r' => add = Some('\r'),
                'b' => add = Some('\u{8}'),
                'f' => add = Some('\u{C}'),
                'v' => add = Some('\u{B}'),
                '0' => add = Some('\0'),
                '\n' => {}
                '\r' => {
                    if chars.as_str().starts_with('\n') {
                        chars.next();
                    }
                }
                'x' | 'u' => {
                    let length = if escape == 'x' { 2 } else { 4 };
                    let digits = chars.as_str().get(..length);
                    match digits.and_then(|d| u16::from_str_radix(d, 16).ok()) {
                        Some(value) => {
                            unit = Some(value);
                            chars.nth(length - 1);
                        }
                        None => add = Some(escape),
                    }
                }
                other => add = Some(other),
            }
        } else {
            add = Some(c);
        }
        // Characters written as two halves belong together.
        match unit {
            Some(unit) => units.push(unit),
            None => {
                out.push_str(&String::from_utf16_lossy(&units));
                units.clear();
                out.extend(add);
            }
        }
    }
    fault(start, "this text has no closing quote")
}

fn regex(text: &str, start: usize) -> Parsed<(String, String, usize)> {
    let (mut in_class, mut escaped) = (false, false);
    for (offset, c) in text[start + 1..].char_indices() {
        match c {
            '\n' | '\r' => break,
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '[' => in_class = true,
            ']' => in_class = false,
            '/' if !in_class => {
                let end = start + 1 + offset;
                let after = &text[end + 1..];
                let flags = after.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(after.len());
                return Ok((text[start + 1..end].into(), after[..flags].into(), end + 1 + flags));
            }
            _ => {}
        }
    }
    fault(start, "this regular expression never ends")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<Kind> {
        tokens(text).unwrap().into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn tells_division_from_regular_expressions() {
        assert_eq!(kinds("a / b")[1], Kind::Sign("/"));
        assert_eq!(kinds("a = /[/]b/gi")[2], Kind::Regex("[/]b".into(), "gi".into()));
    }

    #[test]
    fn numbers_and_text() {
        let found = kinds("0xFF 1.5e3 .5 1. '\\x41\\uD83D\\uDE00\\n' /* a\n */ x");
        let numbers = [255.0, 1500.0, 0.5, 1.0].map(Kind::Number);
        assert_eq!(found[..4], numbers);
        assert_eq!(found[4], Kind::Text("A\u{1F600}\n".into()));
        assert!(tokens("a /* \n */ b").unwrap()[1].starts_line);
        assert!(tokens("'a").is_err() && tokens("/* a").is_err());
    }
}

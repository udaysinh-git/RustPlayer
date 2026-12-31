//! Colours for ActionScript, and what the editor types by itself.

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{Color32, FontId};

use crate::theme;

pub const INDENT: &str = "    ";

const KEYWORDS: &[&str] = &[
    "as", "break", "case", "catch", "class", "const", "continue", "default", "delete", "do", "dynamic", "each",
    "else", "extends", "false", "final", "finally", "for", "function", "get", "if", "implements", "import", "in",
    "instanceof", "interface", "internal", "is", "namespace", "new", "null", "override", "package", "private",
    "protected", "public", "return", "set", "static", "super", "switch", "this", "throw", "true", "try", "typeof",
    "undefined", "use", "var", "void", "while", "with",
];

/// Length of the piece that `text` starts with, and its colour.
fn piece(text: &str) -> (usize, Color32) {
    let until = |end: &str, from: usize| text[from..].find(end).map_or(text.len(), |n| from + n);
    if text.starts_with("//") {
        return (until("\n", 0), theme::COMMENT);
    }
    if text.starts_with("/*") {
        return ((until("*/", 2) + 2).min(text.len()), theme::COMMENT);
    }
    let first = text.chars().next().unwrap_or(' ');
    if first == '"' || first == '\'' {
        let mut escaped = false;
        for (at, c) in text.char_indices().skip(1) {
            if c == '\n' {
                return (at, theme::STRING);
            }
            if c == first && !escaped {
                return (at + 1, theme::STRING);
            }
            escaped = c == '\\' && !escaped;
        }
        return (text.len(), theme::STRING);
    }
    let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    if is_part(first) {
        let end = text.find(|c| !is_part(c)).unwrap_or(text.len());
        let word = &text[..end];
        let color = if first.is_ascii_digit() {
            theme::NUMBER
        } else if KEYWORDS.contains(&word) {
            theme::KEYWORD
        } else if matches!(word, "int" | "uint") || (first.is_uppercase() && word.chars().any(char::is_lowercase)) {
            theme::TYPE
        } else {
            theme::TEXT
        };
        return (end, color);
    }
    // Everything up to the next thing that could have a colour.
    let end = text.char_indices().skip(1).find(|(_, c)| is_part(*c) || matches!(c, '"' | '\'' | '/'));
    (end.map_or(text.len(), |(at, _)| at), theme::TEXT)
}

pub fn colored(text: &str, font: &FontId) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let mut at = 0;
    while at < text.len() {
        let (length, color) = piece(&text[at..]);
        job.append(&text[at..at + length], 0.0, TextFormat::simple(font.clone(), color));
        at += length;
    }
    if text.is_empty() {
        job.append("", 0.0, TextFormat::simple(font.clone(), theme::TEXT));
    }
    job
}

/// Byte where a character starts.
pub fn byte_at(text: &str, character: usize) -> usize {
    text.char_indices().nth(character).map_or(text.len(), |(at, _)| at)
}

/// Finishes what was typed just before `cursor`, which counts characters.
/// Returns where the cursor goes, if anything changed.
pub fn after_typing(text: &mut String, cursor: usize) -> Option<usize> {
    let at = byte_at(text, cursor);
    let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let is_blank = |line: &str| line.chars().all(|c| c == ' ' || c == '\t');
    match text[..at].chars().next_back()? {
        '\t' => {
            text.replace_range(at - 1..at, INDENT);
            Some(cursor - 1 + INDENT.len())
        }
        '\n' => {
            let line_start = text[..at - 1].rfind('\n').map_or(0, |n| n + 1);
            let line = &text[line_start..at - 1];
            let mut indent: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
            if line.trim_end().ends_with(['{', '(', '[']) {
                indent.push_str(INDENT);
            }
            text.insert_str(at, &indent);
            (!indent.is_empty()).then(|| cursor + indent.chars().count())
        }
        '}' if text[start..at - 1].ends_with(INDENT) && is_blank(&text[start..at - 1]) => {
            text.replace_range(at - 1 - INDENT.len()..at - 1, "");
            Some(cursor - INDENT.len())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_character_gets_one_color() {
        let text = "package { /* é */ var s:String = \"a\\\"b\"; // end\n 'open\n /x/ 0xFF …";
        for end in (0..=text.len()).filter(|n| text.is_char_boundary(*n)) {
            assert_eq!(colored(&text[..end], &FontId::monospace(12.0)).text, text[..end]);
        }
        assert_eq!(piece("\"a\\\"b\" + 1"), (6, theme::STRING));
        assert_eq!(piece("function f"), (8, theme::KEYWORD));
        assert_eq!(piece("MAX = 1"), (3, theme::TEXT));
    }

    #[test]
    fn lines_keep_their_place() {
        let typed = |before: &str, after: &str| {
            let mut text = format!("{before}{after}");
            let cursor = after_typing(&mut text, before.chars().count());
            (text, cursor)
        };
        assert_eq!(typed("  é {\n", "x"), ("  é {\n      x".into(), Some(12)));
        assert_eq!(typed("a\n", ""), ("a\n".into(), None));
        assert_eq!(typed("a {\n    }", ""), ("a {\n}".into(), Some(5)));
        assert_eq!(typed("a\t", "b"), ("a    b".into(), Some(5)));
        assert_eq!(typed("a }", ""), ("a }".into(), None));
    }
}

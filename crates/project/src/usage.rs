//! Writes the code that brings a file into a class.

use std::path::{Component, Path};

/// Endings of the files that code can use, and what to call such a file.
const KINDS: [(&str, &str); 11] = [
    ("png", "Picture"),
    ("jpg", "Picture"),
    ("jpeg", "Picture"),
    ("mp3", "Sound"),
    ("wav", "Sound"),
    ("ttf", "Font"),
    ("otf", "Font"),
    ("txt", "Data"),
    ("json", "Data"),
    ("xml", "Data"),
    ("bin", "Data"),
];

pub fn asset_endings() -> [&'static str; KINDS.len()] {
    KINDS.map(|(ending, _)| ending)
}

pub fn kind_of(path: &Path) -> Option<&'static str> {
    let ending = path.extension()?.to_str()?.to_lowercase();
    KINDS.iter().find(|(known, _)| *known == ending).map(|(_, kind)| *kind)
}

/// The way from a folder to a file, with `/` between its parts.
fn way(folder: &Path, file: &Path) -> String {
    let (mut from, mut to) = (folder.components().peekable(), file.components().peekable());
    while from.peek().is_some() && from.peek() == to.peek() {
        from.next();
        to.next();
    }
    let mut parts = vec!["..".to_string(); from.count()];
    parts.extend(to.map(|part| match part {
        Component::Normal(name) => name.to_string_lossy().into_owned(),
        other => other.as_os_str().to_string_lossy().into_owned(),
    }));
    parts.join("/")
}

/// Makes a name such as `RedBall` from `red ball`.
fn class_name(stem: &str) -> String {
    let mut out = String::new();
    let mut starts = true;
    for c in stem.chars() {
        if !c.is_ascii_alphanumeric() {
            starts = true;
        } else if starts {
            out.push(c.to_ascii_uppercase());
            starts = false;
        } else {
            out.push(c);
        }
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

/// Position after the `{` of the first class.
fn class_start(text: &str) -> Option<usize> {
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let mut words = line.split_whitespace().skip_while(|w| matches!(*w, "public" | "internal" | "final" | "dynamic"));
        if words.next() == Some("class") {
            return text[at..].find('{').map(|brace| at + brace + 1);
        }
        at += line.len();
    }
    None
}

/// Adds a variable for `asset` to the first class in the text of a source file.
/// Returns the new text and the line of the variable. The text stays as it is
/// if the class has one. `None` if there is no class.
pub fn use_asset(text: &str, source: &Path, asset: &Path) -> Option<(String, usize)> {
    let kind = kind_of(asset)?;
    let line_at = |text: &str, at: usize| text[..at].matches('\n').count() + 1;
    let path = way(source.parent()?, asset);
    if let Some(known) = text.find(&format!("source=\"{path}\"")) {
        return Some((text.into(), line_at(text, known) + 1));
    }
    let start = class_start(text)?;
    let stem = class_name(&asset.file_stem()?.to_string_lossy());
    let is_free = |name: &str| !text.contains(&format!("{name}:Class"));
    let mut name = format!("{stem}{kind}");
    let mut number = 2;
    while !is_free(&name) {
        name = format!("{stem}{kind}{number}");
        number += 1;
    }
    let extra = match kind {
        "Font" => format!(", fontName=\"{stem}\", embedAsCFF=\"false\""),
        "Data" => ", mimeType=\"application/octet-stream\"".into(),
        _ => String::new(),
    };
    let line = text[..start].rsplit('\n').next().unwrap_or_default();
    let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
    let step = if indent.contains('\t') { "\t" } else { "    " };
    let ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let indent = format!("{ending}{indent}{step}");
    let new = format!("{indent}[Embed(source=\"{path}\"{extra})]{indent}private static const {name}:Class;");
    let line = line_at(text, start) + 2;
    // Leave the class body on a line of its own.
    let rest = &text[start..];
    let gap = if rest.trim_start_matches([' ', '\t', '\r']).starts_with('\n') { "" } else { ending };
    Some((format!("{}{new}{gap}{rest}", &text[..start]), line))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "// A class {\npackage a {\n\tpublic final class B extends C\n\t{\n\t\tvar d;\n\t}\n}\n";

    #[test]
    fn code_goes_into_the_class() {
        let (source, asset) = (Path::new("/g/a/B.as"), Path::new("/g/assets/red-ball.PNG"));
        let (text, line) = use_asset(TEXT, source, asset).unwrap();
        let new = "\t{\n\t\t[Embed(source=\"../assets/red-ball.PNG\")]\n\t\tprivate static const RedBallPicture:Class;\n\t\tvar d;";
        assert!(text.contains(new), "{text}");
        assert_eq!(text.lines().nth(line - 1), Some("\t\tprivate static const RedBallPicture:Class;"));
        assert_eq!(use_asset(&text, source, asset), Some((text.clone(), line)));
        let (text, _) = use_asset(&text, source, Path::new("/g/red ball.png")).unwrap();
        assert!(text.contains("source=\"../red ball.png\")]\n\t\tprivate static const RedBallPicture2:Class;"), "{text}");
    }

    #[test]
    fn small_classes_and_none() {
        let asset = Path::new("/g/1up.ttf");
        let (text, line) = use_asset("package { class A {} }", Path::new("/g/A.as"), asset).unwrap_or_default();
        assert_eq!((text.as_str(), line), ("", 0), "a class has to start its line");
        let (text, line) = use_asset("class A {}", Path::new("/g/A.as"), asset).unwrap();
        let wanted = "class A {\n    [Embed(source=\"1up.ttf\", fontName=\"_1up\", embedAsCFF=\"false\")]\n    private static const _1upFont:Class;\n}";
        assert_eq!((text.as_str(), line), (wanted, 3));
        assert_eq!(use_asset("var a;", Path::new("/g/A.as"), asset), None);
    }
}

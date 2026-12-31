//! Makes SWF files from ActionScript 3 source.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rp_as3::Source;

use crate::Result;

const MAX_FILES: usize = 10_000;

/// Compiles a file and everything it uses. Returns the finished SWF.
pub fn build(main: &str) -> Result<Vec<u8>> {
    let main = Path::new(main);
    let first = read(main, None)?;
    let outline = rp_as3::outline(&first).map_err(|p| p.to_string())?;
    let class = outline.class.clone().ok_or("the first file needs a class to start with")?;
    if !outline.has_base {
        return Err(format!("{class} is where the game starts, so it has to extend Sprite or MovieClip").into());
    }

    // Folders follow packages, so the top is as many folders up as there are.
    let mut root = main.parent().unwrap_or(Path::new("")).to_path_buf();
    for _ in outline.package.split('.').filter(|p| !p.is_empty()) {
        root = root.join("..");
    }
    let mut settings: HashMap<String, String> = HashMap::new();
    settings.extend(outline.settings.iter().cloned());

    let mut sources = vec![first];
    let mut seen = HashSet::from([std::fs::canonicalize(main)?]);
    let mut waiting = vec![outline];
    while let Some(outline) = waiting.pop() {
        for path in wanted(&root, &outline) {
            if !path.is_file() || !seen.insert(std::fs::canonicalize(&path)?) {
                continue;
            }
            if sources.len() == MAX_FILES {
                return Err("this game has too many files".into());
            }
            let source = read(&path, Some(&root))?;
            waiting.push(rp_as3::outline(&source).map_err(|p| p.to_string())?);
            sources.push(source);
        }
    }
    let script = rp_as3::compile(&sources).map_err(|problems| {
        let lines: Vec<String> = problems.iter().map(|p| p.to_string()).collect();
        format!("this game has mistakes in its code\n{}", lines.join("\n"))
    })?;

    let number = |name: &str, default: f64| -> Result<f64> {
        let Some(text) = settings.get(name) else { return Ok(default) };
        let value = text.trim().parse::<f64>().ok().filter(|n| *n > 0.0 && *n <= 4096.0);
        Ok(value.ok_or_else(|| format!("{name}=\"{text}\" is not a usable number"))?)
    };
    let background = match settings.get("backgroundColor") {
        Some(text) => {
            let digits = text.trim().trim_start_matches("0x").trim_start_matches('#');
            let color = u32::from_str_radix(digits, 16);
            color.map_err(|_| format!("backgroundColor=\"{text}\" is not a color such as #FF8800"))?
        }
        None => 0xFF_FFFF,
    };
    let [_, r, g, b] = background.to_be_bytes();
    let program = rp_swf::write::Program {
        width: number("width", 550.0)? as u32,
        height: number("height", 400.0)? as u32,
        frame_rate: number("frameRate", 24.0)?,
        background: [r, g, b],
        script: &script,
        class: &class,
    };
    Ok(program.write())
}

/// Reads a file. Its name in messages starts at `root`.
fn read(path: &Path, root: Option<&Path>) -> Result<Source> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let name = root.and_then(|r| path.strip_prefix(r).ok()).or(path.file_name().map(Path::new)).unwrap_or(path);
    Ok(Source { name: name.display().to_string(), text: String::from_utf8_lossy(&bytes).into_owned() })
}

/// Files that could hold the classes a file mentions.
fn wanted(root: &Path, outline: &rp_as3::Outline) -> Vec<PathBuf> {
    let folder = |package: &str| package.split('.').filter(|p| !p.is_empty()).fold(root.to_path_buf(), |f, p| f.join(p));
    let mut packages = vec![String::new(), outline.package.clone()];
    let mut out = Vec::new();
    for import in &outline.imports {
        let (package, name) = import.rsplit_once('.').unwrap_or(("", import));
        if name == "*" {
            packages.push(package.into());
        } else {
            out.push(folder(package).join(format!("{name}.as")));
        }
    }
    let mut words: Vec<&String> = outline.words.iter().collect();
    words.sort();
    for package in &packages {
        let folder = folder(package);
        out.extend(words.iter().map(|word| folder.join(format!("{word}.as"))));
    }
    out
}

//! Makes SWF files from ActionScript 3 source.

use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::fmt;
use std::path::{Path, PathBuf};

use rp_as3::{Embed, Problem, Source};
use rp_swf::Shape;
use rp_swf::write::{Asset, Content};

use crate::{art, assets};

const MAX_FILES: usize = 10_000;

/// The folder with drawings, next to the first source file.
pub const ART: &str = "art";

/// Classes that code for Adobe's compiler expects behind embedded files.
const FLEX: &str = include_str!("../templates/flex.as");

pub struct Game {
    pub swf: Vec<u8>,
    /// The folder that names of source files start at.
    pub root: PathBuf,
    pub width: u32,
    pub height: u32,
    pub background: [u8; 3],
}

/// Why there is no game.
#[derive(Debug)]
pub enum Failure {
    /// Mistakes in the code. The names of their files start at `root`.
    Code { root: PathBuf, problems: Vec<Problem> },
    Other(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code { problems, .. } => {
                let lines: Vec<String> = problems.iter().map(Problem::to_string).collect();
                write!(f, "{}", lines.join("\n"))
            }
            Self::Other(message) => write!(f, "{message}"),
        }
    }
}

impl Error for Failure {}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

type Result<T> = std::result::Result<T, Failure>;

/// Compiles a file and everything it uses.
pub fn build(main: &Path) -> Result<Game> {
    let main = std::path::absolute(main).map_err(|e| e.to_string())?;
    let folder = main.parent().ok_or("this is not a file".to_string())?;
    let first = read(&main, folder)?;
    let outline = rp_as3::outline(&first)
        .map_err(|problem| Failure::Code { root: folder.into(), problems: vec![problem] })?;
    let class = outline.class.clone().ok_or("the first file needs a class to start with".to_string())?;
    if !outline.has_base {
        return Err(format!("{class} is where the game starts, so it has to extend Sprite or MovieClip").into());
    }

    // Folders follow packages, so the top is as many folders up as there are.
    let mut root = folder;
    for part in outline.package.split('.').filter(|p| !p.is_empty()).rev() {
        if root.file_name().is_none_or(|name| name != part) {
            let message = format!("{} is not in the folder of its package, {}", main.display(), outline.package);
            return Err(message.into());
        }
        root = root.parent().unwrap_or(root);
    }
    let failure = |problems| Failure::Code { root: root.into(), problems };
    let real = |path: &Path| std::fs::canonicalize(path).map_err(|e| format!("cannot open {}: {e}", path.display()));
    let mut settings: HashMap<String, String> = HashMap::new();
    settings.extend(outline.settings.iter().cloned());

    let first = read(&main, root)?;
    let mut outline = outline;
    outline.embeds.iter_mut().for_each(|embed| embed.place.file.clone_from(&first.name));
    let mut sources = vec![first];
    let mut seen = HashSet::from([real(&main)?]);
    let drawings = drawings(&folder.join(ART), root)?;
    let mut classes = HashSet::from([class.clone()]);
    let mut waiting = vec![(outline, main.clone())];
    let mut embeds: Vec<(Embed, PathBuf)> = Vec::new();
    let mut uses_flex = false;
    while let Some((mut outline, path)) = waiting.pop() {
        let folder = path.parent().unwrap_or(root);
        embeds.extend(outline.embeds.drain(..).map(|embed| (embed, folder.to_path_buf())));
        uses_flex |= outline.imports.iter().any(|import| import.starts_with("mx.core."));
        // A drawing can have code of its own, in a file with the same name.
        let is_first = sources.len() == 1;
        let codes = drawings.iter().filter(|_| is_first).map(|(name, _)| root.join(format!("{name}.as")));
        for path in wanted(root, &outline).into_iter().chain(codes) {
            if !path.is_file() || !seen.insert(real(&path)?) {
                continue;
            }
            if sources.len() == MAX_FILES {
                return Err("this game has too many files".to_string().into());
            }
            let source = read(&path, root)?;
            let outline = rp_as3::outline(&source).map_err(|p| failure(vec![p]))?;
            classes.extend(outline.class.clone());
            waiting.push((outline, path));
            sources.push(source);
        }
    }
    // Some people have the real ones.
    if uses_flex && !root.join("mx/core").is_dir() {
        sources.push(Source { name: "mx.core".into(), text: FLEX.into() });
    }
    for (name, _) in drawings.iter().filter(|(name, _)| !classes.contains(name)) {
        let text = format!("package {{ public class {name} extends flash.display.Sprite {{}} }}");
        sources.push(Source { name: format!("{name}.{}", art::EXTENSION), text });
    }
    let script = rp_as3::compile(&sources).map_err(failure)?;
    if embeds.len() > MAX_FILES {
        return Err("this game has too many files".to_string().into());
    }
    let mut assets = Vec::new();
    let mut stage = None;
    for (name, shape) in drawings {
        if name == class {
            stage = Some(shape);
        } else {
            assets.push(Asset { class: name, content: Content::Drawing(shape) });
        }
    }
    let mut problems = Vec::new();
    for (embed, folder) in embeds {
        match assets::load(&embed, &folder, root) {
            Ok(content) => assets.push(Asset { class: embed.class, content }),
            Err(message) => problems.push(Problem { message, ..embed.place }),
        }
    }
    if !problems.is_empty() {
        return Err(failure(problems));
    }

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
        width: number("width", 550.0)?.max(1.0) as u32,
        height: number("height", 400.0)?.max(1.0) as u32,
        frame_rate: number("frameRate", 24.0)?,
        background: [r, g, b],
        script: &script,
        class: &class,
        assets: &assets,
        stage: stage.as_ref(),
    };
    let (width, height, background) = (program.width, program.height, program.background);
    Ok(Game { swf: program.write(), root: root.into(), width, height, background })
}

/// Reads all drawings in a folder, with the names of their classes.
fn drawings(folder: &Path, root: &Path) -> Result<Vec<(String, Shape)>> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path()).collect();
    paths.retain(|path| path.extension().is_some_and(|e| e == art::EXTENSION) && path.is_file());
    paths.sort();
    if paths.len() > MAX_FILES {
        return Err("this game has too many files".to_string().into());
    }
    let mut out = Vec::new();
    let mut problems = Vec::new();
    for path in paths {
        let source = read(&path, root)?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let result = if crate::is_name(&name.as_str()) {
            art::Drawing::read(&source.text)
        } else {
            Err((1, format!("'{name}' cannot be the name of a class, so code cannot use this drawing")))
        };
        match result {
            Ok(drawing) => out.push((name, drawing.shape())),
            Err((line, message)) => problems.push(Problem { file: source.name, line, column: 1, message }),
        }
    }
    if problems.is_empty() { Ok(out) } else { Err(Failure::Code { root: root.into(), problems }) }
}

/// Reads a file. Its name in messages starts at `root`.
fn read(path: &Path, root: &Path) -> Result<Source> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let name = path.strip_prefix(root).unwrap_or(path);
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

//! Games in the making: their files, and turning them into a SWF.

mod build;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub use build::{Failure, Game, build};
pub use rp_as3::Problem;

/// Ends the name of the file that marks the folder of a project.
pub const EXTENSION: &str = "rpproj";
const MAX_FILES: usize = 2000;
const MAX_DEPTH: usize = 12;

const EMPTY: &str = include_str!("../templates/Main.as");
const DODGE: &str = include_str!("../../../examples/dodge/Dodge.as");

/// What a new project starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Template {
    Empty,
    Dodge,
}

pub struct Project {
    pub name: String,
    pub folder: PathBuf,
    /// The source file of the class that the game starts with.
    pub main: PathBuf,
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Turns a name into one that every system accepts for a folder.
fn file_name(name: &str) -> String {
    let safe: String =
        name.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { ' ' }).collect();
    let safe = safe.trim();
    if safe.is_empty() { "Game".into() } else { safe.into() }
}

impl Project {
    /// Opens a project file, or a source file as a project of its own.
    pub fn open(path: &Path) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        let folder = path.parent().ok_or_else(|| invalid("this is not a file".into()))?.to_path_buf();
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if path.extension().is_none_or(|e| e != EXTENSION) {
            fs::metadata(&path)?;
            return Ok(Self { name, folder, main: path });
        }
        let text = fs::read_to_string(&path)?;
        let values = text.lines().filter_map(|line| line.split_once('='));
        let main = values.into_iter().find(|(key, _)| key.trim() == "main").map(|(_, value)| value.trim());
        let main = main.ok_or_else(|| invalid("this project does not say where its game starts".into()))?;
        Ok(Self { name, main: folder.join(main), folder })
    }

    /// Makes a folder with a new project in it. Returns the project file.
    pub fn create(parent: &Path, name: &str, template: Template) -> io::Result<PathBuf> {
        let name = file_name(name);
        let folder = parent.join(&name);
        // Fails if there is one, so nothing gets replaced.
        fs::create_dir(&folder)?;
        let (main, text) = match template {
            Template::Empty => ("Main.as", EMPTY),
            Template::Dodge => ("Dodge.as", DODGE),
        };
        fs::write(folder.join(main), text)?;
        let path = folder.join(format!("{name}.{EXTENSION}"));
        fs::write(&path, format!("main = {main}\n"))?;
        Ok(path)
    }

    /// All source files, sorted by name.
    pub fn sources(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut waiting = vec![(self.folder.clone(), 0)];
        while let Some((folder, depth)) = waiting.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();
                let is_hidden = entry.file_name().to_string_lossy().starts_with('.');
                // Links are left out, since they can lead in circles.
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() && !is_hidden && depth < MAX_DEPTH => waiting.push((path, depth + 1)),
                    Ok(kind) if kind.is_file() && path.extension().is_some_and(|e| e == "as") => found.push(path),
                    _ => {}
                }
                if found.len() >= MAX_FILES {
                    return found;
                }
            }
        }
        found.sort();
        found
    }

    /// Adds a file with an empty class. `class` can have a package in front.
    pub fn add_class(&self, class: &str) -> io::Result<PathBuf> {
        let parts: Vec<&str> = class.trim().split('.').collect();
        let is_name = |part: &&str| {
            let starts_well = part.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$');
            starts_well && part.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        };
        let Some((name, packages)) = parts.split_last().filter(|_| parts.iter().all(is_name)) else {
            return Err(invalid(format!("'{class}' cannot be the name of a class")));
        };
        let folder = packages.iter().fold(self.folder.clone(), |folder, part| folder.join(part));
        fs::create_dir_all(&folder)?;
        let path = folder.join(format!("{name}.as"));
        let package = if packages.is_empty() { String::new() } else { format!("{} ", packages.join(".")) };
        let text = format!(
            "package {package}{{\n    public class {name} {{\n        public function {name}() {{\n        }}\n    }}\n}}\n"
        );
        let mut file = fs::File::create_new(&path)?;
        io::Write::write_all(&mut file, text.as_bytes())?;
        Ok(path)
    }

    /// Where the finished game goes.
    pub fn output(&self) -> PathBuf {
        self.folder.join("out").join(format!("{}.swf", file_name(&self.name)))
    }
}

/// Replaces a file in one step, so that a crash cannot leave half of it.
pub fn save(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".new");
    let new = path.with_file_name(name);
    fs::write(&new, data)?;
    fs::rename(&new, path).inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("rp-project-{name}-{}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn templates_become_games() {
        let folder = Folder::new("templates");
        for (name, template) in [("First: game", Template::Empty), ("Dodge", Template::Dodge)] {
            let project = Project::open(&Project::create(&folder.0, name, template).unwrap()).unwrap();
            let game = build(&project.main).unwrap_or_else(|e| panic!("{e}"));
            assert!(rp_swf::is_swf(&game.swf));
            assert!(Project::create(&folder.0, name, template).is_err(), "an old project is kept");
        }
    }

    #[test]
    fn classes_get_the_right_place() {
        let folder = Folder::new("classes");
        let project = Project::open(&Project::create(&folder.0, "a", Template::Empty).unwrap()).unwrap();
        let path = project.add_class("game.parts.Wheel").unwrap();
        assert!(path.ends_with("game/parts/Wheel.as"));
        assert!(project.add_class("game.parts.Wheel").is_err());
        assert!(project.add_class("../Wheel").is_err() && project.add_class("").is_err());
        let main = "package { import flash.display.Sprite; import game.parts.Wheel;
            public class Main extends Sprite { var w = new Wheel(); } }";
        save(&project.main, main.as_bytes()).unwrap();
        assert_eq!(project.sources().len(), 2);
        assert!(build(&project.main).is_ok());
        save(&path, b"package game.parts { public class Wheel { var x = ; } }").unwrap();
        let Err(Failure::Code { root, problems }) = build(&project.main) else { panic!("this has a mistake") };
        assert_eq!(root.join(&problems[0].file), path);
    }
}

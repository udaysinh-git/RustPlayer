//! Games in the making: their files, and turning them into a SWF.

pub mod art;
mod assets;
mod build;
mod font;
mod sound;
mod usage;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub use build::{Failure, Game, build};
pub use rp_as3::Problem;
pub use usage::{asset_endings, use_asset};

/// Ends the name of the file that marks the folder of a project.
pub const EXTENSION: &str = "rpproj";
const MAX_FILES: usize = 2000;
const MAX_DEPTH: usize = 12;

const EMPTY: &str = include_str!("../templates/Main.as");

/// The files of the finished game.
const DODGE: [(&str, &[u8]); 3] = [
    ("Dodge.as", include_bytes!("../../../examples/dodge/Dodge.as")),
    ("assets/ship.png", include_bytes!("../../../examples/dodge/assets/ship.png")),
    ("assets/hit.wav", include_bytes!("../../../examples/dodge/assets/hit.wav")),
];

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

/// True for what can be the name of a class.
fn is_name(part: &&str) -> bool {
    let starts_well = part.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$');
    starts_well && part.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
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
        let files = match template {
            Template::Empty => &[("Main.as", EMPTY.as_bytes())][..],
            Template::Dodge => &DODGE[..],
        };
        for (name, data) in files {
            let path = folder.join(name);
            fs::create_dir_all(path.parent().unwrap_or(&folder))?;
            fs::write(path, data)?;
        }
        let main = files[0].0;
        let path = folder.join(format!("{name}.{EXTENSION}"));
        fs::write(&path, format!("main = {main}\n"))?;
        Ok(path)
    }

    /// All source files, sorted by name.
    pub fn sources(&self) -> Vec<PathBuf> {
        self.find(|path| path.extension().is_some_and(|e| e == "as"))
    }

    /// Pictures, sounds and other files that code can use, sorted by name.
    pub fn assets(&self) -> Vec<PathBuf> {
        self.find(|path| usage::kind_of(path).is_some())
    }

    /// Copies a file into the project. Returns its new place.
    pub fn add_asset(&self, path: &Path) -> io::Result<PathBuf> {
        if usage::kind_of(path).is_none() {
            let kinds = usage::asset_endings().join(", ");
            return Err(invalid(format!("only these kinds of files can be added: {kinds}")));
        }
        // It may be here already.
        let path = std::path::absolute(path)?;
        if path.starts_with(&self.folder) {
            return Ok(path);
        }
        let folder = self.folder.join("assets");
        fs::create_dir_all(&folder)?;
        let new = folder.join(path.file_name().unwrap_or_default());
        let mut from = fs::File::open(&path)?;
        // Fails if there is one, so nothing gets replaced.
        let mut to = fs::File::create_new(&new).map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => invalid("the project has a file with this name".into()),
            _ => error,
        })?;
        io::copy(&mut from, &mut to)?;
        Ok(new)
    }

    fn find(&self, is_wanted: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut waiting = vec![(self.folder.clone(), 0)];
        while let Some((folder, depth)) = waiting.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();
                let is_hidden = entry.file_name().to_string_lossy().starts_with('.');
                // Links are left out, since they can lead in circles.
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() && !is_hidden && depth < MAX_DEPTH => waiting.push((path, depth + 1)),
                    Ok(kind) if kind.is_file() && is_wanted(&path) => found.push(path),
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

    /// All drawings, sorted by name.
    pub fn drawings(&self) -> Vec<PathBuf> {
        self.find(|path| path.extension().is_some_and(|e| e == art::EXTENSION))
    }

    /// Adds a file for a drawing, which code can use by this name.
    pub fn add_drawing(&self, name: &str) -> io::Result<PathBuf> {
        let name = name.trim();
        if !is_name(&name) {
            return Err(invalid(format!("'{name}' cannot be the name of a drawing")));
        }
        let folder = self.main.parent().unwrap_or(&self.folder).join(build::ART);
        fs::create_dir_all(&folder)?;
        let path = folder.join(format!("{name}.{}", art::EXTENSION));
        let mut file = fs::File::create_new(&path)?;
        io::Write::write_all(&mut file, art::Drawing::default().write().as_bytes())?;
        Ok(path)
    }

    /// The drawing of what is on the stage when the game starts. There may be no
    /// such file yet.
    pub fn stage(&self) -> PathBuf {
        let name = self.main.with_extension(art::EXTENSION);
        self.main.with_file_name(build::ART).join(name.file_name().unwrap_or_default())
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

    #[test]
    fn files_go_into_the_game() {
        let folder = Folder::new("embeds");
        let project = Project::open(&Project::create(&folder.0, "a", Template::Empty).unwrap()).unwrap();
        let assets = project.folder.join("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("ball.png"), b"\x89PNG").unwrap();
        fs::write(assets.join("level.txt"), b"###").unwrap();
        let main = r#"package {
    import flash.display.*;
    import mx.core.BitmapAsset;
    public class Main extends Sprite {
        [Embed(source="assets/ball.png")]
        public static const Ball:Class;
        [Embed(source = "assets/level.txt", mimeType="application/octet-stream")]
        private var level:Class, other:int;
        [Embed("missing.png")]
        private var missing:Class;
        [Embed("assets/level.txt")]
        private var wrong:Class;
    }
}"#;
        save(&project.main, main.as_bytes()).unwrap();
        let Err(Failure::Code { problems, .. }) = build(&project.main) else { panic!("the kind of a file is unknown") };
        assert_eq!((problems[0].line, problems.len()), (11, 1));
        save(&project.main, main.replace("(\"assets/level", "(\"assets/ball.png\", x=\"").as_bytes()).unwrap();
        let Err(Failure::Code { problems, .. }) = build(&project.main) else { panic!("a file is missing") };
        assert_eq!((problems[0].line, problems.len()), (9, 1));
        assert_eq!(problems[0].message, "there is no file missing.png");
        fs::write(project.folder.join("missing.png"), b"\x89PNG").unwrap();
        let movie = rp_swf::parse(&build(&project.main).unwrap().swf).unwrap();
        let symbols: Vec<&str> = movie.symbols.iter().map(|s| s.1.as_str()).collect();
        assert_eq!(symbols, ["Main_Ball", "Main_level", "Main_missing", "Main_wrong", "Main"]);
        assert!(matches!(&movie.characters[&2], rp_swf::Character::Data(data) if data == b"###"));
    }

    #[test]
    fn drawings_become_sprites() {
        let folder = Folder::new("drawings");
        let project = Project::open(&Project::create(&folder.0, "a", Template::Empty).unwrap()).unwrap();
        assert!(project.add_drawing("my ship").is_err());
        let ship = project.add_drawing("Ship").unwrap();
        assert!(project.add_drawing("Ship").is_err());
        let stage = project.add_drawing("Main").unwrap();
        project.add_drawing("Wheel").unwrap();
        assert_eq!((project.stage(), project.drawings().len()), (stage.clone(), 3));
        // One of them has code of its own.
        let code = project.add_class("Wheel").unwrap();
        let wheel = "package { import flash.display.Sprite; public class Wheel extends Sprite {} }";
        save(&code, wheel.as_bytes()).unwrap();
        let mut figure = art::Figure::rectangle((0.0, 0.0), (10.0, 20.0));
        figure.fill = Some([1, 2, 3, 255]);
        save(&stage, art::Drawing { figures: vec![figure] }.write().as_bytes()).unwrap();
        let movie = rp_swf::parse(&build(&project.main).unwrap_or_else(|e| panic!("{e}")).swf).unwrap();
        let symbols: Vec<&str> = movie.symbols.iter().map(|s| s.1.as_str()).collect();
        assert_eq!(symbols, ["Ship", "Wheel", "Main"]);
        assert_eq!((movie.timeline[0].len(), movie.damaged), (1, 0));

        save(&ship, b"RustPlayer drawing 1\nshape\nfill x\n").unwrap();
        let Err(Failure::Code { root, problems }) = build(&project.main) else { panic!("this has a mistake") };
        assert_eq!((root.join(&problems[0].file), problems[0].line), (ship, 3));
    }

    #[test]
    fn added_files_can_be_used() {
        let folder = Folder::new("assets");
        let project = Project::open(&Project::create(&folder.0, "a", Template::Empty).unwrap()).unwrap();
        let outside = folder.0.join("level one.txt");
        fs::write(&outside, b"###").unwrap();
        let asset = project.add_asset(&outside).unwrap();
        assert_eq!(asset, project.folder.join("assets").join("level one.txt"));
        assert!(project.add_asset(&outside).is_err(), "nothing gets replaced");
        assert_eq!(project.add_asset(&asset).unwrap(), asset);
        assert!(project.add_asset(&project.main).is_err());
        assert_eq!(project.assets(), [asset.as_path()]);

        let text = fs::read_to_string(&project.main).unwrap();
        let (text, _) = use_asset(&text, &project.main, &asset).unwrap();
        save(&project.main, text.as_bytes()).unwrap();
        let game = build(&project.main).unwrap_or_else(|e| panic!("{e}"));
        let movie = rp_swf::parse(&game.swf).unwrap();
        assert_eq!(movie.symbols[0].1, "Main_LevelOneData");
    }
}

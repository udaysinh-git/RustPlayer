//! Remembers the projects that were open before.

use std::path::{Path, PathBuf};

const MOST: usize = 8;

fn file() -> Option<PathBuf> {
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let settings = if cfg!(windows) {
        folder("APPDATA").map(|p| p.join("RustPlayer"))
    } else {
        let shared = folder("XDG_CONFIG_HOME").or_else(|| Some(folder("HOME")?.join(".config")));
        shared.map(|p| p.join("rustplayer"))
    };
    settings.map(|p| p.join("recent.txt"))
}

/// The newest first, without those that are gone.
pub fn list() -> Vec<PathBuf> {
    let text = file().and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default();
    text.lines().map(PathBuf::from).filter(|p| p.is_file()).take(MOST).collect()
}

pub fn add(project: &Path) {
    let Some(file) = file() else { return };
    let mut all = list();
    all.retain(|p| p != project);
    all.insert(0, project.into());
    all.truncate(MOST);
    let lines: Vec<String> = all.iter().map(|p| p.display().to_string()).collect();
    // It is only a convenience, so carry on without it.
    if let Some(folder) = file.parent() {
        let _ = std::fs::create_dir_all(folder);
        let _ = rp_project::save(&file, lines.join("\n").as_bytes());
    }
}

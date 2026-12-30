//! Saved games. Each game has a folder of its own and cannot see any other.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Larger files are not ours.
const MAX_FILE: u64 = 32 << 20;

pub struct Folder(Option<PathBuf>);

/// Where programs keep their data for the current user.
fn data_folder() -> Option<PathBuf> {
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    if cfg!(windows) {
        return folder("APPDATA").map(|p| p.join("RustPlayer"));
    }
    let shared = folder("XDG_DATA_HOME").or_else(|| Some(folder("HOME")?.join(".local/share")));
    shared.map(|p| p.join("rustplayer"))
}

/// Keeps only letters and digits, and writes everything else as its code, so
/// that a name chosen by a game cannot lead anywhere else.
fn safe_name(name: &str) -> String {
    let mut out = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_lowercase() || byte.is_ascii_digit() {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02x}"));
        }
    }
    out
}

fn real_name(file: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = file.strip_suffix(".sol")?.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let digits = [rest.next()?, rest.next()?];
        bytes.push(u8::from_str_radix(std::str::from_utf8(&digits).ok()?, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

impl Folder {
    /// The folder belongs to the contents of the game's file, so it stays the
    /// same when the file is moved.
    pub fn new(path: &str, game: &[u8]) -> Self {
        let hash = game.iter().fold(0xCBF2_9CE4_8422_2325_u64, |hash, byte| {
            (hash ^ *byte as u64).wrapping_mul(0x0100_0000_01B3)
        });
        let name = Path::new(path).file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        let name: String = name.chars().filter(char::is_ascii_alphanumeric).take(40).collect();
        Self(data_folder().map(|f| f.join("saves").join(format!("{name}-{hash:016x}"))))
    }

    pub fn read(&self) -> BTreeMap<String, Vec<u8>> {
        let files = self.0.as_ref().and_then(|f| std::fs::read_dir(f).ok());
        let mut found = BTreeMap::new();
        for file in files.into_iter().flatten().flatten() {
            let small = file.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE);
            if let Some(name) = file.file_name().to_str().and_then(real_name)
                && small
                && let Ok(data) = std::fs::read(file.path())
            {
                found.insert(name, data);
            }
        }
        found
    }

    pub fn write(&self, saves: Vec<(String, Vec<u8>)>) {
        for (name, data) in saves {
            if let Err(error) = self.write_one(&name, &data) {
                eprintln!("Could not save the game: {error}");
            }
        }
    }

    fn write_one(&self, name: &str, data: &[u8]) -> std::io::Result<()> {
        let Some(folder) = &self.0 else {
            return Err(std::io::Error::other("there is no folder for saved games"));
        };
        std::fs::create_dir_all(folder)?;
        // A crash halfway must not destroy the previous save.
        let unfinished = folder.join("unfinished");
        std::fs::write(&unfinished, data)?;
        std::fs::rename(&unfinished, folder.join(format!("{}.sol", safe_name(name))))
    }
}

#[cfg(test)]
mod tests {
    use super::{real_name, safe_name};

    #[test]
    fn names_stay_inside_the_folder() {
        for name in ["save1", "../../Evil/Name", "C:\\x", "é"] {
            let safe = safe_name(name);
            assert!(!safe.contains(['/', '\\', '.', ':']));
            assert_eq!(real_name(&format!("{safe}.sol")).as_deref(), Some(name));
        }
    }
}

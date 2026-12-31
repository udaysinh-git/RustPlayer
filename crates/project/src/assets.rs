//! Files that become part of a game.

use std::path::Path;

use rp_as3::{Asset, Embed};
use rp_swf::write::Content;

use crate::{font, sound};

const BIGGEST: u64 = 256 << 20;

/// Reads the file that an `[Embed]` in a source file in `folder` asks for.
pub fn load(embed: &Embed, folder: &Path, root: &Path) -> Result<Content, String> {
    let source = &embed.source;
    // A slash in front stands for the top folder of the source.
    let mut path = match source.strip_prefix('/') {
        Some(rest) => root.join(rest),
        None => folder.join(source),
    };
    if !path.is_file() {
        path = root.join(source.trim_start_matches('/'));
    }
    let size = match std::fs::metadata(&path) {
        Ok(data) if data.is_file() => data.len(),
        _ => return Err(format!("there is no file {source}")),
    };
    if size > BIGGEST {
        return Err(format!("{source} is too large to put in a game"));
    }
    let data = std::fs::read(&path).map_err(|e| format!("cannot open {source}: {e}"))?;
    let content = match embed.kind {
        Asset::Data => Ok(Content::Data(data)),
        Asset::Picture => picture(data).map(Content::Picture),
        Asset::Sound => sound::read(&data).map(Content::Sound),
        Asset::Font => font::read(&data, &options(embed)).map(Content::Font),
    };
    content.map_err(|message| format!("cannot use {source}: {message}"))
}

fn options(embed: &Embed) -> font::Options<'_> {
    let find = |name: &str| embed.options.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str());
    font::Options {
        name: find("fontName").or(find("fontFamily")),
        bold: find("fontWeight").is_some_and(|w| w == "bold" || w.parse::<u32>().is_ok_and(|n| n >= 600)),
        italic: find("fontStyle").is_some_and(|s| s == "italic" || s == "oblique"),
        range: find("unicodeRange"),
    }
}

fn picture(data: Vec<u8>) -> Result<Vec<u8>, String> {
    if data.starts_with(b"\x89PNG") || data.starts_with(&[0xFF, 0xD8]) {
        return Ok(data);
    }
    let kind = if data.starts_with(b"GIF8") { "a GIF file" } else { "not a picture we know" };
    Err(format!("it is {kind}. Save it as PNG or JPEG"))
}

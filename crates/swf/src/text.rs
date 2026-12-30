//! Fonts, static text and text fields.

use rp_core::Result;

use crate::reader::Reader;
use crate::shape::{Shape, read_glyph};
use crate::{Color, Matrix, Rect};

#[derive(Debug, Clone, Default)]
pub struct Font {
    pub name: String,
    pub bold: bool,
    pub italic: bool,
    /// Size of the square that letters are drawn in.
    pub em: f32,
    pub glyphs: Vec<Shape>,
    /// Character of each glyph.
    pub codes: Vec<u16>,
    pub advances: Vec<i16>,
    pub ascent: f32,
    pub descent: f32,
    pub leading: f32,
    /// First character, second character, and the change in distance.
    pub kerning: Vec<(u16, u16, i16)>,
}

/// Letters in a row with one font and colour.
#[derive(Debug, Clone)]
pub struct Run {
    pub font: u16,
    pub color: Color,
    pub height: f32,
    pub x: f32,
    pub y: f32,
    /// Glyph number, then the distance to the next one.
    pub glyphs: Vec<(u32, f32)>,
}

#[derive(Debug, Clone)]
pub struct Text {
    pub bounds: Rect,
    pub matrix: Matrix,
    pub runs: Vec<Run>,
}

/// A text field, which scripts and players can change.
#[derive(Debug, Clone)]
pub struct Field {
    pub bounds: Rect,
    pub text: String,
    pub html: bool,
    pub word_wrap: bool,
    pub multiline: bool,
    pub password: bool,
    pub editable: bool,
    pub selectable: bool,
    pub border: bool,
    pub auto_size: bool,
    /// Draw with the font in the file instead of one from the system.
    pub embedded: bool,
    pub font: Option<u16>,
    pub height: f32,
    pub color: Color,
    pub max_length: u16,
    /// 0 left, 1 right, 2 centre, 3 justify.
    pub align: u8,
    pub left_margin: f32,
    pub right_margin: f32,
    pub indent: f32,
    pub leading: f32,
}

/// Reads DefineFont2 and 3, after the character id.
pub fn read_font(r: &mut Reader, version: u8) -> Result<Font> {
    let flags = r.u8()?;
    r.u8()?;
    let length = r.u8()? as usize;
    let name = String::from_utf8_lossy(r.bytes(length)?).trim_end_matches('\0').to_owned();
    let count = r.u16()? as usize;
    let (wide_offsets, wide_codes) = (flags & 0x08 != 0, flags & 0x04 != 0);
    let table = r.rest();
    let mut font = Font {
        name,
        bold: flags & 1 != 0,
        italic: flags & 2 != 0,
        em: if version >= 3 { 20480.0 } else { 1024.0 },
        ..Font::default()
    };
    if count == 0 {
        return Ok(font);
    }
    let mut r = Reader::new(table);
    let mut offsets = Vec::new();
    for _ in 0..=count {
        offsets.push(if wide_offsets { r.u32()? as usize } else { r.u16()? as usize });
    }
    for offset in &offsets[..count] {
        font.glyphs.push(read_glyph(&mut Reader::new(table.get(*offset..).unwrap_or_default()))?);
    }
    let mut r = Reader::new(table.get(offsets[count]..).unwrap_or_default());
    let code = |r: &mut Reader| if wide_codes { r.u16() } else { r.u8().map(u16::from) };
    for _ in 0..count {
        font.codes.push(code(&mut r)?);
    }
    if flags & 0x80 != 0 {
        font.ascent = r.u16()? as f32;
        font.descent = r.u16()? as f32;
        font.leading = r.u16()? as i16 as f32;
        for _ in 0..count {
            font.advances.push(r.u16()? as i16);
        }
        // Everything after this is optional in practice.
        for _ in 0..count {
            if r.rect().is_err() {
                return Ok(font);
            }
        }
        for _ in 0..r.u16().unwrap_or(0) {
            font.kerning.push((code(&mut r)?, code(&mut r)?, r.u16()? as i16));
        }
    }
    Ok(font)
}

/// Reads DefineFont, which has nothing but glyphs.
pub fn read_old_font(r: &mut Reader) -> Result<Font> {
    let table = r.rest();
    let mut r = Reader::new(table);
    let first = r.u16()? as usize;
    let mut font = Font { em: 1024.0, ..Font::default() };
    for index in 0..first / 2 {
        let offset = if index == 0 { first } else { r.u16()? as usize };
        font.glyphs.push(read_glyph(&mut Reader::new(table.get(offset..).unwrap_or_default()))?);
    }
    Ok(font)
}

/// Reads DefineFontInfo, which names the glyphs of an old font.
pub fn read_font_info(r: &mut Reader, version: u8, font: &mut Font) -> Result<()> {
    let length = r.u8()? as usize;
    font.name = String::from_utf8_lossy(r.bytes(length)?).trim_end_matches('\0').to_owned();
    let flags = r.u8()?;
    if version >= 2 {
        r.u8()?;
    }
    (font.italic, font.bold) = (flags & 4 != 0, flags & 2 != 0);
    font.codes.clear();
    for _ in 0..font.glyphs.len() {
        font.codes.push(if flags & 1 != 0 { r.u16()? } else { r.u8()? as u16 });
    }
    Ok(())
}

/// Reads DefineText and DefineText2, after the character id.
pub fn read_text(r: &mut Reader, version: u8) -> Result<Text> {
    let bounds = r.rect()?;
    let matrix = r.matrix()?;
    let (glyph_bits, advance_bits) = (r.u8()? as u32, r.u8()? as u32);
    let mut run = Run { font: 0, color: [0, 0, 0, 255], height: 0.0, x: 0.0, y: 0.0, glyphs: Vec::new() };
    let mut runs = Vec::new();
    loop {
        r.align();
        let flags = r.u8()?;
        if flags == 0 {
            break;
        }
        if flags & 8 != 0 {
            run.font = r.u16()?;
        }
        if flags & 4 != 0 {
            run.color = if version >= 2 { r.rgba()? } else { r.rgb()? };
        }
        if flags & 1 != 0 {
            run.x = r.u16()? as i16 as f32;
        }
        if flags & 2 != 0 {
            run.y = r.u16()? as i16 as f32;
        }
        if flags & 8 != 0 {
            run.height = r.u16()? as f32;
        }
        let start = run.x;
        for _ in 0..r.u8()? {
            let glyph = r.ub(glyph_bits.min(32))?;
            let advance = r.sb(advance_bits.min(32))? as f32;
            run.glyphs.push((glyph, advance));
            run.x += advance;
        }
        let next = run.x;
        runs.push(Run { x: start, glyphs: std::mem::take(&mut run.glyphs), ..run.clone() });
        run.x = next;
    }
    Ok(Text { bounds, matrix, runs })
}

/// Reads DefineEditText, after the character id.
pub fn read_field(r: &mut Reader) -> Result<Field> {
    let bounds = r.rect()?;
    let (first, second) = (r.u8()?, r.u8()?);
    let mut field = Field {
        bounds,
        text: String::new(),
        html: second & 0x02 != 0,
        word_wrap: first & 0x40 != 0,
        multiline: first & 0x20 != 0,
        password: first & 0x10 != 0,
        editable: first & 0x08 == 0,
        selectable: second & 0x10 == 0,
        border: second & 0x08 != 0,
        auto_size: second & 0x40 != 0,
        embedded: second & 0x01 != 0,
        font: None,
        height: 240.0,
        color: [0, 0, 0, 255],
        max_length: 0,
        align: 0,
        left_margin: 0.0,
        right_margin: 0.0,
        indent: 0.0,
        leading: 0.0,
    };
    if first & 0x01 != 0 {
        field.font = Some(r.u16()?);
    }
    if second & 0x80 != 0 {
        r.string()?;
    }
    if first & 0x01 != 0 || second & 0x80 != 0 {
        field.height = r.u16()? as f32;
    }
    if first & 0x04 != 0 {
        field.color = r.rgba()?;
    }
    if first & 0x02 != 0 {
        field.max_length = r.u16()?;
    }
    if second & 0x20 != 0 {
        field.align = r.u8()?;
        field.left_margin = r.u16()? as f32;
        field.right_margin = r.u16()? as f32;
        field.indent = r.u16()? as i16 as f32;
        field.leading = r.u16()? as i16 as f32;
    }
    r.string()?;
    if first & 0x80 != 0 {
        field.text = r.string()?;
    }
    Ok(field)
}

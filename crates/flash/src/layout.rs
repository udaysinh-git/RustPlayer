//! The contents of a text field: formatting, HTML and line breaking.

use std::rc::Rc;

use tiny_skia::{PathBuilder, Transform};

use crate::face::Face;
use crate::shapes::{Drawing, Paint, Part};

/// Space between the edge of a field and its text, in pixels.
pub const GUTTER: f32 = 2.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Format {
    pub font: String,
    pub size: f32,
    pub color: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub url: String,
    pub target: String,
    pub align: Align,
    pub left_margin: f32,
    pub right_margin: f32,
    pub indent: f32,
    pub block_indent: f32,
    pub leading: f32,
    pub spacing: f32,
    pub kerning: bool,
    pub bullet: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Right,
    Center,
    Justify,
}

impl Align {
    pub fn from_name(name: &str) -> Self {
        match name.to_ascii_lowercase().as_str() {
            "right" | "end" => Self::Right,
            "center" => Self::Center,
            "justify" => Self::Justify,
            _ => Self::Left,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Center => "center",
            Self::Justify => "justify",
        }
    }
}

impl Default for Format {
    fn default() -> Self {
        Self {
            font: "Times New Roman".into(),
            size: 12.0,
            color: 0,
            bold: false,
            italic: false,
            underline: false,
            url: String::new(),
            target: String::new(),
            align: Align::Left,
            left_margin: 0.0,
            right_margin: 0.0,
            indent: 0.0,
            block_indent: 0.0,
            leading: 0.0,
            spacing: 0.0,
            kerning: false,
            bullet: false,
        }
    }
}

/// One character and how it looks. Formats are shared between neighbours.
pub type Letter = (char, Rc<Format>);

pub fn plain(text: &str, format: &Rc<Format>) -> Vec<Letter> {
    let mut letters = Vec::new();
    let mut previous = '\0';
    for c in text.chars() {
        // Every kind of line break becomes a carriage return.
        if c != '\n' {
            letters.push((c, format.clone()));
        } else if previous != '\r' {
            letters.push(('\r', format.clone()));
        }
        previous = c;
    }
    letters
}

pub struct Line {
    /// Range of letters, including the line break.
    pub from: usize,
    pub to: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub leading: f32,
    /// Left edge of each letter, then the right edge of the last.
    pub edges: Vec<f32>,
}

impl Line {
    pub fn height(&self) -> f32 {
        self.ascent + self.descent + self.leading
    }
}

pub struct Layout {
    pub lines: Vec<Line>,
    pub width: f32,
    pub height: f32,
}

/// Finds the font for a format.
pub type Faces<'a> = &'a dyn Fn(&Format) -> Option<Rc<Face>>;

/// Splits text into lines. `width` is that of the whole field.
pub fn arrange(letters: &[Letter], default: &Rc<Format>, faces: Faces, width: f32, wrap: bool) -> Layout {
    let mut lines: Vec<Line> = Vec::new();
    let mut y = GUTTER;
    let mut from = 0;
    let mut paragraph_start = true;
    let mut last_format: Option<(Rc<Format>, Option<Rc<Face>>)> = None;
    let mut face_of = |format: &Rc<Format>| match &last_format {
        Some((known, face)) if Rc::ptr_eq(known, format) => face.clone(),
        _ => {
            let face = faces(format);
            last_format = Some((format.clone(), face.clone()));
            face
        }
    };
    loop {
        let first = letters.get(from).map_or(default, |l| &l.1);
        let bullet = if first.bullet { 36.0 } else { 0.0 };
        let left = GUTTER
            + first.left_margin
            + first.block_indent
            + bullet
            + if paragraph_start { first.indent } else { 0.0 };
        let room = (width - GUTTER - first.right_margin - left).max(1.0);
        let mut edges = vec![0.0];
        let mut x = 0.0;
        let mut end = from;
        let mut space = None;
        let mut broke = false;
        let mut previous: Option<char> = None;
        while let Some((c, format)) = letters.get(end) {
            if *c == '\r' {
                end += 1;
                edges.push(x);
                broke = true;
                break;
            }
            let mut advance = 0.0;
            if let Some(face) = face_of(format) {
                let scale = format.size / face.em;
                if let Some(glyph) = face.glyph(*c) {
                    advance = glyph.advance * scale;
                } else if let Some(space) = face.glyph(' ') {
                    advance = space.advance * scale;
                }
                if format.kerning && let Some(previous) = previous {
                    x += face.kerning(previous, *c) * scale;
                }
            }
            advance += format.spacing;
            if wrap && x + advance > room + 0.01 && *c != ' ' && end > from {
                if let Some(at) = space {
                    end = at;
                    edges.truncate(end - from + 1);
                }
                break;
            }
            x += advance;
            edges.push(x);
            end += 1;
            if matches!(c, ' ' | '-') {
                space = Some(end);
            }
            previous = Some(*c);
        }
        let mut line = Line {
            from,
            to: end,
            x: left,
            y,
            width: 0.0,
            ascent: 0.0,
            descent: 0.0,
            leading: first.leading,
            edges,
        };
        // Spaces at the end of a line do not count when it is aligned.
        let mut last = end;
        while last > from && matches!(letters[last - 1].0, ' ' | '\r') {
            last -= 1;
        }
        let trimmed = line.edges[last - from];
        line.width = if wrap && !broke && end < letters.len() { trimmed } else { *line.edges.last().unwrap_or(&0.0) };
        let mut formats: Vec<&Rc<Format>> = letters[from..end].iter().map(|l| &l.1).collect();
        formats.dedup_by(|a, b| Rc::ptr_eq(a, b));
        if formats.is_empty() {
            formats.push(letters.last().map_or(default, |l| &l.1));
        }
        for format in formats {
            if let Some(face) = face_of(format) {
                let scale = format.size / face.em;
                line.ascent = line.ascent.max(face.ascent * scale);
                line.descent = line.descent.max(face.descent * scale);
            }
        }
        match first.align {
            Align::Right => line.x += (room - trimmed).max(0.0),
            Align::Center => line.x += ((room - trimmed) / 2.0).max(0.0),
            Align::Justify if wrap && !broke && end < letters.len() => {
                let gaps = letters[from..last].iter().filter(|l| l.0 == ' ').count();
                if gaps > 0 {
                    let extra = (room - trimmed) / gaps as f32;
                    let mut added = 0.0;
                    for (index, letter) in letters[from..end].iter().enumerate() {
                        if letter.0 == ' ' && from + index < last {
                            added += extra;
                        }
                        line.edges[index + 1] += added;
                    }
                }
            }
            _ => {}
        }
        y += line.height();
        lines.push(line);
        paragraph_start = broke;
        from = end;
        if from >= letters.len() && !broke {
            break;
        }
    }
    let width = lines.iter().map(|l| l.width).fold(0.0, f32::max);
    let height = lines.iter().map(Line::height).sum::<f32>();
    // The space below the last line is not part of the text.
    let height = height - lines.last().map_or(0.0, |l| l.leading);
    Layout { lines, width, height }
}

/// Draws lines, starting with number `first`, as outlines in twips.
pub fn draw(
    letters: &[Letter],
    layout: &Layout,
    faces: Faces,
    first: usize,
    offset: (f32, f32),
    limit: f32,
    password: bool,
) -> Drawing {
    let mut parts = Vec::new();
    let top = layout.lines.get(first).map_or(0.0, |l| l.y - GUTTER);
    for line in layout.lines.iter().skip(first) {
        if line.y - top + line.ascent + line.descent > limit + 1.0 && line.y - top > GUTTER {
            break;
        }
        let base = line.y - top + line.ascent + offset.1;
        let mut at = line.from;
        while at < line.to {
            let format = letters[at].1.clone();
            let mut path = PathBuilder::new();
            let start = at;
            let face = faces(&format);
            while at < line.to && Rc::ptr_eq(&letters[at].1, &format) {
                let c = if password && letters[at].0 != '\r' { '*' } else { letters[at].0 };
                if let Some(face) = &face
                    && let Some(glyph) = face.glyph(c)
                    && let Some(outline) = &glyph.path
                {
                    let scale = format.size / face.em * 20.0;
                    let slant = if format.italic && !face.italic { -0.2 } else { 0.0 };
                    let x = (line.x + line.edges[at - line.from] + offset.0) * 20.0;
                    let place = Transform::from_row(scale, 0.0, slant * scale, scale, x, base * 20.0);
                    if let Some(outline) = outline.clone().transform(place) {
                        path.push_path(&outline);
                    }
                }
                at += 1;
            }
            if format.underline {
                let from = line.x + line.edges[start - line.from] + offset.0;
                let to = line.x + line.edges[at - line.from] + offset.0;
                let y = base + format.size * 0.1;
                let thick = (format.size / 14.0).max(1.0);
                if let Some(rect) = tiny_skia::Rect::from_ltrb(
                    from * 20.0,
                    y * 20.0,
                    to * 20.0,
                    (y + thick) * 20.0,
                ) {
                    path.push_rect(rect);
                }
            }
            if let Some(path) = path.finish() {
                let [_, r, g, b] = format.color.to_be_bytes();
                parts.push(Part { path, fill: Paint::Solid([r, g, b, 255]), stroke: None });
            }
        }
    }
    let mut drawing = Drawing::from_parts(parts);
    drawing.winding = true;
    drawing
}

// ----- HTML -----

/// Reads the small part of HTML that Flash knows.
pub fn parse_html(html: &str, default: &Rc<Format>, multiline: bool) -> Vec<Letter> {
    let mut letters: Vec<Letter> = Vec::new();
    let mut stack: Vec<(String, Rc<Format>)> = Vec::new();
    let mut format = default.clone();
    let mut rest = html;
    while let Some(c) = rest.chars().next() {
        if c != '<' {
            let end = rest.find('<').unwrap_or(rest.len());
            let text = unescape(&rest[..end]);
            letters.extend(text.chars().filter(|c| *c != '\n').map(|c| (c, format.clone())));
            rest = &rest[end..];
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let tag = &rest[1..end];
        rest = &rest[end + 1..];
        if let Some(name) = tag.strip_prefix('/') {
            let name = name.trim().to_ascii_lowercase();
            if matches!(name.as_str(), "p" | "li") && multiline {
                letters.push(('\r', format.clone()));
            }
            if let Some(at) = stack.iter().rposition(|(n, _)| *n == name) {
                format = stack[at].1.clone();
                stack.truncate(at);
            }
            continue;
        }
        let closed = tag.ends_with('/');
        let tag = tag.trim_end_matches('/');
        let (name, attributes) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        let name = name.trim().to_ascii_lowercase();
        let mut new = (*format).clone();
        match name.as_str() {
            "br" | "sbr" => {
                if multiline {
                    letters.push(('\r', format.clone()));
                }
                continue;
            }
            "b" => new.bold = true,
            "i" => new.italic = true,
            "u" => new.underline = true,
            "li" => {
                new.bullet = true;
                if letters.last().is_some_and(|l| l.0 != '\r') {
                    letters.push(('\r', format.clone()));
                }
            }
            _ => {}
        }
        for (key, value) in read_attributes(attributes) {
            let number = value.parse::<f32>();
            match (name.as_str(), key.as_str()) {
                ("font", "face") => new.font = value,
                ("font", "size") => match (value.strip_prefix(['+', '-']), number) {
                    (Some(_), Ok(change)) => new.size += change,
                    (None, Ok(size)) => new.size = size,
                    _ => {}
                },
                ("font", "color") => {
                    if let Ok(color) = u32::from_str_radix(value.trim_start_matches('#'), 16) {
                        new.color = color & 0xFF_FFFF;
                    }
                }
                ("font", "letterspacing") => new.spacing = number.unwrap_or(0.0),
                ("font", "kerning") => new.kerning = value == "1",
                ("p", "align") => new.align = Align::from_name(&value),
                ("a", "href") => new.url = value,
                ("a", "target") => new.target = value,
                ("textformat", "leftmargin") => new.left_margin = number.unwrap_or(0.0),
                ("textformat", "rightmargin") => new.right_margin = number.unwrap_or(0.0),
                ("textformat", "indent") => new.indent = number.unwrap_or(0.0),
                ("textformat", "blockindent") => new.block_indent = number.unwrap_or(0.0),
                ("textformat", "leading") => new.leading = number.unwrap_or(0.0),
                _ => {}
            }
        }
        if !closed {
            stack.push((name, format));
            format = Rc::new(new);
        }
    }
    letters
}

fn read_attributes(mut text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    while let Some((key, rest)) = text.split_once('=') {
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
        let (value, after) = match quote {
            Some(quote) => rest[1..].split_once(quote).unwrap_or((&rest[1..], "")),
            None => rest.split_once(char::is_whitespace).unwrap_or((rest, "")),
        };
        found.push((key.trim().to_ascii_lowercase(), unescape(value)));
        text = after;
    }
    found
}

fn unescape(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let entity = rest.find(';').filter(|end| *end < 12).map(|end| &rest[1..end]);
        let c = entity.and_then(|name| match name {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (c, entity) {
            (Some(c), Some(name)) => {
                out.push(c);
                rest = &rest[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Writes text the way Flash's htmlText does.
pub fn to_html(letters: &[Letter]) -> String {
    let mut out = String::new();
    let mut paragraphs: Vec<&[Letter]> = letters.split(|l| l.0 == '\r').collect();
    if letters.is_empty() {
        return out;
    }
    if paragraphs.len() > 1 && paragraphs.last().is_some_and(|p| p.is_empty()) {
        paragraphs.pop();
    }
    for paragraph in paragraphs {
        let first = paragraph.first().or(letters.first()).map(|l| l.1.clone()).unwrap_or_default();
        let tag = if first.bullet { "LI".to_owned() } else { "P".to_owned() };
        let block = first.left_margin != 0.0
            || first.right_margin != 0.0
            || first.indent != 0.0
            || first.block_indent != 0.0
            || first.leading != 0.0;
        if block {
            out.push_str("<TEXTFORMAT");
            for (name, value) in [
                ("LEFTMARGIN", first.left_margin),
                ("RIGHTMARGIN", first.right_margin),
                ("INDENT", first.indent),
                ("BLOCKINDENT", first.block_indent),
                ("LEADING", first.leading),
            ] {
                if value != 0.0 {
                    out.push_str(&format!(" {name}=\"{value}\""));
                }
            }
            out.push('>');
        }
        if first.bullet {
            out.push_str("<LI>");
        } else {
            out.push_str(&format!("<P ALIGN=\"{}\">", first.align.name().to_ascii_uppercase()));
        }
        for run in paragraph.chunk_by(|a, b| a.1 == b.1) {
            let format = &run[0].1;
            out.push_str(&format!(
                "<FONT FACE=\"{}\" SIZE=\"{}\" COLOR=\"#{:06X}\" LETTERSPACING=\"{}\" KERNING=\"{}\">",
                format.font, format.size, format.color, format.spacing, format.kerning as u8
            ));
            if !format.url.is_empty() {
                out.push_str(&format!("<A HREF=\"{}\" TARGET=\"{}\">", format.url, format.target));
            }
            let marks = [(format.bold, "B"), (format.italic, "I"), (format.underline, "U")];
            for (_, name) in marks.iter().filter(|m| m.0) {
                out.push_str(&format!("<{name}>"));
            }
            for (c, _) in run {
                match c {
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    '&' => out.push_str("&amp;"),
                    '"' => out.push_str("&quot;"),
                    '\'' => out.push_str("&apos;"),
                    '\u{a0}' => out.push_str("&nbsp;"),
                    c => out.push(*c),
                }
            }
            for (_, name) in marks.iter().rev().filter(|m| m.0) {
                out.push_str(&format!("</{name}>"));
            }
            if !format.url.is_empty() {
                out.push_str("</A>");
            }
            out.push_str("</FONT>");
        }
        out.push_str(&format!("</{tag}>"));
        if block {
            out.push_str("</TEXTFORMAT>");
        }
    }
    out
}

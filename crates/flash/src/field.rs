//! flash.text: TextField, TextFormat, StaticText and Font.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use rp_avm2::builtins::{arg, int_arg, nothing, number_arg, text_arg};
use rp_avm2::{Kind as Type, NativeFn, Res, Str, Value, Vm};
use rp_swf::Field;

use crate::display::this_id;
use crate::events::{self, set};
use crate::face::Face;
use crate::geom::make;
use crate::layout::{self, Align, Format, GUTTER, Layout, Letter};
use crate::shapes::{Drawing, Paint, Part};
use crate::stage::{Fonts, Id, Library, host, player};

/// Most text one field will hold.
const MAX_LETTERS: usize = 1 << 20;

pub struct TextBox {
    pub letters: Vec<Letter>,
    pub format: Rc<Format>,
    /// Left, top, width and height in pixels, in the object's own space.
    pub area: [f32; 4],
    pub auto_size: Option<Align>,
    pub word_wrap: bool,
    pub multiline: bool,
    pub password: bool,
    pub input: bool,
    pub selectable: bool,
    pub embedded: bool,
    pub border: Option<u32>,
    pub border_color: u32,
    pub background: Option<u32>,
    pub background_color: u32,
    pub max_letters: usize,
    pub restrict: Option<String>,
    /// First visible line, counted from 0.
    pub scroll: usize,
    pub scroll_x: f32,
    /// Selected range. The caret is at the second end.
    pub selection: (usize, usize),
    fonts: Fonts,
    layout: RefCell<Option<Rc<Layout>>>,
    drawing: RefCell<Option<Arc<Drawing>>>,
}

impl TextBox {
    pub fn new(fonts: Fonts) -> Self {
        Self {
            letters: Vec::new(),
            format: Rc::default(),
            area: [0.0, 0.0, 100.0, 100.0],
            auto_size: None,
            word_wrap: false,
            multiline: false,
            password: false,
            input: false,
            selectable: true,
            embedded: false,
            border: None,
            border_color: 0,
            background: None,
            background_color: 0xFF_FFFF,
            max_letters: 0,
            restrict: None,
            scroll: 0,
            scroll_x: 0.0,
            selection: (0, 0),
            fonts,
            layout: RefCell::default(),
            drawing: RefCell::default(),
        }
    }

    pub fn from_field(field: &Field, library: &Library, fonts: Fonts) -> Self {
        let mut text = Self::new(fonts);
        let b = field.bounds;
        text.area = [b.x_min, b.y_min, b.x_max - b.x_min, b.y_max - b.y_min].map(|n| n as f32 / 20.0);
        let face = field.font.and_then(|id| library.face(id));
        let [r, g, b, _] = field.color;
        text.format = Rc::new(Format {
            font: face.as_ref().map_or_else(|| "Times New Roman".into(), |f| f.name.clone()),
            bold: face.as_ref().is_some_and(|f| f.bold),
            italic: face.as_ref().is_some_and(|f| f.italic),
            size: field.height / 20.0,
            color: u32::from_be_bytes([0, r, g, b]),
            align: [Align::Left, Align::Right, Align::Center, Align::Justify][field.align as usize & 3],
            left_margin: field.left_margin / 20.0,
            right_margin: field.right_margin / 20.0,
            indent: field.indent / 20.0,
            leading: field.leading / 20.0,
            ..Format::default()
        });
        text.word_wrap = field.word_wrap;
        text.multiline = field.multiline;
        text.password = field.password;
        text.input = field.editable;
        text.selectable = field.selectable;
        text.embedded = field.embedded;
        if field.border {
            text.border = Some(0);
            text.background = Some(0xFF_FFFF);
        }
        if field.auto_size {
            text.auto_size = Some(text.format.align);
        }
        text.max_letters = field.max_length as usize;
        text.letters = if field.html {
            layout::parse_html(&field.text, &text.format, true)
        } else {
            layout::plain(&field.text, &text.format)
        };
        text.changed();
        text
    }

    /// The font to draw a format with.
    fn face(&self, format: &Format) -> Option<Rc<Face>> {
        let same_name = |f: &&Rc<Face>| f.name.eq_ignore_ascii_case(&format.font);
        let fonts = self.fonts.borrow();
        let mut named = fonts.iter().filter(same_name);
        let exact = named.clone().find(|f| f.bold == format.bold && f.italic == format.italic);
        // Text that names a font in the file but not as embedded still looks
        // best with it, since the player has few fonts of its own.
        let found = exact.or_else(|| named.next()).cloned();
        found.or_else(|| crate::face::system(&format.font, format.bold))
    }

    pub fn layout(&self) -> Rc<Layout> {
        if let Some(layout) = &*self.layout.borrow() {
            return layout.clone();
        }
        let wrap = self.word_wrap;
        let faces = |format: &Format| self.face(format);
        let layout = layout::arrange(&self.letters, &self.format, &faces, self.area[2], wrap);
        let layout = Rc::new(layout);
        *self.layout.borrow_mut() = Some(layout.clone());
        layout
    }

    /// Must be called after anything that affects how the text looks.
    pub fn changed(&mut self) {
        self.layout.take();
        self.drawing.take();
        let Some(align) = self.auto_size else { return };
        let layout = self.layout();
        let old = self.area;
        if !self.word_wrap {
            self.area[2] = layout.width + GUTTER * 2.0;
            match align {
                Align::Right => self.area[0] += old[2] - self.area[2],
                Align::Center => self.area[0] += (old[2] - self.area[2]) / 2.0,
                _ => {}
            }
            self.layout.take();
        }
        self.area[3] = layout.height + GUTTER * 2.0;
    }

    pub fn text(&self) -> String {
        self.letters.iter().map(|l| l.0).collect()
    }

    pub fn drawing(&self, focused: bool) -> Arc<Drawing> {
        if !focused && let Some(drawing) = &*self.drawing.borrow() {
            return drawing.clone();
        }
        let layout = self.layout();
        let faces = |format: &Format| self.face(format);
        let [left, top, _, height] = self.area;
        let mut drawing = layout::draw(
            &self.letters,
            &layout,
            &faces,
            self.scroll,
            (left - self.scroll_x, top),
            if self.auto_size.is_some() { f32::MAX } else { height },
            self.password,
        );
        if focused {
            self.add_caret(&layout, &mut drawing);
            return Arc::new(drawing);
        }
        let drawing = Arc::new(drawing);
        *self.drawing.borrow_mut() = Some(drawing.clone());
        drawing
    }

    /// True if some of the text would be drawn outside the box.
    pub fn overflows(&self) -> bool {
        self.auto_size.is_none() && {
            let layout = self.layout();
            layout.width + GUTTER * 2.0 > self.area[2] || layout.height + GUTTER * 2.0 > self.area[3]
        }
    }

    /// Background and border, drawn below the text.
    pub fn frame(&self) -> Option<Drawing> {
        if self.background.is_none() && self.border.is_none() {
            return None;
        }
        let [x, y, w, h] = self.area.map(|n| n * 20.0);
        let path = tiny_skia::PathBuilder::from_rect(tiny_skia::Rect::from_xywh(x, y, w, h)?);
        let solid = |rgb: u32| {
            let [_, r, g, b] = rgb.to_be_bytes();
            Paint::Solid([r, g, b, 255])
        };
        let mut parts = Vec::new();
        if let Some(color) = self.background {
            parts.push(Part { path: path.clone(), fill: solid(color), stroke: None });
        }
        if let Some(color) = self.border {
            let stroke = Some(tiny_skia::Stroke { width: 20.0, ..Default::default() });
            parts.push(Part { path, fill: solid(color), stroke });
        }
        Some(Drawing::from_parts(parts))
    }

    fn add_caret(&self, layout: &Layout, drawing: &mut Drawing) {
        let (from, to) = (self.selection.0.min(self.selection.1), self.selection.0.max(self.selection.1));
        let top = layout.lines.get(self.scroll).map_or(0.0, |l| l.y - GUTTER);
        for (index, line) in layout.lines.iter().enumerate().skip(self.scroll) {
            let last = index + 1 == layout.lines.len();
            let inside = |at: usize| at >= line.from && (at < line.to || last);
            if from == to && !(self.input && inside(to)) {
                continue;
            }
            if from != to && (to <= line.from || from >= line.to) {
                continue;
            }
            let edge = |at: usize| {
                let at = at.clamp(line.from, line.to) - line.from;
                line.x + line.edges.get(at).copied().unwrap_or(0.0)
            };
            let (x1, x2) = if from == to { (edge(to), edge(to) + 1.0) } else { (edge(from), edge(to)) };
            let offset = (self.area[0] - self.scroll_x, self.area[1] + line.y - top);
            let rect = tiny_skia::Rect::from_ltrb(
                (x1 + offset.0) * 20.0,
                offset.1 * 20.0,
                (x2.max(x1 + 1.0) + offset.0) * 20.0,
                (offset.1 + line.ascent + line.descent) * 20.0,
            );
            if let Some(rect) = rect {
                let alpha = if from == to { 255 } else { 90 };
                let path = tiny_skia::PathBuilder::from_rect(rect);
                drawing.parts.push(Part { path, fill: Paint::Solid([0, 0, 0, alpha]), stroke: None });
            }
        }
    }

    /// Letter closest to a point in the object's own space, in pixels.
    pub fn letter_at(&self, x: f32, y: f32) -> usize {
        let layout = self.layout();
        let top = layout.lines.get(self.scroll).map_or(0.0, |l| l.y - GUTTER);
        let (x, y) = (x - self.area[0] + self.scroll_x, y - self.area[1] + top);
        let line = layout.lines.iter().find(|l| y < l.y + l.height()).or(layout.lines.last());
        let Some(line) = line else { return 0 };
        let end = if line.to > line.from && self.letters[line.to - 1].0 == '\r' { line.to - 1 } else { line.to };
        (line.from..end)
            .find(|at| {
                let i = at - line.from;
                x < line.x + (line.edges[i] + line.edges[i + 1]) / 2.0
            })
            .unwrap_or(end)
    }

    /// Lines that fit, starting at the current scroll position.
    fn visible_lines(&self) -> usize {
        let layout = self.layout();
        let room = self.area[3] - GUTTER * 2.0;
        let mut used = 0.0;
        let fits = layout.lines.iter().skip(self.scroll).take_while(|l| {
            used += l.ascent + l.descent;
            let fits = used <= room + 0.5;
            used += l.leading;
            fits
        });
        fits.count().max(1)
    }

    fn max_scroll(&self) -> usize {
        let layout = self.layout();
        let room = self.area[3] - GUTTER * 2.0;
        let mut used = 0.0;
        let fits = layout.lines.iter().rev().take_while(|l| {
            used += l.height();
            used <= room + 0.5
        });
        layout.lines.len() - fits.count().clamp(1, layout.lines.len())
    }

    pub fn replace(&mut self, from: usize, to: usize, new: Vec<Letter>) {
        let length = self.letters.len();
        let (from, to) = (from.min(length), to.clamp(from.min(length), length));
        let room = MAX_LETTERS.saturating_sub(length - (to - from));
        self.letters.splice(from..to, new.into_iter().take(room));
        self.scroll = self.scroll.min(self.max_scroll_after_change());
    }

    fn max_scroll_after_change(&mut self) -> usize {
        self.changed();
        self.max_scroll()
    }

    /// Whether the `restrict` setting lets a character be typed.
    fn allows(&self, c: char) -> bool {
        let Some(rules) = &self.restrict else { return true };
        let mut allowed = rules.starts_with('^');
        let mut accept = true;
        let mut chars = rules.chars().peekable();
        while let Some(mut from) = chars.next() {
            if from == '^' {
                accept = !accept;
                continue;
            }
            if from == '\\' {
                from = chars.next().unwrap_or('\\');
            }
            let mut to = from;
            if chars.peek() == Some(&'-') {
                chars.next();
                to = chars.next().unwrap_or(from);
            }
            if (from..=to).contains(&c) {
                allowed = accept;
            }
        }
        allowed
    }
}

/// Puts the caret under the mouse. With `extend` the selection grows to it.
/// Returns the link that was hit.
pub fn point(vm: &mut Vm, id: Id, extend: bool) -> Option<String> {
    let player = host(vm);
    let to_field = crate::geom::invert(player.world(id));
    let (x, y) = (player.mouse.x as f32 * 20.0, player.mouse.y as f32 * 20.0);
    let (x, y) = crate::geom::apply(to_field, x, y);
    let text = player.node_mut(id).text.as_mut()?;
    let at = text.letter_at(x / 20.0, y / 20.0);
    if text.selectable || text.input {
        text.selection = (if extend { text.selection.0 } else { at }, at);
    }
    text.letters.get(at).map(|l| l.1.url.clone()).filter(|url| !url.is_empty())
}

/// Handles a key typed into the focused field. Returns true if it was used.
pub fn type_key(vm: &mut Vm, id: Id, code: u32, c: char) -> Res<bool> {
    let Some(text) = &mut host(vm).node_mut(id).text else { return Ok(false) };
    if !text.input {
        return Ok(false);
    }
    let (from, to) = (text.selection.0.min(text.selection.1), text.selection.0.max(text.selection.1));
    let mut change: Option<(usize, usize, Option<char>)> = None;
    match code {
        37 => text.selection = [if from == to { from.saturating_sub(1) } else { from }; 2].into(),
        39 => text.selection = [if from == to { (to + 1).min(text.letters.len()) } else { to }; 2].into(),
        36 => text.selection = (0, 0),
        35 => text.selection = (text.letters.len(), text.letters.len()),
        8 => change = Some((if from == to { from.saturating_sub(1) } else { from }, to, None)),
        46 => change = Some((from, if from == to { to + 1 } else { to }, None)),
        13 if text.multiline => change = Some((from, to, Some('\r'))),
        _ if c >= ' ' && c != '\u{7f}' => {
            let full = text.max_letters > 0 && text.letters.len() - (to - from) >= text.max_letters;
            if text.allows(c) && !full {
                change = Some((from, to, Some(c)));
            }
        }
        _ => return Ok(false),
    }
    let Some((from, to, new)) = change else { return Ok(true) };
    let Some(object) = host(vm).node(id).object.map(Value::Object) else { return Ok(true) };
    if let Some(c) = new {
        let mut args = vec![Value::str("textInput"), Value::Bool(true), Value::Bool(true)];
        args.push(Value::from(c.to_string()));
        let event = vm.construct(vm.native_class("TextEvent"), &args)?;
        if !events::dispatch(vm, &object, &event)? {
            return Ok(true);
        }
    }
    if let Some(text) = &mut host(vm).node_mut(id).text {
        let format = text.letters.get(from.saturating_sub(1)).map_or(&text.format, |l| &l.1).clone();
        let new: Vec<Letter> = new.into_iter().map(|c| (c, format.clone())).collect();
        let caret = from + new.len();
        text.replace(from, to, new);
        text.selection = (caret, caret);
    }
    events::send(vm, &object, "change", true)?;
    Ok(true)
}

// ----- TextFormat -----

/// Names of the properties of TextFormat, in constructor order.
const FIELDS: [&str; 13] = [
    "font",
    "size",
    "color",
    "bold",
    "italic",
    "underline",
    "url",
    "target",
    "align",
    "leftMargin",
    "rightMargin",
    "indent",
    "leading",
];

/// Changes the parts of a format that a TextFormat object sets.
fn apply_format(vm: &mut Vm, object: &Value, format: &mut Format) -> Res<()> {
    for name in FIELDS.into_iter().chain(["letterSpacing", "blockIndent", "kerning", "bullet"]) {
        let value = events::get(vm, object, name)?;
        if value.is_nothing() {
            continue;
        }
        match name {
            "font" => format.font = vm.to_str(&value)?.to_string(),
            "url" => format.url = vm.to_str(&value)?.to_string(),
            "target" => format.target = vm.to_str(&value)?.to_string(),
            "align" => format.align = Align::from_name(&vm.to_str(&value)?),
            "color" => format.color = vm.to_i32(&value)? as u32 & 0xFF_FFFF,
            "bold" => format.bold = value.to_bool(),
            "italic" => format.italic = value.to_bool(),
            "underline" => format.underline = value.to_bool(),
            "kerning" => format.kerning = value.to_bool(),
            "bullet" => format.bullet = value.to_bool(),
            _ => {
                let number = vm.to_number(&value)? as f32;
                let number = if number.is_finite() { number } else { 0.0 };
                *match name {
                    "size" => &mut format.size,
                    "leftMargin" => &mut format.left_margin,
                    "rightMargin" => &mut format.right_margin,
                    "indent" => &mut format.indent,
                    "leading" => &mut format.leading,
                    "letterSpacing" => &mut format.spacing,
                    _ => &mut format.block_indent,
                } = number.clamp(-10_000.0, 10_000.0);
            }
        }
    }
    format.size = format.size.clamp(1.0, 2000.0);
    Ok(())
}

/// A TextFormat object. Parts that differ between the formats stay null.
fn write_format(vm: &mut Vm, formats: &[Rc<Format>]) -> Res<Value> {
    let object = Value::Object(vm.alloc(vm.native_class("TextFormat")));
    let Some(first) = formats.first().cloned() else { return Ok(object) };
    let number = |n: f32| Value::Number(n as f64);
    let list: [(&str, Value, bool); 17] = [
        ("font", Value::str(&first.font), formats.iter().all(|f| f.font == first.font)),
        ("size", number(first.size), formats.iter().all(|f| f.size == first.size)),
        ("color", Value::Uint(first.color), formats.iter().all(|f| f.color == first.color)),
        ("bold", first.bold.into(), formats.iter().all(|f| f.bold == first.bold)),
        ("italic", first.italic.into(), formats.iter().all(|f| f.italic == first.italic)),
        ("underline", first.underline.into(), formats.iter().all(|f| f.underline == first.underline)),
        ("url", Value::str(&first.url), formats.iter().all(|f| f.url == first.url)),
        ("target", Value::str(&first.target), formats.iter().all(|f| f.target == first.target)),
        ("align", Value::str(first.align.name()), formats.iter().all(|f| f.align == first.align)),
        ("leftMargin", number(first.left_margin), formats.iter().all(|f| f.left_margin == first.left_margin)),
        ("rightMargin", number(first.right_margin), formats.iter().all(|f| f.right_margin == first.right_margin)),
        ("indent", number(first.indent), formats.iter().all(|f| f.indent == first.indent)),
        ("leading", number(first.leading), formats.iter().all(|f| f.leading == first.leading)),
        ("letterSpacing", number(first.spacing), formats.iter().all(|f| f.spacing == first.spacing)),
        ("blockIndent", number(first.block_indent), formats.iter().all(|f| f.block_indent == first.block_indent)),
        ("kerning", first.kerning.into(), formats.iter().all(|f| f.kerning == first.kerning)),
        ("bullet", first.bullet.into(), formats.iter().all(|f| f.bullet == first.bullet)),
    ];
    for (name, value, same) in list {
        if same {
            set(vm, &object, name, value)?;
        }
    }
    let tabs = vm.new_array(Vec::new());
    set(vm, &object, "tabStops", tabs)?;
    Ok(object)
}

// ----- TextField -----

fn read<T>(vm: &mut Vm, this: &Value, look: impl FnOnce(&TextBox) -> T) -> Res<T> {
    let id = this_id(vm, this)?;
    if host(vm).node(id).text.is_none() {
        let fonts = host(vm).fonts.clone();
        host(vm).node_mut(id).text = Some(Box::new(TextBox::new(fonts)));
    }
    match &host(vm).node(id).text {
        Some(text) => Ok(look(text)),
        None => Err(vm.type_error(2007, "Parameter must be non-null.")),
    }
}

/// Changes a field and lays it out again.
fn edit(vm: &mut Vm, this: &Value, change: impl FnOnce(&mut TextBox)) -> Res<Value> {
    read(vm, this, |_| ())?;
    let id = this_id(vm, this)?;
    if let Some(text) = &mut host(vm).node_mut(id).text {
        change(text);
        text.changed();
    }
    Ok(Value::Undefined)
}

macro_rules! switch {
    ($field:ident) => {
        (
            |vm, this, _| Ok(read(vm, this, |t| t.$field)?.into()),
            |vm, this, args| {
                let on = arg(args, 0).to_bool();
                edit(vm, this, |t| t.$field = on)
            },
        )
    };
}

type Accessor = (NativeFn, NativeFn);

fn index(vm: &mut Vm, args: &[Value], at: usize, default: i32) -> Res<usize> {
    Ok(int_arg(vm, args, at, default)?.max(0) as usize)
}

fn required(vm: &mut Vm, args: &[Value], name: &str) -> Res<Str> {
    if arg(args, 0).is_nothing() {
        return Err(vm.type_error(2007, &format!("Parameter {name} must be non-null.")));
    }
    text_arg(vm, args, 0)
}

fn set_text(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let text = required(vm, args, "text")?;
    edit(vm, this, |t| {
        t.letters = layout::plain(&text, &t.format);
        t.letters.truncate(MAX_LETTERS);
        (t.scroll, t.scroll_x) = (0, 0.0);
        t.selection = (0, 0);
    })
}

fn set_text_format(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let object = arg(args, 0);
    let (from, to) = (int_arg(vm, args, 1, -1)?, int_arg(vm, args, 2, -1)?);
    let length = read(vm, this, |t| t.letters.len())? as i32;
    let (from, to) = match (from, to) {
        (-1, _) => (0, length),
        (from, -1) => (from, from + 1),
        range => range,
    };
    if from < 0 || to > length || from > to {
        return Err(vm.error("RangeError", 2006, "The supplied index is out of bounds."));
    }
    let id = this_id(vm, this)?;
    let old: Vec<Letter> = read(vm, this, |t| t.letters[from as usize..to as usize].to_vec())?;
    let mut new = Vec::with_capacity(old.len());
    for run in old.chunk_by(|a, b| Rc::ptr_eq(&a.1, &b.1)) {
        let mut format = (*run[0].1).clone();
        apply_format(vm, &object, &mut format)?;
        let format = Rc::new(format);
        new.extend(run.iter().map(|l| (l.0, format.clone())));
    }
    if let Some(text) = &mut host(vm).node_mut(id).text {
        text.letters.splice(from as usize..to as usize, new);
        text.changed();
    }
    Ok(Value::Undefined)
}

fn line_metrics(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let index = index(vm, args, 0, 0)?;
    let line = read(vm, this, |t| {
        t.layout().lines.get(index).map(|l| [l.x, l.width, l.height(), l.ascent, l.descent, l.leading])
    })?;
    let Some(line) = line else {
        return Err(vm.error("RangeError", 2006, "The supplied index is out of bounds."));
    };
    let args = line.map(|n| Value::Number(n as f64));
    vm.construct(vm.native_class("TextLineMetrics"), &args)
}

/// Looks something up about one line.
fn on_line(
    vm: &mut Vm,
    this: &Value,
    args: &[Value],
    look: impl FnOnce(&TextBox, &layout::Line) -> Value,
) -> Res<Value> {
    let index = int_arg(vm, args, 0, 0)?;
    let found = read(vm, this, |t| {
        let layout = t.layout();
        usize::try_from(index).ok().and_then(|i| layout.lines.get(i)).map(|l| look(t, l))
    })?;
    match found {
        Some(value) => Ok(value),
        None => Err(vm.error("RangeError", 2006, "The supplied index is out of bounds.")),
    }
}

fn set_color(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let color = int_arg(vm, args, 0, 0)? as u32 & 0xFF_FFFF;
    edit(vm, this, |t| {
        t.format = Rc::new(Format { color, ..(*t.format).clone() });
        for letter in &mut t.letters {
            if letter.1.color != color {
                letter.1 = Rc::new(Format { color, ..(*letter.1).clone() });
            }
        }
        t.letters = share(std::mem::take(&mut t.letters));
    })
}

/// Makes neighbours with equal formats use the same one.
fn share(mut letters: Vec<Letter>) -> Vec<Letter> {
    for i in 1..letters.len() {
        if letters[i].1 == letters[i - 1].1 {
            letters[i].1 = letters[i - 1].1.clone();
        }
    }
    letters
}

pub fn register(vm: &mut Vm) {
    let mut builder = vm.define("flash.text", "TextFormat", "Object").init(|vm, this, args| {
        for (name, value) in FIELDS.iter().zip(args) {
            set(vm, this, name, value.clone())?;
        }
        Ok(Value::Undefined)
    });
    for name in FIELDS {
        builder = builder.slot(name, Value::Null, Type::Any);
    }
    for name in ["blockIndent", "bullet", "display", "kerning", "letterSpacing", "tabStops"] {
        builder = builder.slot(name, Value::Null, Type::Any);
    }
    builder.build();
    let mut builder = vm.define("flash.text", "TextLineMetrics", "Object").init(|vm, this, args| {
        for (name, value) in METRICS.iter().zip(args) {
            set(vm, this, name, value.clone())?;
        }
        Ok(Value::Undefined)
    });
    for name in METRICS {
        builder = builder.slot(name, Value::Number(0.0), Type::Number);
    }
    builder.build();
    for (name, values) in [
        ("TextFieldType", &[("DYNAMIC", "dynamic"), ("INPUT", "input")][..]),
        ("TextFieldAutoSize", &[
            ("CENTER", "center"),
            ("LEFT", "left"),
            ("NONE", "none"),
            ("RIGHT", "right"),
        ]),
        ("TextFormatAlign", &[
            ("CENTER", "center"),
            ("END", "end"),
            ("JUSTIFY", "justify"),
            ("LEFT", "left"),
            ("RIGHT", "right"),
            ("START", "start"),
        ]),
        ("TextFormatDisplay", &[("BLOCK", "block"), ("INLINE", "inline")]),
        ("AntiAliasType", &[("ADVANCED", "advanced"), ("NORMAL", "normal")]),
        ("GridFitType", &[("NONE", "none"), ("PIXEL", "pixel"), ("SUBPIXEL", "subpixel")]),
        ("FontStyle", &[
            ("BOLD", "bold"),
            ("BOLD_ITALIC", "boldItalic"),
            ("ITALIC", "italic"),
            ("REGULAR", "regular"),
        ]),
        ("FontType", &[
            ("DEVICE", "device"),
            ("EMBEDDED", "embedded"),
            ("EMBEDDED_CFF", "embeddedCFF"),
        ]),
        ("TextDisplayMode", &[("CRT", "crt"), ("DEFAULT", "default"), ("LCD", "lcd")]),
        ("TextInteractionMode", &[("NORMAL", "normal"), ("SELECTION", "selection")]),
        ("TextColorType", &[("DARK_COLOR", "dark"), ("LIGHT_COLOR", "light")]),
    ] {
        vm.define("flash.text", name, "Object").constants(values).build();
    }
    vm.define("flash.text", "StyleSheet", "EventDispatcher")
        .method("setStyle", nothing)
        .method("getStyle", |vm, _, _| Ok(Value::Object(vm.new_object())))
        .method("parseCSS", nothing)
        .method("clear", nothing)
        .build();
    vm.define("flash.text", "TextSnapshot", "Object").build();
    vm.define("flash.text", "StaticText", "DisplayObject")
        .getter("text", |vm, this, _| {
            let id = this_id(vm, this)?;
            let node = host(vm).node(id);
            let (library, character) = (node.library, node.character);
            let library = host(vm).libraries.get(library).cloned();
            Ok(Value::from(library.map_or(String::new(), |l| l.static_text(character))))
        })
        .build();
    register_font(vm);
    register_field(vm);
}

const METRICS: [&str; 6] = ["x", "width", "height", "ascent", "descent", "leading"];

fn register_font(vm: &mut Vm) {
    vm.define("flash.text", "Font", "Object")
        .slot("fontName", Value::Null, Type::Str)
        .slot("fontStyle", Value::Null, Type::Str)
        .slot("fontType", Value::Null, Type::Str)
        .init(|vm, this, _| {
            let Some(class) = vm.class_of(this) else { return Ok(Value::Undefined) };
            let symbol = crate::stage::symbol_of(vm, class);
            let face = symbol.and_then(|(l, id)| host(vm).libraries[l].clone().face(id));
            if let Some(face) = face {
                describe_font(vm, this, &face)?;
            }
            Ok(Value::Undefined)
        })
        .method("hasGlyphs", |vm, this, args| {
            let text = text_arg(vm, args, 0)?;
            let Some(class) = vm.class_of(this) else { return Ok(false.into()) };
            let symbol = crate::stage::symbol_of(vm, class);
            let face = symbol.and_then(|(l, id)| host(vm).libraries[l].clone().face(id));
            Ok(face.is_some_and(|f| text.chars().all(|c| f.has(c))).into())
        })
        .static_method("enumerateFonts", |vm, _, _| {
            let mut fonts = Vec::new();
            let faces = host(vm).fonts.borrow().clone();
            for face in faces {
                let font = Value::Object(vm.alloc(vm.native_class("Font")));
                describe_font(vm, &font, &face)?;
                fonts.push(font);
            }
            Ok(vm.new_array(fonts))
        })
        .static_method("registerFont", |vm, _, args| {
            let class = vm.class_id(&arg(args, 0));
            let symbol = class.and_then(|c| crate::stage::symbol_of(vm, c));
            let face = symbol.and_then(|(l, id)| host(vm).libraries[l].clone().face(id));
            if let Some(face) = face {
                host(vm).fonts.borrow_mut().push(face);
            }
            Ok(Value::Undefined)
        })
        .build();
}

fn describe_font(vm: &mut Vm, font: &Value, face: &Face) -> Res<()> {
    let style = match (face.bold, face.italic) {
        (true, true) => "boldItalic",
        (true, false) => "bold",
        (false, true) => "italic",
        _ => "regular",
    };
    set(vm, font, "fontName", Value::str(&face.name))?;
    set(vm, font, "fontStyle", Value::str(style))?;
    set(vm, font, "fontType", Value::str("embedded"))?;
    Ok(())
}

fn register_field(vm: &mut Vm) {
    let [multiline, word_wrap, password, selectable, embedded]: [Accessor; 5] = [
        switch!(multiline),
        switch!(word_wrap),
        switch!(password),
        switch!(selectable),
        switch!(embedded),
    ];
    vm.define("flash.text", "TextField", "InteractiveObject")
        .slot("antiAliasType", Value::str("normal"), Type::Str)
        .slot("gridFitType", Value::str("pixel"), Type::Str)
        .slot("sharpness", Value::Number(0.0), Type::Number)
        .slot("thickness", Value::Number(0.0), Type::Number)
        .slot("condenseWhite", Value::Bool(false), Type::Bool)
        .slot("mouseWheelEnabled", Value::Bool(true), Type::Bool)
        .slot("alwaysShowSelection", Value::Bool(false), Type::Bool)
        .slot("useRichTextClipboard", Value::Bool(false), Type::Bool)
        .slot("styleSheet", Value::Null, Type::Any)
        .slot("textInteractionMode", Value::str("normal"), Type::Str)
        .accessor("text", |vm, t, _| Ok(Value::from(read(vm, t, TextBox::text)?)), set_text)
        .accessor(
            "htmlText",
            |vm, t, _| Ok(Value::from(read(vm, t, |t| layout::to_html(&t.letters))?)),
            |vm, t, a| {
                let html = required(vm, a, "htmlText")?;
                edit(vm, t, |t| {
                    t.letters = share(layout::parse_html(&html, &t.format, t.multiline));
                    t.letters.truncate(MAX_LETTERS);
                    if t.letters.last().is_some_and(|l| l.0 == '\r') {
                        t.letters.pop();
                    }
                    (t.scroll, t.scroll_x) = (0, 0.0);
                })
            },
        )
        .accessor("textColor", |vm, t, _| Ok(read(vm, t, |t| t.format.color)?.into()), set_color)
        .accessor("multiline", multiline.0, multiline.1)
        .accessor("wordWrap", word_wrap.0, word_wrap.1)
        .accessor("displayAsPassword", password.0, password.1)
        .accessor("selectable", selectable.0, selectable.1)
        .accessor("embedFonts", embedded.0, embedded.1)
        .accessor(
            "border",
            |vm, t, _| Ok(read(vm, t, |t| t.border.is_some())?.into()),
            |vm, t, a| {
                let on = arg(a, 0).to_bool();
                edit(vm, t, |t| t.border = on.then_some(t.border_color))
            },
        )
        .accessor(
            "borderColor",
            |vm, t, _| Ok(read(vm, t, |t| t.border_color)?.into()),
            |vm, t, a| {
                let color = int_arg(vm, a, 0, 0)? as u32 & 0xFF_FFFF;
                edit(vm, t, |t| {
                    t.border_color = color;
                    t.border = t.border.map(|_| color);
                })
            },
        )
        .accessor(
            "background",
            |vm, t, _| Ok(read(vm, t, |t| t.background.is_some())?.into()),
            |vm, t, a| {
                let on = arg(a, 0).to_bool();
                edit(vm, t, |t| t.background = on.then_some(t.background_color))
            },
        )
        .accessor(
            "backgroundColor",
            |vm, t, _| Ok(read(vm, t, |t| t.background_color)?.into()),
            |vm, t, a| {
                let color = int_arg(vm, a, 0, 0)? as u32 & 0xFF_FFFF;
                edit(vm, t, |t| {
                    t.background_color = color;
                    t.background = t.background.map(|_| color);
                })
            },
        )
        .accessor(
            "type",
            |vm, t, _| Ok(Value::str(if read(vm, t, |t| t.input)? { "input" } else { "dynamic" })),
            |vm, t, a| {
                let input = match &*text_arg(vm, a, 0)? {
                    "input" => true,
                    "dynamic" => false,
                    _ => {
                        let message = "Parameter type must be one of the accepted values.";
                        return Err(vm.error("ArgumentError", 2008, message));
                    }
                };
                edit(vm, t, |t| t.input = input)
            },
        )
        .accessor(
            "autoSize",
            |vm, t, _| Ok(Value::str(read(vm, t, |t| t.auto_size)?.map_or("none", Align::name))),
            |vm, t, a| {
                let mode = match &*text_arg(vm, a, 0)? {
                    "none" => None,
                    name @ ("left" | "right" | "center") => Some(Align::from_name(name)),
                    _ => {
                        let message = "Parameter autoSize must be one of the accepted values.";
                        return Err(vm.error("ArgumentError", 2008, message));
                    }
                };
                edit(vm, t, |t| t.auto_size = mode)
            },
        )
        .accessor(
            "maxChars",
            |vm, t, _| Ok(read(vm, t, |t| t.max_letters)?.into()),
            |vm, t, a| {
                let count = index(vm, a, 0, 0)?;
                edit(vm, t, |t| t.max_letters = count)
            },
        )
        .accessor(
            "restrict",
            |vm, t, _| Ok(read(vm, t, |t| t.restrict.clone())?.map_or(Value::Null, Value::from)),
            |vm, t, a| {
                let rules = match arg(a, 0) {
                    value if value.is_nothing() => None,
                    value => Some(vm.to_str(&value)?.to_string()),
                };
                edit(vm, t, |t| t.restrict = rules)
            },
        )
        .accessor(
            "defaultTextFormat",
            |vm, t, _| {
                let format = read(vm, t, |t| t.format.clone())?;
                write_format(vm, &[format])
            },
            |vm, t, a| {
                if arg(a, 0).is_nothing() {
                    return Err(vm.type_error(2007, "Parameter format must be non-null."));
                }
                let mut format = read(vm, t, |t| (*t.format).clone())?;
                apply_format(vm, &arg(a, 0), &mut format)?;
                edit(vm, t, |t| t.format = Rc::new(format))
            },
        )
        .accessor(
            "scrollV",
            |vm, t, _| Ok((read(vm, t, |t| t.scroll)? + 1).into()),
            |vm, t, a| {
                let line = index(vm, a, 0, 1)?;
                edit(vm, t, |t| t.scroll = line.saturating_sub(1).min(t.max_scroll()))
            },
        )
        .accessor(
            "scrollH",
            |vm, t, _| Ok((read(vm, t, |t| t.scroll_x)? as i32).into()),
            |vm, t, a| {
                let x = number_arg(vm, a, 0, 0.0)? as f32;
                edit(vm, t, |t| {
                    let most = (t.layout().width + GUTTER * 2.0 - t.area[2]).max(0.0);
                    t.scroll_x = x.max(0.0).min(most);
                })
            },
        )
        .getter("maxScrollV", |vm, t, _| Ok((read(vm, t, TextBox::max_scroll)? + 1).into()))
        .getter("maxScrollH", |vm, t, _| {
            let extra = read(vm, t, |t| t.layout().width + GUTTER * 2.0 - t.area[2])?;
            Ok((extra.max(0.0) as i32).into())
        })
        .getter("bottomScrollV", |vm, t, _| {
            Ok(read(vm, t, |t| t.scroll + t.visible_lines())?.into())
        })
        .getter("length", |vm, t, _| Ok(read(vm, t, |t| t.letters.len())?.into()))
        .getter("numLines", |vm, t, _| Ok(read(vm, t, |t| t.layout().lines.len())?.into()))
        .getter("textWidth", |vm, t, _| {
            Ok((read(vm, t, |t| t.layout().width)?.round() as f64).into())
        })
        .getter("textHeight", |vm, t, _| {
            Ok((read(vm, t, |t| if t.letters.is_empty() { 0.0 } else { t.layout().height })?.round()
                as f64)
                .into())
        })
        .getter("caretIndex", |vm, t, _| Ok(read(vm, t, |t| t.selection.1)?.into()))
        .getter("selectionBeginIndex", |vm, t, _| {
            Ok(read(vm, t, |t| t.selection.0.min(t.selection.1))?.into())
        })
        .getter("selectionEndIndex", |vm, t, _| {
            Ok(read(vm, t, |t| t.selection.0.max(t.selection.1))?.into())
        })
        .getter("selectedText", |vm, t, _| {
            let text: String = read(vm, t, |t| {
                let (a, b) = t.selection;
                t.letters[a.min(b).min(t.letters.len())..a.max(b).min(t.letters.len())]
                    .iter()
                    .map(|l| l.0)
                    .collect()
            })?;
            Ok(Value::from(text))
        })
        .method("setSelection", |vm, t, a| {
            let (from, to) = (index(vm, a, 0, 0)?, index(vm, a, 1, 0)?);
            edit(vm, t, |t| {
                let end = t.letters.len();
                t.selection = (from.min(end), to.min(end));
            })
        })
        .method("appendText", |vm, t, a| {
            let new = required(vm, a, "newText")?;
            edit(vm, t, |t| {
                let end = t.letters.len();
                let letters = layout::plain(&new, &t.format);
                t.replace(end, end, letters);
            })
        })
        .method("replaceText", |vm, t, a| {
            let (from, to) = (index(vm, a, 0, 0)?, index(vm, a, 1, 0)?);
            let new = text_arg(vm, a, 2)?;
            edit(vm, t, |t| {
                let format = t.letters.get(from).map_or(&t.format, |l| &l.1).clone();
                t.replace(from, to, layout::plain(&new, &format));
            })
        })
        .method("replaceSelectedText", |vm, t, a| {
            let new = required(vm, a, "value")?;
            edit(vm, t, |t| {
                let (from, to) = (t.selection.0.min(t.selection.1), t.selection.0.max(t.selection.1));
                let letters = layout::plain(&new, &t.format);
                let caret = from + letters.len();
                t.replace(from, to, letters);
                t.selection = (caret, caret);
            })
        })
        .method("setTextFormat", set_text_format)
        .method("getTextFormat", |vm, t, a| {
            let (from, to) = (int_arg(vm, a, 0, -1)?, int_arg(vm, a, 1, -1)?);
            let formats = read(vm, t, |t| {
                let end = t.letters.len();
                let (from, to) = match (from, to) {
                    (-1, _) => (0, end),
                    (from, -1) => (from.max(0) as usize, from.max(0) as usize + 1),
                    (from, to) => (from.max(0) as usize, to.max(0) as usize),
                };
                let range = t.letters.get(from.min(end)..to.clamp(from.min(end), end));
                let mut formats: Vec<_> =
                    range.unwrap_or_default().iter().map(|l| l.1.clone()).collect();
                formats.dedup_by(|a, b| Rc::ptr_eq(a, b));
                if formats.is_empty() {
                    formats.push(t.format.clone());
                }
                formats
            })?;
            write_format(vm, &formats)
        })
        .method("getLineMetrics", line_metrics)
        .method("getLineText", |vm, t, a| {
            on_line(vm, t, a, |t, l| {
                Value::from(t.letters[l.from..l.to].iter().map(|l| l.0).collect::<String>())
            })
        })
        .method("getLineLength", |vm, t, a| on_line(vm, t, a, |_, l| (l.to - l.from).into()))
        .method("getLineOffset", |vm, t, a| on_line(vm, t, a, |_, l| l.from.into()))
        .method("getLineIndexOfChar", |vm, t, a| {
            let at = int_arg(vm, a, 0, 0)?;
            let line = read(vm, t, |t| {
                t.layout().lines.iter().position(|l| at >= l.from as i32 && at < l.to as i32)
            })?;
            Ok(line.map_or(Value::Int(-1), Value::from))
        })
        .method("getFirstCharInParagraph", |vm, t, a| {
            let at = index(vm, a, 0, 0)?;
            let first = read(vm, t, |t| {
                let before = &t.letters[..at.min(t.letters.len())];
                before.iter().rposition(|l| l.0 == '\r').map_or(0, |i| i + 1)
            })?;
            Ok(first.into())
        })
        .method("getParagraphLength", |vm, t, a| {
            let at = index(vm, a, 0, 0)?;
            let length = read(vm, t, |t| {
                let at = at.min(t.letters.len());
                let from = t.letters[..at].iter().rposition(|l| l.0 == '\r').map_or(0, |i| i + 1);
                let to = t.letters[at..].iter().position(|l| l.0 == '\r');
                to.map_or(t.letters.len(), |i| at + i + 1) - from
            })?;
            Ok(length.into())
        })
        .method("getLineIndexAtPoint", |vm, t, a| {
            let y = number_arg(vm, a, 1, 0.0)? as f32;
            let line = read(vm, t, |t| {
                let y = y - t.area[1];
                t.layout().lines.iter().position(|l| y >= l.y && y < l.y + l.height())
            })?;
            Ok(line.map_or(Value::Int(-1), Value::from))
        })
        .method("getCharIndexAtPoint", |vm, t, a| {
            let (x, y) = (number_arg(vm, a, 0, 0.0)? as f32, number_arg(vm, a, 1, 0.0)? as f32);
            let at = read(vm, t, |t| {
                let (x, y) = (x - t.area[0], y - t.area[1]);
                let layout = t.layout();
                let line = layout.lines.iter().find(|l| y >= l.y && y < l.y + l.height())?;
                (line.from..line.to).find(|at| {
                    let i = at - line.from;
                    x >= line.x + line.edges[i] && x < line.x + line.edges[i + 1]
                })
            })?;
            Ok(at.map_or(Value::Int(-1), Value::from))
        })
        .method("getCharBoundaries", |vm, t, a| {
            let at = index(vm, a, 0, 0)?;
            let bounds = read(vm, t, |t| {
                let layout = t.layout();
                let line = layout.lines.iter().find(|l| at >= l.from && at < l.to)?;
                let i = at - line.from;
                let (left, right) = (line.edges[i], line.edges[i + 1]);
                Some([line.x + left, line.y, right - left, line.ascent + line.descent])
            })?;
            Ok(bounds.map_or(Value::Null, |b| make(vm, "Rectangle", &b.map(|n| n as f64))))
        })
        .method("getImageReference", |_, _, _| Ok(Value::Null))
        .static_method("isFontCompatible", |vm, _, args| {
            let name = text_arg(vm, args, 0)?;
            Ok(player(vm).fonts.borrow().iter().any(|f| *f.name == *name).into())
        })
        .build();
}

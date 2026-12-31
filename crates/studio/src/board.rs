//! The drawing editor.

use std::path::Path;

use eframe::egui::{
    Button, Color32, ColorImage, CursorIcon, DragValue, Frame, Key, Modifiers, Painter, PointerButton, Pos2,
    Rect, Response, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2, pos2, vec2,
};
use rp_project::art::{self, Drawing, Figure, Spot, Step};

use crate::theme;

/// How close the pointer has to be to something small, in points on screen.
const REACH: f32 = 7.0;
const MOST_UNDO: usize = 200;

/// The part of the drawing that is visible when a game starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stage {
    pub width: f32,
    pub height: f32,
    pub color: [u8; 3],
}

impl Default for Stage {
    fn default() -> Self {
        Self { width: 550.0, height: 400.0, color: [255; 3] }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Tool {
    #[default]
    Select,
    Points,
    Rectangle,
    Oval,
    Line,
    Pencil,
    Pen,
}

/// Name, key and what it does.
const TOOLS: [(Tool, &str, Key, &str); 7] = [
    (Tool::Select, "Select", Key::V, "Move shapes, or drag a corner to change their size"),
    (Tool::Points, "Points", Key::A, "Drag the points of a shape"),
    (Tool::Rectangle, "Rectangle", Key::R, "Hold Shift for a square"),
    (Tool::Oval, "Oval", Key::O, "Hold Shift for a circle"),
    (Tool::Line, "Line", Key::N, "Draw a straight line"),
    (Tool::Pencil, "Pencil", Key::Y, "Draw by hand. End where you began to close the shape"),
    (Tool::Pen, "Pen", Key::P, "Click for corners and drag for curves. Click the first point to close, or press Enter"),
];

/// Something the pointer is dragging.
enum Drag {
    /// The figures before the drag, and where it started.
    Move { before: Figure, from: Spot },
    /// The corner that stays, and the one that moves.
    Size { before: Figure, fixed: Spot, from: Spot },
    Point { before: Figure, number: usize, from: Spot },
    New { from: Spot },
    Hand { spots: Vec<Spot> },
    /// A corner of the pen's path, which bends while it is dragged.
    Pen,
}

pub struct Board {
    /// The text that `drawing` came from or was turned into.
    known: Option<String>,
    /// What `drawing` was as text when it was last read or handed over.
    written: String,
    drawing: Drawing,
    problem: Option<String>,
    undo: Vec<Drawing>,
    redo: Vec<Drawing>,
    /// What the last change was, if more of the same belongs to it.
    ongoing: Option<&'static str>,
    selected: Option<usize>,
    tool: Tool,
    drag: Option<Drag>,
    /// What is being drawn and not in the drawing yet.
    draft: Option<Figure>,
    has_fill: bool,
    has_line: bool,
    fill: Color32,
    line: Color32,
    /// The line colour was picked, so the stage does not decide it.
    has_own_color: bool,
    width: f32,
    /// The spot in the middle of the view, once it is known.
    middle: Option<Spot>,
    zoom: f32,
    picture: Option<(TextureHandle, View)>,
    is_stale: bool,
}

const DARK_LINE: Color32 = Color32::from_rgb(0x10, 0x18, 0x2B);
const LIGHT_LINE: Color32 = Color32::from_rgb(0xF2, 0xF5, 0xFA);

impl Default for Board {
    fn default() -> Self {
        Self {
            known: None,
            written: String::new(),
            drawing: Drawing::default(),
            problem: None,
            undo: Vec::new(),
            redo: Vec::new(),
            ongoing: None,
            selected: None,
            tool: Tool::default(),
            drag: None,
            draft: None,
            has_fill: true,
            has_line: true,
            fill: Color32::from_rgb(0x5C, 0xE1, 0xA5),
            line: DARK_LINE,
            has_own_color: false,
            width: 2.0,
            middle: None,
            zoom: 1.0,
            picture: None,
            is_stale: true,
        }
    }
}

/// Where the drawing is on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
struct View {
    area: Rect,
    middle: Spot,
    zoom: f32,
}

impl View {
    fn to_screen(self, spot: Spot) -> Pos2 {
        self.area.center() + vec2(spot.0 - self.middle.0, spot.1 - self.middle.1) * self.zoom
    }

    fn to_art(self, at: Pos2) -> Spot {
        let offset = (at - self.area.center()) / self.zoom;
        (self.middle.0 + offset.x, self.middle.1 + offset.y)
    }
}

/// Flash keeps twentieths of a pixel.
fn snap(spot: Spot) -> Spot {
    let round = |n: f32| (n * 20.0).round() / 20.0;
    (round(spot.0), round(spot.1))
}

/// Makes the area between two spots a square.
fn squared(from: Spot, to: Spot) -> Spot {
    let size = (to.0 - from.0).abs().max((to.1 - from.1).abs());
    (from.0 + size.copysign(to.0 - from.0), from.1 + size.copysign(to.1 - from.1))
}

fn corners(b: art::Bounds) -> [Spot; 4] {
    [(b[0], b[1]), (b[2], b[1]), (b[2], b[3]), (b[0], b[3])]
}

/// Moves all spots of `before`, as far as `from` is from `to`.
fn moved(before: &Figure, from: Spot, to: Spot) -> Figure {
    let mut figure = before.clone();
    let (dx, dy) = snap((to.0 - from.0, to.1 - from.1));
    figure.change(|_, (x, y)| (x + dx, y + dy));
    figure
}

/// Scales `before` so that the corner at `from` gets to `to`.
fn resized(before: &Figure, fixed: Spot, from: Spot, to: Spot, keeps_shape: bool) -> Figure {
    let factor = |fixed: f32, from: f32, to: f32| if from == fixed { 1.0 } else { (to - fixed) / (from - fixed) };
    let (mut sx, mut sy) = (factor(fixed.0, from.0, to.0), factor(fixed.1, from.1, to.1));
    if keeps_shape {
        let size = sx.abs().max(sy.abs());
        (sx, sy) = (size.copysign(sx), size.copysign(sy));
    }
    let mut figure = before.clone();
    figure.change(|_, (x, y)| (fixed.0 + (x - fixed.0) * sx, fixed.1 + (y - fixed.1) * sy));
    figure
}

impl Board {
    pub fn is_for(path: &Path) -> bool {
        path.extension().is_some_and(|e| e == art::EXTENSION)
    }

    fn read(&mut self, text: &str) {
        if self.known.as_deref() == Some(text) {
            return;
        }
        match Drawing::read(text) {
            Ok(drawing) => {
                if self.known.is_some() {
                    self.undo.push(std::mem::take(&mut self.drawing));
                }
                self.drawing = drawing;
                self.written = self.drawing.write();
                self.problem = None;
            }
            Err((line, message)) => self.problem = Some(format!("Line {line}: {message}")),
        }
        self.known = Some(text.into());
        self.selected = None;
        self.drag = None;
        self.is_stale = true;
    }

    /// Call this before a change. Changes with the same name in a row are undone
    /// together.
    fn begin(&mut self, name: Option<&'static str>) {
        if name.is_none() || self.ongoing != name {
            self.undo.push(self.drawing.clone());
            if self.undo.len() > MOST_UNDO {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        self.ongoing = name;
        self.is_stale = true;
    }

    fn step_back(&mut self, forward: bool) {
        self.leave_draft(false);
        self.drag = None;
        let (from, to) = if forward { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        if let Some(drawing) = from.pop() {
            to.push(std::mem::replace(&mut self.drawing, drawing));
            self.selected = self.selected.filter(|index| *index < self.drawing.figures.len());
            self.ongoing = None;
            self.is_stale = true;
        }
    }

    /// Ends what the pen was drawing, and keeps it if `keep` is set.
    fn leave_draft(&mut self, keep: bool) {
        let Some(mut figure) = self.draft.take() else { return };
        self.drag = None;
        self.is_stale = true;
        figure.change(|_, spot| snap(spot));
        let is_flat = figure.bounds().is_none_or(|b| b[2] - b[0] < 0.05 && b[3] - b[1] < 0.05);
        if keep && figure.steps.len() > 1 && !is_flat {
            self.begin(None);
            self.drawing.figures.push(figure);
            self.selected = Some(self.drawing.figures.len() - 1);
        }
    }

    /// Gives a new figure the colours that are set.
    fn dressed(&self, mut figure: Figure) -> Figure {
        let needs_line = !self.has_fill || matches!(self.tool, Tool::Line);
        figure.fill = (self.has_fill && self.tool != Tool::Line).then(|| self.fill.to_srgba_unmultiplied());
        figure.line = (self.has_line || needs_line).then(|| (self.width, self.line.to_srgba_unmultiplied()));
        // What is open is a line, unless it has nothing but a fill.
        if matches!(self.tool, Tool::Pencil | Tool::Pen) && !figure.is_closed() && figure.line.is_some() {
            figure.fill = None;
        }
        figure
    }

    fn select(&mut self, index: Option<usize>) {
        self.selected = index;
        self.ongoing = None;
        let Some(figure) = index.and_then(|i| self.drawing.figures.get(i)) else { return };
        let color = |[r, g, b, a]: art::Color| Color32::from_rgba_unmultiplied(r, g, b, a);
        self.has_fill = figure.fill.is_some();
        self.has_line = figure.line.is_some();
        if let Some(fill) = figure.fill {
            self.fill = color(fill);
        }
        if let Some((width, line)) = figure.line {
            (self.width, self.line) = (width, color(line));
            self.has_own_color = true;
        }
    }

    /// Shows the editor. Returns the new text of the file after a change.
    pub fn show(&mut self, ui: &mut Ui, text: &str, stage: Option<Stage>) -> Option<String> {
        self.read(text);
        if let Some(problem) = &self.problem {
            let text = RichText::new(format!("This drawing is damaged. {problem}")).color(theme::BAD);
            ui.centered_and_justified(|ui| ui.label(text));
            return None;
        }
        Frame::NONE.fill(theme::PANEL).inner_margin(6.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            self.bars(ui);
        });
        if let Some(stage) = stage.filter(|_| !self.has_own_color) {
            // A dark line would not show on a dark stage.
            let brightness: u32 = stage.color.iter().map(|part| *part as u32).sum();
            self.line = if brightness < 384 { LIGHT_LINE } else { DARK_LINE };
        }
        let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
        let view = self.navigate(ui, &response, stage);
        self.keys(ui);
        self.point(ui, &response, view);
        self.paint(ui, &painter, view, stage);

        // Files are not worth writing in the middle of a drag.
        if self.drag.is_some() {
            return None;
        }
        let new = self.drawing.write();
        if self.written == new {
            return None;
        }
        self.written.clone_from(&new);
        self.known = Some(new.clone());
        Some(new)
    }

    fn bars(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for (tool, name, key, help) in TOOLS {
                let button = ui.selectable_label(self.tool == tool, name);
                if button.on_hover_text(format!("{help} ({})", key.name())).clicked() {
                    self.leave_draft(true);
                    self.tool = tool;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut changed = ui.checkbox(&mut self.has_fill, "Fill").changed();
            changed |= ui.color_edit_button_srgba(&mut self.fill).changed();
            ui.add_space(8.0);
            changed |= ui.checkbox(&mut self.has_line, "Line").changed();
            if ui.color_edit_button_srgba(&mut self.line).changed() {
                self.has_own_color = true;
                changed = true;
            }
            let width = DragValue::new(&mut self.width).range(0.0..=200.0).speed(0.1).suffix(" px");
            changed |= ui.add(width).on_hover_text("Width of the line").changed();
            if let Some(index) = self.selected.filter(|i| changed && *i < self.drawing.figures.len()) {
                self.begin(Some("colors"));
                let figure = &mut self.drawing.figures[index];
                figure.fill = self.has_fill.then(|| self.fill.to_srgba_unmultiplied());
                figure.line = self.has_line.then(|| (self.width, self.line.to_srgba_unmultiplied()));
            }
            if changed && let Some(draft) = self.draft.take() {
                self.draft = Some(self.dressed(draft));
                self.is_stale = true;
            }
            ui.add_space(8.0);
            let has_selection = self.selected.is_some();
            for (name, help, step) in [("Forward", "Ctrl+Up", 1), ("Backward", "Ctrl+Down", -1)] {
                if ui.add_enabled(has_selection, Button::new(name)).on_hover_text(help).clicked() {
                    self.reorder(step);
                }
            }
            if ui.add_enabled(has_selection, Button::new("Delete")).on_hover_text("Delete").clicked() {
                self.delete();
            }
            ui.add_space(8.0);
            if ui.add_enabled(!self.undo.is_empty(), Button::new("Undo")).on_hover_text("Ctrl+Z").clicked() {
                self.step_back(false);
            }
            if ui.add_enabled(!self.redo.is_empty(), Button::new("Redo")).on_hover_text("Ctrl+Y").clicked() {
                self.step_back(true);
            }
            ui.add_space(8.0);
            let zoom = ui.button(format!("{:.0}%", self.zoom * 100.0));
            if zoom.on_hover_text("Back to 100%. Ctrl and the wheel change this").clicked() {
                self.zoom = 1.0;
            }
        });
    }

    fn delete(&mut self) {
        if let Some(index) = self.selected.take().filter(|i| *i < self.drawing.figures.len()) {
            self.begin(None);
            self.drawing.figures.remove(index);
        }
    }

    fn reorder(&mut self, step: isize) {
        let Some(from) = self.selected else { return };
        let Some(to) = from.checked_add_signed(step).filter(|to| *to < self.drawing.figures.len()) else { return };
        self.begin(None);
        self.drawing.figures.swap(from, to);
        self.selected = Some(to);
    }

    fn keys(&mut self, ui: &Ui) {
        if ui.ctx().text_edit_focused() {
            return;
        }
        let pressed = |modifiers, key| ui.input_mut(|i| i.consume_key(modifiers, key));
        // The ones with more keys first, since the others would take them too.
        if pressed(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || pressed(Modifiers::COMMAND, Key::Y) {
            self.step_back(true);
        } else if pressed(Modifiers::COMMAND, Key::Z) {
            self.step_back(false);
        }
        if pressed(Modifiers::COMMAND, Key::ArrowUp) {
            self.reorder(1);
        } else if pressed(Modifiers::COMMAND, Key::ArrowDown) {
            self.reorder(-1);
        }
        if pressed(Modifiers::COMMAND, Key::D)
            && let Some(figure) = self.selected.and_then(|i| self.drawing.figures.get(i))
        {
            let copy = moved(figure, (0.0, 0.0), (10.0, 10.0));
            self.begin(None);
            self.drawing.figures.push(copy);
            self.selected = Some(self.drawing.figures.len() - 1);
        }
        if pressed(Modifiers::NONE, Key::Delete) || pressed(Modifiers::NONE, Key::Backspace) {
            self.delete();
        }
        if pressed(Modifiers::NONE, Key::Enter) {
            self.leave_draft(true);
        }
        if pressed(Modifiers::NONE, Key::Escape) {
            self.leave_draft(false);
            self.select(None);
        }
        let arrows = [
            (Key::ArrowLeft, (-1.0, 0.0)),
            (Key::ArrowRight, (1.0, 0.0)),
            (Key::ArrowUp, (0.0, -1.0)),
            (Key::ArrowDown, (0.0, 1.0)),
        ];
        for (key, (dx, dy)) in arrows {
            let is_far = pressed(Modifiers::SHIFT, key);
            if (is_far || pressed(Modifiers::NONE, key))
                && let Some(index) = self.selected.filter(|i| *i < self.drawing.figures.len())
            {
                let step = if is_far { 10.0 } else { 1.0 };
                self.begin(Some("arrows"));
                self.drawing.figures[index] = moved(&self.drawing.figures[index], (0.0, 0.0), (dx * step, dy * step));
            }
        }
        for (tool, _, key, _) in TOOLS {
            if pressed(Modifiers::NONE, key) {
                self.leave_draft(true);
                self.tool = tool;
            }
        }
    }

    /// Scrolls and zooms.
    fn navigate(&mut self, ui: &Ui, response: &Response, stage: Option<Stage>) -> View {
        let area = response.rect;
        let middle = *self.middle.get_or_insert_with(|| {
            let Some(stage) = stage else {
                self.zoom = 2.0;
                return (0.0, 0.0);
            };
            let fits = (area.width() / (stage.width + 40.0)).min(area.height() / (stage.height + 40.0));
            self.zoom = fits.clamp(0.1, 1.0);
            (stage.width / 2.0, stage.height / 2.0)
        });
        let mut view = View { area, middle, zoom: self.zoom };
        if let Some(pointer) = response.hover_pos() {
            let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta(), i.zoom_delta()));
            if zoom != 1.0 {
                // What is under the pointer stays there.
                let under = view.to_art(pointer);
                view.zoom = (view.zoom * zoom).clamp(0.05, 64.0);
                let now = view.to_art(pointer);
                view.middle = (view.middle.0 + under.0 - now.0, view.middle.1 + under.1 - now.1);
            } else if scroll != Vec2::ZERO {
                view.middle = (view.middle.0 - scroll.x / view.zoom, view.middle.1 - scroll.y / view.zoom);
            }
        }
        if response.dragged_by(PointerButton::Middle) || response.dragged_by(PointerButton::Secondary) {
            let delta = response.drag_delta() / view.zoom;
            view.middle = (view.middle.0 - delta.x, view.middle.1 - delta.y);
        }
        (self.middle, self.zoom) = (Some(view.middle), view.zoom);
        view
    }

    /// The number of the corner or point of the selected figure at a place.
    fn handle_at(&self, at: Pos2, view: View) -> Option<usize> {
        let figure = self.selected.and_then(|i| self.drawing.figures.get(i))?;
        let spots = match self.tool {
            Tool::Select => corners(figure.bounds()?).to_vec(),
            Tool::Points => figure.spots(),
            _ => return None,
        };
        spots.iter().rposition(|spot| view.to_screen(*spot).distance(at) <= REACH)
    }

    /// Follows the pointer.
    fn point(&mut self, ui: &Ui, response: &Response, view: View) {
        let slack = REACH / 2.0 / view.zoom;
        if let Some(at) = response.hover_pos() {
            let icon = match self.tool {
                Tool::Select | Tool::Points if self.handle_at(at, view).is_some() => CursorIcon::Crosshair,
                Tool::Select if self.drawing.figure_at(view.to_art(at), slack).is_some() => CursorIcon::Move,
                Tool::Select | Tool::Points => CursorIcon::Default,
                _ => CursorIcon::Crosshair,
            };
            ui.ctx().set_cursor_icon(icon);
        }
        let Some(at) = response.interact_pointer_pos().or(response.hover_pos()) else { return };
        let spot = view.to_art(at);
        let (is_pressed, is_down, shift) =
            ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.modifiers.shift));
        if is_pressed && response.hovered() {
            self.press(at, view, slack);
        } else if self.drag.is_some() && is_down {
            self.pull(spot, shift);
        }
        if self.drag.is_some() && !is_down {
            self.release();
        }
    }

    fn press(&mut self, at: Pos2, view: View, slack: f32) {
        let spot = snap(view.to_art(at));
        match self.tool {
            Tool::Select | Tool::Points => {
                let handle = self.handle_at(at, view);
                let figure = self.selected.and_then(|i| self.drawing.figures.get(i)).cloned();
                if let (Some(number), Some(before)) = (handle, figure) {
                    self.drag = if self.tool == Tool::Points {
                        let from = before.spots()[number];
                        Some(Drag::Point { before, number, from })
                    } else {
                        before.bounds().map(corners).map(|c| Drag::Size { before, fixed: c[(number + 2) % 4], from: c[number] })
                    };
                } else {
                    self.select(self.drawing.figure_at(view.to_art(at), slack));
                    let figure = self.selected.and_then(|i| self.drawing.figures.get(i)).cloned();
                    self.drag = figure.filter(|_| self.tool == Tool::Select).map(|before| Drag::Move { before, from: spot });
                }
                // The first change of a drag makes a new step to undo.
                self.ongoing = None;
            }
            Tool::Rectangle | Tool::Oval | Tool::Line => self.drag = Some(Drag::New { from: spot }),
            Tool::Pencil => self.drag = Some(Drag::Hand { spots: vec![spot] }),
            Tool::Pen => {
                let mut figure = self.draft.take().unwrap_or_default();
                let first = figure.spots().first().copied();
                match first {
                    None => figure.steps.push(Step::Move(spot)),
                    Some(first) if figure.steps.len() > 1 && view.to_screen(first).distance(at) <= REACH => {
                        figure.steps.extend([Step::Line(first), Step::Close]);
                        self.draft = Some(self.dressed(figure));
                        self.leave_draft(true);
                        return;
                    }
                    // The second click of a double click is on the same spot.
                    Some(_) if figure.spots().last() == Some(&spot) => {}
                    Some(_) => figure.steps.push(Step::Line(spot)),
                }
                self.draft = Some(self.dressed(figure));
                self.drag = Some(Drag::Pen);
                self.is_stale = true;
            }
        }
    }

    fn pull(&mut self, spot: Spot, shift: bool) {
        let Some(mut drag) = self.drag.take() else { return };
        let spot = snap(spot);
        let new = match &mut drag {
            Drag::Move { before, from } => Some(moved(before, *from, spot)),
            Drag::Size { before, fixed, from } => Some(resized(before, *fixed, *from, spot, shift)),
            Drag::Point { before, number, from } => {
                let mut figure = before.clone();
                // A closed shape has its first spot twice.
                let is_same = |other: Spot| before.is_closed() && other == *from;
                figure.change(|n, old| if n == *number || is_same(old) { spot } else { old });
                Some(figure)
            }
            Drag::New { from } => {
                let to = if shift { squared(*from, spot) } else { spot };
                let figure = match self.tool {
                    Tool::Rectangle => Figure::rectangle(*from, to),
                    Tool::Oval => Figure::oval(*from, to),
                    _ => Figure { steps: vec![Step::Move(*from), Step::Line(spot)], ..Figure::default() },
                };
                self.draft = Some(self.dressed(figure));
                None
            }
            Drag::Hand { spots } => {
                if spots.last().is_none_or(|last| art::distance(*last, spot) > 0.5 / self.zoom) {
                    spots.push(spot);
                }
                let figure = Figure::freehand(spots, 1.2 / self.zoom, REACH * 1.5 / self.zoom);
                self.draft = Some(self.dressed(figure));
                None
            }
            Drag::Pen => {
                // The last edge bends away from the pointer, as in other programs.
                if let Some(figure) = &mut self.draft
                    && let Some(last) = figure.steps.last_mut()
                    && let Step::Line(to) | Step::Curve(_, to) = *last
                    && art::distance(to, spot) > REACH / self.zoom
                {
                    *last = Step::Curve((2.0 * to.0 - spot.0, 2.0 * to.1 - spot.1), to);
                }
                None
            }
        };
        self.is_stale = true;
        if let (Some(figure), Some(index)) = (new, self.selected)
            && self.drawing.figures.get(index).is_some_and(|old| *old != figure)
        {
            self.begin(Some("drag"));
            self.drawing.figures[index] = figure;
        }
        self.drag = Some(drag);
    }

    fn release(&mut self) {
        self.ongoing = None;
        match self.drag.take() {
            Some(Drag::New { .. } | Drag::Hand { .. }) => self.leave_draft(true),
            Some(Drag::Pen) | None => {}
            Some(_) => {
                // Changing the size can put spots between twentieths.
                if let Some(figure) = self.selected.and_then(|i| self.drawing.figures.get_mut(i)) {
                    figure.change(|_, spot| snap(spot));
                }
            }
        }
        self.is_stale = true;
    }

    fn paint(&mut self, ui: &Ui, painter: &Painter, view: View, stage: Option<Stage>) {
        let area = view.area;
        painter.rect_filled(area, 0.0, theme::DESK);
        match stage {
            Some(stage) => {
                let [r, g, b] = stage.color;
                let rect = Rect::from_two_pos(view.to_screen((0.0, 0.0)), view.to_screen((stage.width, stage.height)));
                painter.rect_filled(rect, 0.0, Color32::from_rgb(r, g, b));
            }
            None => {
                // Symbols can end up on any colour, so theirs is a middle grey.
                painter.rect_filled(area, 0.0, Color32::from_gray(0x8C));
                let middle = view.to_screen((0.0, 0.0));
                let stroke = Stroke::new(1.0, Color32::from_gray(0x60));
                painter.line_segment([pos2(area.left(), middle.y), pos2(area.right(), middle.y)], stroke);
                painter.line_segment([pos2(middle.x, area.top()), pos2(middle.x, area.bottom())], stroke);
            }
        }
        self.repaint(ui, view);
        if let Some((picture, _)) = &self.picture {
            let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            painter.image(picture.id(), area, all, Color32::WHITE);
        }
        if let Some(stage) = stage {
            let rect = Rect::from_two_pos(view.to_screen((0.0, 0.0)), view.to_screen((stage.width, stage.height)));
            painter.rect_stroke(rect, 0.0, Stroke::new(1.0, theme::QUIET), StrokeKind::Outside);
        }

        let outline = Stroke::new(1.0, theme::ACCENT);
        let handle = |at: Pos2| {
            let rect = Rect::from_center_size(at, Vec2::splat(7.0));
            painter.rect(rect, 0.0, Color32::WHITE, outline, StrokeKind::Middle);
        };
        if let Some(draft) = self.draft.as_ref().filter(|_| self.tool == Tool::Pen) {
            draft.spots().into_iter().for_each(|spot| handle(view.to_screen(spot)));
        }
        let Some(figure) = self.selected.and_then(|i| self.drawing.figures.get(i)) else { return };
        if self.tool == Tool::Points {
            figure.spots().into_iter().for_each(|spot| handle(view.to_screen(spot)));
        } else if self.tool == Tool::Select
            && let Some(bounds) = figure.bounds()
        {
            let corners = corners(bounds).map(|spot| view.to_screen(spot));
            painter.rect_stroke(Rect::from_two_pos(corners[0], corners[2]), 0.0, outline, StrokeKind::Middle);
            corners.into_iter().for_each(handle);
        }
    }

    /// Lets the player paint the drawing if it looks different now.
    fn repaint(&mut self, ui: &Ui, view: View) {
        if !self.is_stale && self.picture.as_ref().is_some_and(|(_, known)| *known == view) {
            return;
        }
        let dots = ui.ctx().pixels_per_point();
        let size = (view.area.size() * dots).round().clamp(Vec2::splat(1.0), Vec2::splat(8000.0));
        let (width, height) = (size.x as usize, size.y as usize);
        let origin = (view.to_screen((0.0, 0.0)) - view.area.min) * dots;
        let shape = match &self.draft {
            Some(draft) => {
                let mut all = self.drawing.clone();
                all.figures.push(draft.clone());
                all.shape()
            }
            None => self.drawing.shape(),
        };
        let pixels = rp_flash::paint_shape(&shape, width as u32, height as u32, view.zoom * dots, (origin.x, origin.y));
        let Some(pixels) = pixels else { return };
        let image = ColorImage::from_rgba_premultiplied([width, height], &pixels);
        match &mut self.picture {
            Some((picture, known)) => {
                picture.set(image, TextureOptions::NEAREST);
                *known = view;
            }
            None => self.picture = Some((ui.ctx().load_texture("drawing", image, TextureOptions::NEAREST), view)),
        }
        self.is_stale = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> View {
        View { area: Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0)), middle: (0.0, 0.0), zoom: 2.0 }
    }

    /// Drags the pointer from one spot of the drawing to another.
    fn drag(board: &mut Board, from: Spot, to: Spot) {
        board.press(view().to_screen(from), view(), 1.0);
        board.pull(to, false);
        board.release();
    }

    #[test]
    fn shapes_can_be_drawn_and_moved() {
        let mut board = Board { tool: Tool::Rectangle, ..Board::default() };
        drag(&mut board, (0.0, 0.0), (20.0, 10.0));
        assert_eq!(board.drawing.figures[0].bounds(), Some([0.0, 0.0, 20.0, 10.0]));
        board.tool = Tool::Select;
        drag(&mut board, (10.0, 5.0), (12.0, 5.0));
        assert_eq!(board.drawing.figures[0].bounds(), Some([2.0, 0.0, 22.0, 10.0]));
        // The corner on the bottom right.
        drag(&mut board, (22.0, 10.0), (42.0, 20.0));
        assert_eq!(board.drawing.figures[0].bounds(), Some([2.0, 0.0, 42.0, 20.0]));
        board.tool = Tool::Points;
        drag(&mut board, (42.0, 0.0), (50.0, -5.0));
        assert_eq!(board.drawing.figures[0].bounds(), Some([2.0, -5.0, 50.0, 20.0]));
        for _ in 0..4 {
            board.step_back(false);
        }
        assert!(board.drawing.figures.is_empty() && board.undo.is_empty());
        (0..4).for_each(|_| board.step_back(true));
        assert_eq!(board.drawing.figures[0].bounds(), Some([2.0, -5.0, 50.0, 20.0]));
    }

    #[test]
    fn a_click_draws_nothing() {
        for (tool, ..) in TOOLS {
            let mut board = Board { tool, ..Board::default() };
            drag(&mut board, (3.0, 3.0), (3.0, 3.0));
            board.leave_draft(true);
            assert!(board.drawing.figures.is_empty(), "{tool:?}");
        }
    }

    #[test]
    fn the_pen_closes_shapes() {
        let mut board = Board { tool: Tool::Pen, ..Board::default() };
        drag(&mut board, (0.0, 0.0), (0.0, 0.0));
        drag(&mut board, (30.0, 0.0), (30.0, 10.0));
        assert!(board.draft.as_ref().is_some_and(|d| d.fill.is_none()), "an open path is a line");
        drag(&mut board, (30.0, 30.0), (30.0, 30.0));
        drag(&mut board, (0.0, 0.0), (0.0, 0.0));
        let figure = &board.drawing.figures[0];
        assert!(figure.is_closed() && figure.fill.is_some() && board.draft.is_none());
        assert_eq!(figure.steps[1], Step::Curve((30.0, -10.0), (30.0, 0.0)));
    }

    #[test]
    fn views_go_both_ways() {
        assert_eq!(view().to_screen((10.0, -5.0)), pos2(120.0, 40.0));
        assert_eq!(view().to_art(pos2(120.0, 40.0)), (10.0, -5.0));
        assert_eq!(squared((0.0, 0.0), (-3.0, 2.0)), (-3.0, 3.0));
    }
}

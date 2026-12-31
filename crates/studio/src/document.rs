//! An open source file.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::text::{CCursor, CCursorRange, LayoutJob};
use eframe::egui::{self, Align, Color32, FontId, Frame, Margin, Rect, TextBuffer, TextEdit, TextStyle, pos2, vec2};

use crate::board::{Board, Stage};
use crate::{code, theme};

/// Files save themselves this long after the last change.
pub const PAUSE: Duration = Duration::from_millis(700);
const BIGGEST: u64 = 8 << 20;

pub struct Document {
    pub path: PathBuf,
    text: String,
    /// Set while there are changes to save.
    changed: Option<Instant>,
    /// When the file last changed, as far as we know.
    stamp: Option<SystemTime>,
    /// Another program changed the file while there were changes here.
    pub has_conflict: bool,
    /// Line and column to show next.
    target: Option<(usize, usize)>,
    colors: Option<(String, LayoutJob)>,
    /// Set for drawings, whose text is not shown.
    board: Option<Board>,
}

fn stamp(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn read(path: &Path) -> Result<String, String> {
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > BIGGEST {
        return Err("this file is too large".into());
    }
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    // Anything else would come back damaged when it is saved.
    String::from_utf8(bytes).map_err(|_| "this file is not UTF-8 text".into())
}

impl Document {
    pub fn open(path: &Path) -> Result<Self, String> {
        let text = read(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        Ok(Self {
            path: path.into(),
            text,
            changed: None,
            stamp: stamp(path),
            has_conflict: false,
            target: None,
            colors: None,
            board: Board::is_for(path).then(Board::default),
        })
    }

    pub fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: String) {
        self.text = text;
        self.changed = Some(Instant::now());
    }

    pub fn is_drawing(&self) -> bool {
        self.board.is_some()
    }

    /// Shows the drawing. `stage` is what it is part of, if it is not a symbol.
    pub fn show_drawing(&mut self, ui: &mut egui::Ui, stage: Option<Stage>) {
        let Some(board) = &mut self.board else { return };
        if let Some(text) = board.show(ui, &self.text, stage) {
            self.set_text(text);
        }
    }

    pub fn is_changed(&self) -> bool {
        self.changed.is_some()
    }

    pub fn go_to(&mut self, line: usize, column: usize) {
        self.target = Some((line, column));
    }

    /// Saves changes, once nothing was typed for a moment unless `now` is set.
    /// Returns true if it did.
    pub fn save(&mut self, now: bool) -> Result<bool, String> {
        let Some(changed) = self.changed else { return Ok(false) };
        if self.has_conflict || (!now && changed.elapsed() < PAUSE) {
            return Ok(false);
        }
        if stamp(&self.path) != self.stamp {
            self.has_conflict = true;
            return Ok(false);
        }
        self.write()?;
        Ok(true)
    }

    fn write(&mut self) -> Result<(), String> {
        // Wait before the next attempt if this one fails.
        self.changed = Some(Instant::now());
        rp_project::save(&self.path, self.text.as_bytes())
            .map_err(|e| format!("Cannot save {}: {e}", self.path.display()))?;
        self.changed = None;
        self.has_conflict = false;
        self.stamp = stamp(&self.path);
        Ok(())
    }

    pub fn keep_mine(&mut self) -> Result<(), String> {
        self.write()
    }

    pub fn take_theirs(&mut self) -> Result<(), String> {
        let new = Self::open(&self.path)?;
        // Keep the tool, the colours and what can be undone.
        *self = Self { board: self.board.take(), ..new };
        Ok(())
    }

    /// Picks up what another program wrote. Returns true if there was anything.
    pub fn refresh(&mut self) -> bool {
        if self.changed.is_some() || stamp(&self.path) == self.stamp {
            return false;
        }
        self.take_theirs().is_ok()
    }

    /// Shows the editor. `marks` has the lines with mistakes, from 1.
    pub fn show(&mut self, ui: &mut egui::Ui, marks: &[(usize, &str)]) {
        let font = TextStyle::Monospace.resolve(ui.style());
        let digits = self.text.lines().count().max(100).ilog10() as f32 + 1.0;
        let gutter = digits * font.size * 0.62 + 28.0;
        let id = egui::Id::unique(&self.path);
        let size = ui.available_size();
        egui::ScrollArea::both().id_salt(id).auto_shrink(false).show(ui, |ui| {
            self.show_text(ui, id, size, gutter, &font, marks);
        });
    }

    fn show_text(
        &mut self,
        ui: &mut egui::Ui,
        id: egui::Id,
        size: egui::Vec2,
        gutter: f32,
        font: &FontId,
        marks: &[(usize, &str)],
    ) {
        let colors = &mut self.colors;
        let mut layouter = |ui: &egui::Ui, text: &dyn TextBuffer, _: f32| {
            let text = text.as_str();
            if colors.as_ref().is_none_or(|(known, _)| known != text) {
                *colors = Some((text.into(), code::colored(text, font)));
            }
            let job = colors.as_ref().map(|(_, job)| job.clone()).unwrap_or_default();
            ui.fonts_mut(|fonts| fonts.layout_job(job))
        };
        let margin = Margin { left: gutter.min(120.0) as i8, right: 16, top: 8, bottom: 8 };
        let output = TextEdit::multiline(&mut self.text)
            .id(id)
            .font(TextStyle::Monospace)
            .lock_focus(true)
            .frame(Frame::NONE.inner_margin(margin))
            .desired_width(f32::INFINITY)
            .min_size(size)
            .layouter(&mut layouter)
            .show(ui);
        let response = output.response.response.clone();
        let mut state = output.state;
        if response.changed() {
            self.changed = Some(Instant::now());
            let typed = ui.input(|input| {
                input.events.iter().any(|event| match event {
                    egui::Event::Text(text) => text == "}",
                    egui::Event::Key { key, pressed, .. } => {
                        *pressed && matches!(key, egui::Key::Enter | egui::Key::Tab)
                    }
                    _ => false,
                })
            });
            let cursor = output.cursor_range.filter(|range| range.is_empty()).map(|range| range.primary.index.0);
            if typed
                && let Some(cursor) = cursor
                && let Some(moved) = code::after_typing(&mut self.text, cursor)
            {
                state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(moved))));
                state.clone().store(ui.ctx(), id);
                ui.ctx().request_repaint();
            }
        }

        let rows = &output.galley.rows;
        let place = |line: usize| {
            let row = rows.get(line.checked_sub(1)?)?;
            let top = output.galley_pos.y + row.pos.y;
            Some(Rect::from_min_size(pos2(response.rect.left(), top), vec2(response.rect.width(), row.row.size.y)))
        };
        if let Some((line, column)) = self.target.take() {
            let before: usize = self.text.split_inclusive('\n').take(line.saturating_sub(1)).map(|l| l.chars().count()).sum();
            let length = self.text.lines().nth(line.saturating_sub(1)).map_or(0, |l| l.chars().count());
            let cursor = CCursor::new(before + column.saturating_sub(1).min(length));
            state.cursor.set_char_range(Some(CCursorRange::one(cursor)));
            state.store(ui.ctx(), id);
            ui.ctx().memory_mut(|memory| memory.request_focus(id));
            if let Some(rect) = place(line) {
                ui.scroll_to_rect(rect, Some(Align::Center));
            }
        }

        let painter = ui.painter();
        let visible = ui.clip_rect();
        let pointer = response.hover_pos();
        let mut hovered = None;
        for (line, message) in marks {
            let Some(rect) = place(*line).filter(|rect| rect.intersects(visible)) else { continue };
            painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(0xF0, 0x74, 0x6A, 38));
            if pointer.is_some_and(|p| rect.contains(p)) {
                hovered = Some(*message);
            }
        }
        for line in 1..=rows.len() {
            let Some(rect) = place(line).filter(|rect| rect.intersects(visible)) else { continue };
            let is_marked = marks.iter().any(|(marked, _)| *marked == line);
            let color = if is_marked { theme::BAD } else { theme::QUIET };
            let at = pos2(response.rect.left() + margin.left as f32 - 16.0, rect.top());
            painter.text(at, egui::Align2::RIGHT_TOP, line.to_string(), font.clone(), color);
        }
        if let Some(message) = hovered {
            response.on_hover_text(message);
        }
    }
}

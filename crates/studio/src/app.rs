//! The window: files on the left, code in the middle, messages below.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{
    self, Align, Button, CentralPanel, Context, Frame, Key, Layout, Modifiers, Panel, RichText, ScrollArea, TextEdit,
    TextStyle, TextWrapMode, Ui, ViewportCommand,
};
use rp_project::{EXTENSION, Failure, Game, Problem, Project, Template};

use crate::board::Stage;
use crate::document::{Document, PAUSE};
use crate::player::Player;
use crate::{recent, theme};

/// Lines of output to keep.
const MOST_LINES: usize = 5000;

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Problems,
    Output,
}

/// A place in the source.
type Place = (PathBuf, usize, usize);

struct Line {
    text: String,
    place: Option<Place>,
    is_error: bool,
}

/// A build going on in the background.
struct Building {
    result: Receiver<Result<Game, Failure>>,
    /// Start the game when it is ready.
    plays: bool,
}

/// What the start page has been filled in with.
struct Start {
    name: String,
    template: Template,
    recent: Vec<PathBuf>,
}

pub struct Studio {
    project: Option<Project>,
    sources: Vec<PathBuf>,
    /// Pictures, sounds and the like.
    assets: Vec<PathBuf>,
    drawings: Vec<PathBuf>,
    documents: Vec<Document>,
    current: usize,
    /// The folder that names in messages from the player start at.
    root: PathBuf,
    problems: Vec<(Problem, PathBuf)>,
    /// A reason other than the code why the game cannot be made.
    obstacle: Option<String>,
    output: Vec<Line>,
    tab: Tab,
    building: Option<Building>,
    /// Something changed since the build that is going on started.
    is_outdated: bool,
    player: Option<Player>,
    /// Something went wrong that the user should know about.
    notice: Option<String>,
    /// The name of a class being added.
    new_class: Option<String>,
    /// The name of a drawing being added.
    new_drawing: Option<String>,
    /// Size and colour of the stage, from the last build.
    stage: Stage,
    start: Start,
    title: String,
    had_focus: bool,
}

/// Finds the `(File.as:12)` at the end of a line.
fn place_in(line: &str, root: &Path) -> Option<Place> {
    let (file, line) = line.strip_suffix(')')?.rsplit_once('(')?.1.rsplit_once(':')?;
    let path = root.join(file);
    (file.ends_with(".as") && path.is_file()).then_some((path, line.parse().ok()?, 1))
}

/// A field for the name of something new. Returns the name once it is there, or
/// nothing in it if it is not wanted anymore.
fn name_field(ui: &mut Ui, name: &mut String, hint: &str) -> Option<String> {
    let field = ui.add(TextEdit::singleline(name).hint_text(hint));
    if !field.lost_focus() {
        field.request_focus();
        return None;
    }
    let is_wanted = ui.input(|i| i.key_pressed(Key::Enter));
    Some(if is_wanted { name.trim().to_string() } else { String::new() })
}

impl Studio {
    pub fn new(path: Option<PathBuf>) -> Self {
        let mut studio = Self {
            project: None,
            sources: Vec::new(),
            assets: Vec::new(),
            drawings: Vec::new(),
            documents: Vec::new(),
            current: 0,
            root: PathBuf::new(),
            problems: Vec::new(),
            obstacle: None,
            output: Vec::new(),
            tab: Tab::Problems,
            building: None,
            is_outdated: false,
            player: None,
            notice: None,
            new_class: None,
            new_drawing: None,
            stage: Stage::default(),
            start: Start { name: "My game".into(), template: Template::Empty, recent: recent::list() },
            title: String::new(),
            had_focus: true,
        };
        if let Some(path) = path {
            studio.open_project(&path);
        }
        studio
    }

    // ----- Projects and files -----

    fn open_project(&mut self, path: &Path) {
        if !self.close_project() {
            return;
        }
        match Project::open(path) {
            Ok(project) => {
                recent::add(&std::path::absolute(path).unwrap_or_else(|_| path.into()));
                self.sources = project.sources();
                self.assets = project.assets();
                self.drawings = project.drawings();
                let main = project.main.clone();
                self.project = Some(project);
                self.show_file(&main, None);
                self.is_outdated = true;
            }
            Err(error) => self.notice = Some(format!("Cannot open {}: {error}", path.display())),
        }
    }

    /// False if changes could not be saved, in which case it stays open.
    fn close_project(&mut self) -> bool {
        if !self.save(true) {
            return false;
        }
        self.player = None;
        self.building = None;
        self.project = None;
        self.documents.clear();
        self.sources.clear();
        self.assets.clear();
        self.drawings.clear();
        self.new_drawing = None;
        self.stage = Stage::default();
        self.problems.clear();
        self.output.clear();
        self.obstacle = None;
        self.new_class = None;
        self.start.recent = recent::list();
        true
    }

    fn show_file(&mut self, path: &Path, place: Option<(usize, usize)>) {
        let known = self.documents.iter().position(|d| d.path == path);
        let index = match known {
            Some(index) => index,
            None => match Document::open(path) {
                Ok(document) => {
                    self.documents.push(document);
                    self.documents.len() - 1
                }
                Err(error) => {
                    self.notice = Some(error);
                    return;
                }
            },
        };
        self.current = index;
        if let Some((line, column)) = place {
            self.documents[index].go_to(line, column);
        }
    }

    /// Saves what has changed. Returns true if nothing is left to save.
    fn save(&mut self, now: bool) -> bool {
        for document in &mut self.documents {
            match document.save(now) {
                Ok(saved) => self.is_outdated |= saved,
                Err(error) => self.notice = Some(error),
            }
        }
        !self.documents.iter().any(Document::is_changed)
    }

    fn add_assets(&mut self, paths: &[PathBuf]) {
        let Some(project) = &self.project else { return };
        for path in paths {
            if let Err(error) = project.add_asset(path) {
                self.notice = Some(format!("Cannot add {}: {error}", path.display()));
            }
        }
        if !paths.is_empty() {
            self.assets = project.assets();
        }
    }

    /// Gives the class in the open file a name for a picture or sound.
    fn use_asset(&mut self, asset: &Path) {
        let Some(document) = self.documents.get_mut(self.current).filter(|d| !d.is_drawing()) else {
            self.notice = Some("Open the class that should use this file first.".into());
            return;
        };
        match rp_project::use_asset(document.text(), &document.path, asset) {
            Some((text, line)) => {
                if text != document.text() {
                    document.set_text(text);
                }
                document.go_to(line, usize::MAX);
            }
            None => self.notice = Some(format!("There is no class in {} to use this file in.", document.name())),
        }
    }

    fn name_of(&self, path: &Path) -> String {
        let folder = self.project.as_ref().map(|p| p.folder.as_path()).unwrap_or(Path::new(""));
        path.strip_prefix(folder).unwrap_or(path).display().to_string()
    }

    // ----- Building and playing -----

    fn build(&mut self, plays: bool, context: &Context) {
        let Some(project) = &self.project else { return };
        let (sender, result) = channel();
        let (main, context) = (project.main.clone(), context.clone());
        std::thread::spawn(move || {
            // Nobody listens anymore if the project was closed.
            let _ = sender.send(rp_project::build(&main));
            context.request_repaint();
        });
        self.building = Some(Building { result, plays });
        self.is_outdated = false;
    }

    fn play(&mut self, context: &Context) {
        self.player = None;
        if self.save(true) {
            self.build(true, context);
        }
    }

    fn finish_build(&mut self, context: &Context) {
        let Some(building) = &self.building else { return };
        let result = match building.result.try_recv() {
            Ok(result) => result,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(_) => Err(Failure::Other("The compiler stopped working. Please report this.".into())),
        };
        let plays = building.plays;
        self.building = None;
        self.problems.clear();
        self.obstacle = None;
        match result {
            Ok(game) => {
                self.root = game.root;
                self.stage = Stage { width: game.width as f32, height: game.height as f32, color: game.background };
                if plays {
                    self.start_game(&game.swf, context);
                }
            }
            Err(failure) => {
                if plays {
                    self.tab = Tab::Problems;
                }
                match failure {
                    Failure::Code { root, problems } => {
                        let with_path = |problem: Problem| {
                            let file = root.join(&problem.file);
                            (problem, file)
                        };
                        self.problems = problems.into_iter().map(with_path).collect();
                        if plays && let Some((problem, file)) = self.problems.first() {
                            let place = (problem.line, problem.column);
                            self.show_file(&file.clone(), Some(place));
                        }
                    }
                    Failure::Other(message) => self.obstacle = Some(message),
                }
            }
        }
    }

    fn start_game(&mut self, swf: &[u8], context: &Context) {
        let Some(project) = &self.project else { return };
        let path = project.output();
        let folder = path.parent().unwrap_or(&project.folder);
        if let Err(error) = std::fs::create_dir_all(folder).and_then(|()| rp_project::save(&path, swf)) {
            self.notice = Some(format!("Cannot save {}: {error}", path.display()));
            return;
        }
        self.output.clear();
        self.tab = Tab::Output;
        match Player::start(&path, context) {
            Ok(player) => self.player = Some(player),
            Err(error) => self.notice = Some(error),
        }
    }

    fn read_output(&mut self) {
        let Some(player) = &self.player else { return };
        let (lines, has_ended) = player.lines();
        for text in lines {
            let is_error = text.starts_with("Script error:") || text.starts_with("Error:");
            let goes_on = text.starts_with("    at ") && self.output.last().is_some_and(|l| l.is_error);
            let place = place_in(&text, &self.root).filter(|_| goes_on);
            self.output.push(Line { text, place, is_error: is_error || goes_on });
        }
        let extra = self.output.len().saturating_sub(MOST_LINES);
        self.output.drain(..extra);
        if has_ended {
            self.player = None;
        }
    }

    /// Everything that happens without being asked for.
    fn update(&mut self, context: &Context) {
        self.save(false);
        if self.documents.iter().any(|d| d.is_changed() && !d.has_conflict) {
            context.request_repaint_after(PAUSE);
        }
        let has_focus = context.input(|i| i.focused);
        if has_focus && !self.had_focus {
            for document in &mut self.documents {
                self.is_outdated |= document.refresh();
            }
            if let Some(project) = &self.project {
                self.sources = project.sources();
                self.assets = project.assets();
                self.drawings = project.drawings();
                // A picture may look different now.
                self.is_outdated |= !self.assets.is_empty();
            }
        }
        self.had_focus = has_focus;
        let dropped = context.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect::<Vec<_>>());
        if self.project.is_some() {
            self.add_assets(&dropped);
        }
        self.finish_build(context);
        if self.is_outdated && self.building.is_none() {
            self.build(false, context);
        }
        self.read_output();

        let title = match &self.project {
            Some(project) => format!("{} - RustPlayer Studio", project.name),
            None => "RustPlayer Studio".into(),
        };
        if title != self.title {
            context.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        if context.input(|i| i.viewport().close_requested()) && !self.save(true) {
            context.send_viewport_cmd(ViewportCommand::CancelClose);
            self.notice.get_or_insert("Some changes are not saved yet.".into());
        }
    }

    fn keys(&mut self, context: &Context) {
        let pressed = |modifiers, key| context.input_mut(|i| i.consume_key(modifiers, key));
        if self.project.is_none() {
            return;
        }
        if pressed(Modifiers::SHIFT, Key::F5) {
            self.player = None;
        } else if pressed(Modifiers::NONE, Key::F5) || pressed(Modifiers::COMMAND, Key::Enter) {
            self.play(context);
        }
        if pressed(Modifiers::COMMAND, Key::S) {
            self.save(true);
        }
    }

    // ----- What is on screen -----

    fn choose_project(&mut self) {
        let dialog = rfd::FileDialog::new().set_title("Open a project").add_filter("Projects and code", &[EXTENSION, "as"]);
        if let Some(path) = dialog.pick_file() {
            self.open_project(&path);
        }
    }

    fn start_page(&mut self, ui: &mut Ui) {
        let mut opened = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.add_space(48.0);
            ui.horizontal_top(|ui| {
                ui.add_space(56.0);
                ui.vertical(|ui| {
                    ui.set_width(340.0);
                    ui.heading("New game");
                    ui.add_space(8.0);
                    let label = ui.label("Name");
                    ui.add(TextEdit::singleline(&mut self.start.name).desired_width(300.0)).labelled_by(label.id);
                    ui.add_space(8.0);
                    ui.label("Start with");
                    let template = &mut self.start.template;
                    ui.radio_value(template, Template::Empty, "A ball that follows the mouse");
                    ui.radio_value(template, Template::Dodge, "Dodge, a small finished game");
                    ui.add_space(12.0);
                    if ui.button("Choose a folder and create").clicked() {
                        let dialog = rfd::FileDialog::new().set_title("Where should the new folder go?");
                        if let Some(folder) = dialog.pick_folder() {
                            match Project::create(&folder, &self.start.name, self.start.template) {
                                Ok(path) => opened = Some(path),
                                Err(error) => {
                                    let name = &self.start.name;
                                    self.notice = Some(format!("Cannot create {name} in {}: {error}", folder.display()));
                                }
                            }
                        }
                    }
                });
                ui.vertical(|ui| {
                    ui.heading("Open");
                    ui.add_space(8.0);
                    if ui.button("Open a project...").clicked() {
                        self.choose_project();
                    }
                    ui.add_space(8.0);
                    for path in &self.start.recent {
                        let name = path.file_stem().unwrap_or_default().to_string_lossy();
                        let folder = path.parent().unwrap_or(path).display().to_string();
                        if ui.link(name).on_hover_text(folder).clicked() {
                            opened = Some(path.clone());
                        }
                    }
                });
            });
        });
        if let Some(path) = opened {
            self.open_project(&path);
        }
    }

    fn top_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.menu_button("Project", |ui| {
                if ui.button("Open...").clicked() {
                    ui.close();
                    self.choose_project();
                }
                if ui.button("Close").clicked() {
                    ui.close();
                    self.close_project();
                }
            });
            let is_running = self.player.is_some();
            let is_starting = self.building.as_ref().is_some_and(|b| b.plays);
            let label = RichText::new(if is_running { "Play again" } else { "Play" }).color(theme::DESK).strong();
            let play = ui.add_enabled(!is_starting, Button::new(label).fill(theme::ACCENT));
            if play.on_hover_text("Ctrl+Enter or F5").clicked() {
                self.play(ui.ctx());
            }
            let stop = ui.add_enabled(is_running, Button::new("Stop"));
            if stop.on_hover_text("Shift+F5").clicked() {
                self.player = None;
            }
            let state = if is_starting {
                "Making the game"
            } else if is_running {
                "Playing"
            } else {
                ""
            };
            ui.label(RichText::new(state).color(theme::QUIET));
        });
    }

    fn file_list(&mut self, ui: &mut Ui) {
        let mut chosen = None;
        let mut asset = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
            ui.with_layout(Layout::top_down_justified(Align::Min), |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for path in &self.sources {
                    let is_open = self.documents.get(self.current).is_some_and(|d| d.path == *path);
                    let is_bad = self.problems.iter().any(|(_, file)| file == path);
                    let mut name = RichText::new(self.name_of(path));
                    if is_bad {
                        name = name.color(theme::BAD);
                    }
                    if ui.selectable_label(is_open, name).clicked() {
                        chosen = Some(path.clone());
                    }
                }
                ui.add_space(8.0);
                self.class_adder(ui);
                ui.add_space(16.0);
                self.drawing_list(ui, &mut chosen);
                ui.add_space(16.0);
                ui.label(RichText::new("Pictures and sounds").color(theme::QUIET));
                for path in &self.assets {
                    let row = ui.selectable_label(false, self.name_of(path));
                    if row.on_hover_text("Click to use it in the open class").clicked() {
                        asset = Some(path.clone());
                    }
                }
                ui.add_space(8.0);
                if ui.button("Add files").on_hover_text("You can also drop files on this window").clicked() {
                    let dialog = rfd::FileDialog::new().set_title("Add pictures, sounds and other files");
                    let paths = dialog.add_filter("Files a game can use", &rp_project::asset_endings()).pick_files();
                    self.add_assets(&paths.unwrap_or_default());
                }
            });
        });
        if let Some(path) = asset {
            self.use_asset(&path);
        }
        if let Some(path) = chosen {
            self.show_file(&path, None);
        }
    }

    fn drawing_list(&mut self, ui: &mut Ui, chosen: &mut Option<PathBuf>) {
        let Some(project) = &self.project else { return };
        ui.label(RichText::new("Drawings").color(theme::QUIET));
        let stage = project.stage();
        let is_open = |path: &Path| self.documents.get(self.current).is_some_and(|d| d.path == path);
        let row = ui.selectable_label(is_open(&stage), "Stage");
        if row.on_hover_text("What is on screen when the game starts").clicked() {
            if stage.is_file() {
                *chosen = Some(stage.clone());
            } else {
                let name = stage.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                self.add_drawing(&name);
                return;
            }
        }
        for path in self.drawings.iter().filter(|path| **path != stage) {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            let is_bad = self.problems.iter().any(|(_, file)| file == path);
            let text = RichText::new(&*name).color(if is_bad { theme::BAD } else { theme::TEXT });
            let row = ui.selectable_label(is_open(path), text);
            if row.on_hover_text(format!("In code: addChild(new {name}())")).clicked() {
                *chosen = Some(path.clone());
            }
        }
        ui.add_space(8.0);
        let Some(name) = &mut self.new_drawing else {
            if ui.button("New drawing").clicked() {
                self.new_drawing = Some(String::new());
            }
            return;
        };
        if let Some(name) = name_field(ui, name, "Name, such as Ship") {
            self.new_drawing = None;
            if !name.is_empty() {
                self.add_drawing(&name);
            }
        }
    }

    fn add_drawing(&mut self, name: &str) {
        let Some(project) = &self.project else { return };
        match project.add_drawing(name) {
            Ok(path) => {
                self.drawings = project.drawings();
                self.show_file(&path, None);
                self.is_outdated = true;
            }
            Err(error) => self.notice = Some(format!("Cannot add {name}: {error}")),
        }
    }

    fn class_adder(&mut self, ui: &mut Ui) {
        let Some(name) = &mut self.new_class else {
            if ui.button("New class").clicked() {
                self.new_class = Some(String::new());
            }
            return;
        };
        let Some(name) = name_field(ui, name, "Name, such as Player") else { return };
        self.new_class = None;
        let Some(project) = self.project.as_ref().filter(|_| !name.is_empty()) else { return };
        match project.add_class(&name) {
            Ok(path) => {
                self.sources = project.sources();
                self.show_file(&path, None);
                self.is_outdated = true;
            }
            Err(error) => self.notice = Some(format!("Cannot add {name}: {error}")),
        }
    }

    fn messages(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let count = self.problems.len() + self.obstacle.is_some() as usize;
            let name = if count == 0 { "Problems".to_string() } else { format!("Problems ({count})") };
            ui.selectable_value(&mut self.tab, Tab::Problems, name);
            ui.selectable_value(&mut self.tab, Tab::Output, "Output");
        });
        ui.add_space(2.0);
        let mut chosen = None;
        let font = TextStyle::Monospace.resolve(ui.style());
        match self.tab {
            Tab::Problems => {
                ScrollArea::vertical().id_salt("problems").auto_shrink(false).show(ui, |ui| {
                    if let Some(obstacle) = &self.obstacle {
                        ui.label(RichText::new(obstacle).color(theme::BAD));
                    } else if self.problems.is_empty() {
                        ui.label(RichText::new("No mistakes found.").color(theme::QUIET));
                    }
                    for (problem, file) in &self.problems {
                        let text = format!("{}:{}  {}", self.name_of(file), problem.line, problem.message);
                        if ui.selectable_label(false, text).clicked() {
                            chosen = Some((file.clone(), problem.line, problem.column));
                        }
                    }
                });
            }
            Tab::Output => {
                let height = ui.text_style_height(&TextStyle::Monospace);
                let area = ScrollArea::both().id_salt("output").auto_shrink(false).stick_to_bottom(true);
                if self.output.is_empty() {
                    ui.label(RichText::new("What the game prints with trace() appears here.").color(theme::QUIET));
                }
                ui.spacing_mut().item_spacing.y = 2.0;
                area.show_rows(ui, height, self.output.len(), |ui, rows| {
                    ui.style_mut().wrap_mode = Some(TextWrapMode::Extend);
                    for line in &self.output[rows] {
                        let color = if line.is_error { theme::BAD } else { theme::TEXT };
                        let text = RichText::new(&line.text).font(font.clone()).color(color);
                        match &line.place {
                            Some(place) => {
                                if ui.link(text).clicked() {
                                    chosen = Some(place.clone());
                                }
                            }
                            None => {
                                ui.label(text);
                            }
                        }
                    }
                });
            }
        }
        if let Some((file, line, column)) = chosen {
            self.show_file(&file, Some((line, column)));
        }
    }

    fn editor(&mut self, ui: &mut Ui) {
        let mut closed = None;
        Frame::NONE.fill(theme::PANEL).inner_margin(6.0).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                for (index, document) in self.documents.iter().enumerate() {
                    let tab = ui.selectable_label(index == self.current, document.name());
                    if tab.clicked() {
                        self.current = index;
                    }
                    if tab.middle_clicked() {
                        closed = Some(index);
                    }
                    tab.context_menu(|ui| {
                        if ui.button("Close").clicked() {
                            closed = Some(index);
                            ui.close();
                        }
                    });
                }
            });
        });
        if let Some(index) = closed
            && self.save(true)
        {
            self.documents.remove(index);
            if self.current > index {
                self.current -= 1;
            }
            self.current = self.current.min(self.documents.len().saturating_sub(1));
        }
        let Some(document) = self.documents.get_mut(self.current) else {
            ui.centered_and_justified(|ui| {
                ui.label(RichText::new("Choose a file on the left to edit it.").color(theme::QUIET));
            });
            return;
        };
        if document.has_conflict {
            let mut result = None;
            ui.horizontal_wrapped(|ui| {
                ui.add_space(8.0);
                ui.label(RichText::new("Another program changed this file while you did.").color(theme::BAD));
                if ui.button("Keep my version").clicked() {
                    result = Some(document.keep_mine());
                }
                if ui.button("Take the other version").clicked() {
                    result = Some(document.take_theirs());
                }
            });
            self.is_outdated |= result.is_some();
            if let Some(Err(error)) = result {
                self.notice = Some(error);
            }
        }
        if document.is_drawing() {
            let is_stage = self.project.as_ref().is_some_and(|p| p.stage() == document.path);
            document.show_drawing(ui, is_stage.then_some(self.stage));
            return;
        }
        let marks: Vec<(usize, &str)> = self
            .problems
            .iter()
            .filter(|(_, file)| *file == document.path)
            .map(|(problem, _)| (problem.line, problem.message.as_str()))
            .collect();
        document.show(ui, &marks);
    }

    fn notice_window(&mut self, context: &Context) {
        let Some(notice) = &self.notice else { return };
        let mut is_done = false;
        let window = egui::Window::new("Something went wrong").collapsible(false).resizable(false);
        window.anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(context, |ui| {
            ui.set_max_width(420.0);
            ui.label(notice);
            ui.add_space(8.0);
            is_done = ui.button("OK").clicked();
        });
        if is_done {
            self.notice = None;
        }
    }
}

impl eframe::App for Studio {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let context = ui.ctx().clone();
        self.keys(&context);
        self.update(&context);
        if self.project.is_none() {
            CentralPanel::default().show(ui, |ui| self.start_page(ui));
        } else {
            Panel::top("bar").show(ui, |ui| {
                ui.add_space(4.0);
                self.top_bar(ui);
                ui.add_space(4.0);
            });
            Panel::bottom("messages").resizable(true).default_size(170.0).min_size(80.0).show(ui, |ui| {
                ui.add_space(4.0);
                self.messages(ui);
            });
            Panel::left("files").resizable(true).default_size(200.0).min_size(120.0).show(ui, |ui| {
                ui.add_space(8.0);
                self.file_list(ui);
            });
            let frame = Frame::NONE.fill(theme::DESK);
            CentralPanel::default().frame(frame).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                self.editor(ui);
            });
        }
        self.notice_window(&context);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_in_messages() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let place = place_in("    at Dodge/onFrame (dodge/Dodge.as:45)", &root);
        assert_eq!(place, Some((root.join("dodge/Dodge.as"), 45, 1)));
        assert_eq!(place_in("    at Dodge/onFrame (dodge/None.as:45)", &root), None);
        assert_eq!(place_in("hello (there)", &root), None);
    }
}

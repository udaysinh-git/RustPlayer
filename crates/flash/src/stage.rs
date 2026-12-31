//! The display list: what is on stage, how timelines change it, and the order
//! in which each frame happens.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use rp_avm2::vm::{ClassId, HostHooks};
use rp_avm2::{Native, Obj, PropName, Res, Str, Throw, Value, Vm};
use rp_swf::{Character, ColorTransform, Command, Filter, Matrix, Movie, Place, SoundFormat};

use crate::bitmap::{Picture, Surface};
use crate::events;
use crate::face::Face;
use crate::field::TextBox;
use crate::geom::{apply_bounds, concat, invert};
use crate::graphics::Canvas;
use crate::loader::{Load, Saves};
use crate::shapes::{Drawing, Paint, Part, merge, transform};
use crate::filters::Painted;
use crate::sound::{self, Mixer, Track};
use crate::time::Timer;

/// Number of a display object.
pub type Id = u32;

/// Sprites can contain sprites, so a tiny file can ask for billions of
/// objects. Anything past these limits is not created.
const MAX_OBJECTS: usize = 200_000;
const MAX_PLACED: usize = 50_000;
const MAX_NESTING: usize = 64;

/// Fonts that text fields may use. Grows when a file is loaded.
pub type Fonts = Rc<RefCell<Vec<Rc<Face>>>>;

/// One loaded SWF file.
pub struct Library {
    characters: HashMap<u16, Item>,
    /// Shapes and pictures that were used before, ready to draw. Morph shapes
    /// have one for each ratio.
    drawings: RefCell<HashMap<(u16, u16), Rc<Drawing>>>,
    pictures: RefCell<HashMap<u16, Option<Picture>>>,
    tracks: RefCell<HashMap<u16, Arc<Track>>>,
    /// Format of the soundtrack of the main timeline.
    stream: Option<SoundFormat>,
    soundtrack: RefCell<Option<Arc<Track>>>,
    frame_rate: f32,
    pub timeline: Rc<Frames>,
    pub symbols: HashMap<u16, String>,
    grids: HashMap<u16, [f32; 4]>,
    /// Entry points to run when the main timeline reaches a frame.
    pub scripts: Vec<(usize, Rc<rp_avm2::vm::Unit>)>,
    pub domain: usize,
    pub version: u8,
    /// Unpacked size in bytes.
    pub size: usize,
    pub as3: bool,
}

enum Item {
    Sprite(Rc<Frames>),
    Font(Rc<Face>),
    Other(Character),
}

/// Most drawings to keep for one file, since each step of a morph shape adds one.
const MAX_DRAWINGS: usize = 20_000;

impl Library {
    /// A bitmap in the file, unpacked on first use.
    pub fn picture(&self, id: u16) -> Option<Picture> {
        if let Some(known) = self.pictures.borrow().get(&id) {
            return known.clone();
        }
        let Some(Item::Other(Character::Bitmap(bitmap))) = self.characters.get(&id) else {
            return None;
        };
        let picture = bitmap.decode().ok().and_then(Surface::new);
        self.pictures.borrow_mut().insert(id, picture.clone());
        picture
    }

    pub fn face(&self, id: u16) -> Option<Rc<Face>> {
        match self.characters.get(&id)? {
            Item::Font(face) => Some(face.clone()),
            _ => None,
        }
    }

    pub fn track(&self, id: u16) -> Option<Arc<Track>> {
        if let Some(known) = self.tracks.borrow().get(&id) {
            return Some(known.clone());
        }
        let Some(Item::Other(Character::Sound(sound))) = self.characters.get(&id) else {
            return None;
        };
        let track = Track::new(sound);
        self.tracks.borrow_mut().insert(id, track.clone());
        Some(track)
    }

    /// The whole soundtrack, and the first frame that has a part of it.
    fn soundtrack(&self) -> Option<(Arc<Track>, usize)> {
        let format = self.stream?;
        let has = |c: &Command| matches!(c, Command::Stream(_));
        let first = self.timeline.commands.iter().position(|f| f.iter().any(has))?;
        let mut kept = self.soundtrack.borrow_mut();
        let track = kept.get_or_insert_with(|| {
            let commands = self.timeline.commands.iter().flatten();
            let blocks: Vec<&[u8]> = commands
                .filter_map(|c| match c {
                    Command::Stream(data) => Some(data.as_slice()),
                    _ => None,
                })
                .collect();
            Track::stream(format, &blocks)
        });
        Some((track.clone(), first))
    }

    pub fn data(&self, id: u16) -> Option<&[u8]> {
        match self.characters.get(&id)? {
            Item::Other(Character::Data(data)) => Some(data),
            _ => None,
        }
    }

    fn drawing(&self, id: u16, ratio: u16) -> Option<Rc<Drawing>> {
        if let Some(known) = self.drawings.borrow().get(&(id, ratio)) {
            return Some(known.clone());
        }
        let pictures = |id| self.picture(id);
        let drawing = match self.characters.get(&id)? {
            Item::Other(Character::Shape(shape)) => Drawing::new(shape, &pictures),
            Item::Other(Character::Morph(morph)) => {
                Drawing::new(&morph.at(ratio as f32 / 65535.0), &pictures)
            }
            Item::Other(Character::Text(text)) => self.draw_text(text),
            _ => return None,
        };
        let drawing = Rc::new(drawing);
        let mut drawings = self.drawings.borrow_mut();
        if drawings.len() >= MAX_DRAWINGS {
            drawings.clear();
        }
        drawings.insert((id, ratio), drawing.clone());
        Some(drawing)
    }

    fn draw_text(&self, text: &rp_swf::Text) -> Drawing {
        let place = transform(text.matrix);
        let mut parts = Vec::new();
        for run in &text.runs {
            let Some(face) = self.face(run.font) else { continue };
            let scale = run.height / face.em;
            let mut path = tiny_skia::PathBuilder::new();
            let mut x = run.x;
            for (glyph, advance) in &run.glyphs {
                let to_text = place.pre_translate(x, run.y).pre_scale(scale, scale);
                let outline = face.numbered(*glyph as usize).0;
                if let Some(outline) = outline.and_then(|o| o.transform(to_text)) {
                    path.push_path(&outline);
                }
                x += advance;
            }
            if let Some(path) = path.finish() {
                parts.push(Part { path, fill: Paint::Solid(run.color), stroke: None });
            }
        }
        let b = text.bounds;
        let rect = [b.x_min, b.y_min, b.x_max, b.y_max].map(|n| n as f32);
        Drawing { parts, rect: Some(apply_bounds(text.matrix, rect)), winding: true }
    }

    /// The letters of a static text.
    pub fn static_text(&self, id: u16) -> String {
        let Some(Item::Other(Character::Text(text))) = self.characters.get(&id) else {
            return String::new();
        };
        let mut out = String::new();
        for run in &text.runs {
            let Some(face) = self.face(run.font) else { continue };
            out.extend(run.glyphs.iter().filter_map(|(g, _)| face.numbered(*g as usize).1));
        }
        out
    }
}

pub struct Frames {
    pub commands: Vec<Vec<Command>>,
    pub labels: Vec<(usize, Str)>,
    /// First frame and name of each scene. Empty if there is only one.
    scenes: Vec<(usize, Str)>,
}

/// A part of a timeline with a name of its own.
pub struct Scene {
    pub name: Str,
    pub first: usize,
    pub len: usize,
}

impl Frames {
    fn new(commands: Vec<Vec<Command>>) -> Rc<Self> {
        let mut labels = Vec::new();
        for (frame, commands) in commands.iter().enumerate() {
            for command in commands {
                if let Command::Label(name) = command {
                    labels.push((frame, Str::new(name)));
                }
            }
        }
        Rc::new(Self { commands, labels, scenes: Vec::new() })
    }

    fn with_scenes(
        commands: Vec<Vec<Command>>,
        scenes: &[(u32, String)],
        labels: &[(u32, String)],
    ) -> Rc<Self> {
        let mut frames = Self::new(commands);
        if let Some(frames) = Rc::get_mut(&mut frames)
            && !scenes.is_empty()
        {
            let convert = |list: &[(u32, String)]| {
                let mut list: Vec<_> =
                    list.iter().map(|(frame, name)| (*frame as usize, Str::new(name))).collect();
                list.sort_by_key(|(frame, _)| *frame);
                list
            };
            frames.scenes = convert(scenes);
            frames.labels = convert(labels);
        }
        frames
    }

    pub fn scenes(&self) -> Vec<Scene> {
        if self.scenes.is_empty() {
            return vec![Scene { name: Str::new(""), first: 0, len: self.len() }];
        }
        let ends = self.scenes.iter().skip(1).map(|(first, _)| *first).chain([self.len()]);
        let scenes = self.scenes.iter().zip(ends);
        let scene = |((first, name), end): (&(usize, Str), usize)| Scene {
            name: name.clone(),
            first: *first,
            len: end.saturating_sub(*first),
        };
        scenes.map(scene).collect()
    }

    /// The scene that a frame is in.
    pub fn scene_at(&self, frame: usize) -> usize {
        self.scenes.iter().rposition(|(first, _)| *first <= frame).unwrap_or(0)
    }

    pub fn len(&self) -> usize {
        self.commands.len().max(1)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Stage,
    Sprite,
    Clip,
    Shape,
    Morph,
    Bitmap,
    /// Text that never changes.
    Label,
    /// A text field.
    Text,
    Button,
}

impl Kind {
    /// Can receive mouse events.
    fn interactive(self) -> bool {
        !matches!(self, Self::Shape | Self::Morph | Self::Bitmap | Self::Label)
    }
}

/// The looks of a button: up, over, down, and the area that reacts.
#[derive(Default)]
pub struct Button {
    pub looks: [Option<Id>; 4],
    pub now: usize,
}

pub struct Node {
    pub object: Option<Obj>,
    pub parent: Option<Id>,
    /// From back to front.
    pub children: Vec<Id>,
    pub kind: Kind,
    pub name: Option<Str>,
    pub library: usize,
    pub character: u16,
    /// Place on the parent's timeline, 0 when put there by a script.
    pub depth: u16,
    /// Frame of the parent that created this object.
    placed: usize,
    /// Set once a script moves the object. The timeline then leaves it alone.
    pub scripted: bool,
    pub matrix: Matrix,
    pub pose: Option<Pose>,
    pub color: ColorTransform,
    pub visible: bool,
    pub mask: Option<Id>,
    /// The object that uses this one as its mask.
    pub masks: Option<Id>,
    pub clip_depth: Option<u16>,
    pub shape: Option<Rc<Drawing>>,
    pub picture: Option<Picture>,
    pub smooth: bool,
    pub text: Option<Box<TextBox>>,
    pub button: Option<Box<Button>>,
    pub blend: &'static str,
    pub filters: Vec<Filter>,
    /// What the filters made of it last time.
    pub painted: RefCell<Option<Box<Painted>>>,
    /// Shows only this part: left, top, width and height in twips.
    pub scroll: Option<[f32; 4]>,
    /// The part that stretches when the object is scaled: left, top, right and
    /// bottom in twips.
    pub grid: Option<[f32; 4]>,
    /// Object that reacts to the mouse in place of this one.
    pub hit_area: Option<Id>,
    /// Class named by the timeline instead of the one linked to the character.
    class: Option<String>,
    /// Set on the main object of each loaded file.
    pub info: Option<Obj>,
    pub graphics: Option<Box<Canvas>>,
    pub graphics_object: Option<Obj>,
    pub clip: Option<Box<Clip>>,
    pub mouse_enabled: bool,
    pub mouse_children: bool,
    populated: bool,
}

impl Node {
    /// Matrix from the object's own space to that of its parent.
    pub fn local(&self) -> Matrix {
        match self.scroll {
            Some([x, y, ..]) => concat(self.matrix, Matrix { tx: -x, ty: -y, ..Matrix::default() }),
            None => self.matrix,
        }
    }
}

/// Rotation and scale as last set. A matrix alone cannot tell them apart.
#[derive(Clone, Copy)]
pub struct Pose {
    /// Degrees.
    pub rotation: f64,
    pub skew: f64,
    pub scale_x: f64,
    pub scale_y: f64,
}

pub struct Clip {
    pub frames: Rc<Frames>,
    pub frame: usize,
    pub playing: bool,
    /// What scripts see as `isPlaying`. Only `stop` turns it off, so it stays on
    /// after `gotoAndStop`.
    pub play_flag: bool,
    pub scripts: HashMap<usize, Value>,
    /// The script of this frame has not run yet.
    pub queued: bool,
    /// Has been through a whole frame, so it may move on to the next one.
    settled: bool,
    running: bool,
    /// Requested by a script of this clip that is still running.
    goto: Option<(usize, bool)>,
}

impl Clip {
    pub fn new(frames: Rc<Frames>) -> Box<Self> {
        Box::new(Self {
            frames,
            frame: 0,
            playing: true,
            play_flag: false,
            scripts: HashMap::new(),
            queued: true,
            settled: false,
            running: false,
            goto: None,
        })
    }
}

#[derive(Default)]
pub struct Mouse {
    pub x: f64,
    pub y: f64,
    pub down: bool,
    pub over: Option<Id>,
    pub pressed: Option<Id>,
    pub last_click: Option<(Id, f64)>,
    /// The button being pointed at or held.
    pub button: Option<Id>,
}

pub struct Player {
    nodes: Vec<Option<Box<Node>>>,
    free: Vec<Id>,
    pub libraries: Vec<Rc<Library>>,
    /// Class name to the places that define its artwork.
    symbols: HashMap<String, Vec<(usize, u16)>>,
    class_symbols: HashMap<ClassId, Option<(usize, u16)>>,
    pub stage: Id,
    pub root: Option<Id>,
    /// Objects that play even when they are not on stage.
    pub loose: Vec<Id>,
    pub fonts: Fonts,
    /// Files waiting to be opened.
    pub loads: Vec<Load>,
    /// Descriptions of files that were just opened.
    pub opened: Vec<Value>,
    /// Events to send at the start of the next frame, with their targets.
    pub later: Vec<(Value, Value)>,
    pub broadcast: HashMap<Str, Vec<Obj>>,
    /// Every event type that something has ever listened for.
    pub listened: HashSet<Str>,
    pub mixer: Mixer,
    pub timers: Vec<Timer>,
    pub next_timer: u32,
    /// Milliseconds since the movie started.
    pub time: f64,
    pub mouse: Mouse,
    /// Codes of the keys being held.
    pub keys: HashSet<u32>,
    pub focus: Option<Id>,
    pub width: f64,
    pub height: f64,
    pub frame_rate: f64,
    pub background: [u8; 4],
    /// Size of a stage pixel on the canvas.
    pub zoom: f32,
    pub errors: Vec<String>,
    pub invalidated: bool,
    /// Objects the player itself needs, by name.
    pub kept: HashMap<&'static str, Value>,
    pub saves: Saves,
    /// Names of saves the app has not stored yet.
    pub unsaved: Vec<String>,
    instances: u32,
    loaded: bool,
}

pub fn host(vm: &mut Vm) -> &mut Player {
    vm.host.downcast_mut().expect("a player owns this engine")
}

pub fn player(vm: &Vm) -> &Player {
    vm.host.downcast_ref().expect("a player owns this engine")
}

impl Player {
    pub fn new(width: f64, height: f64, frame_rate: f64, background: [u8; 4]) -> Self {
        let mut player = Self {
            nodes: Vec::new(),
            free: Vec::new(),
            libraries: Vec::new(),
            symbols: HashMap::new(),
            class_symbols: HashMap::new(),
            stage: 0,
            root: None,
            loose: Vec::new(),
            fonts: Fonts::default(),
            loads: Vec::new(),
            opened: Vec::new(),
            later: Vec::new(),
            broadcast: HashMap::new(),
            listened: HashSet::new(),
            mixer: Mixer::default(),
            timers: Vec::new(),
            next_timer: 1,
            time: 0.0,
            mouse: Mouse::default(),
            keys: HashSet::new(),
            focus: None,
            width,
            height,
            frame_rate,
            background,
            zoom: 1.0,
            errors: Vec::new(),
            invalidated: false,
            kept: HashMap::new(),
            saves: Saves::new(),
            unsaved: Vec::new(),
            instances: 0,
            loaded: false,
        };
        player.stage = player.add(Kind::Stage);
        player
    }

    pub fn node(&self, id: Id) -> &Node {
        self.nodes[id as usize].as_ref().expect("live display object")
    }

    pub fn node_mut(&mut self, id: Id) -> &mut Node {
        self.nodes[id as usize].as_mut().expect("live display object")
    }

    pub fn has(&self, id: Id) -> bool {
        self.nodes.get(id as usize).is_some_and(Option::is_some)
    }

    pub fn count(&self) -> usize {
        self.nodes.len() - self.free.len()
    }

    pub fn add(&mut self, kind: Kind) -> Id {
        let node = Box::new(Node {
            object: None,
            parent: None,
            children: Vec::new(),
            kind,
            name: None,
            library: 0,
            character: 0,
            depth: 0,
            placed: 0,
            scripted: false,
            matrix: Matrix::default(),
            pose: None,
            color: ColorTransform::default(),
            visible: true,
            mask: None,
            masks: None,
            clip_depth: None,
            shape: None,
            picture: None,
            smooth: false,
            text: None,
            button: None,
            blend: "normal",
            filters: Vec::new(),
            painted: RefCell::new(None),
            scroll: None,
            grid: None,
            hit_area: None,
            class: None,
            info: None,
            graphics: None,
            graphics_object: None,
            clip: None,
            mouse_enabled: true,
            mouse_children: true,
            populated: false,
        });
        match self.free.pop() {
            Some(id) => {
                self.nodes[id as usize] = Some(node);
                id
            }
            None => {
                self.nodes.push(Some(node));
                self.nodes.len() as Id - 1
            }
        }
    }

    /// Frees a node and those below it that no script can know about.
    fn drop_node(&mut self, id: Id) {
        let mut pending = vec![id];
        while let Some(id) = pending.pop() {
            let Some(node) = self.nodes.get_mut(id as usize).and_then(Option::take) else {
                continue;
            };
            self.free.push(id);
            let looks = node.button.iter().flat_map(|b| b.looks).flatten();
            for child in looks.chain(node.children) {
                if let Some(Some(child_node)) = self.nodes.get_mut(child as usize)
                    && child_node.parent == Some(id)
                {
                    child_node.parent = None;
                    if child_node.object.is_none() {
                        pending.push(child);
                    }
                }
            }
        }
    }

    pub fn library(&self, id: Id) -> Rc<Library> {
        self.libraries[self.node(id).library].clone()
    }

    pub fn on_stage(&self, id: Id) -> bool {
        self.ancestors(id).last() == Some(self.stage)
    }

    /// The object itself, its parent, and so on up.
    pub fn ancestors(&self, id: Id) -> impl Iterator<Item = Id> {
        std::iter::successors(Some(id), |id| self.node(*id).parent)
    }

    fn nesting(&self, id: Id) -> usize {
        self.ancestors(id).count()
    }

    /// Matrix from the object's own space to that of the stage.
    pub fn world(&self, id: Id) -> Matrix {
        self.ancestors(id).fold(Matrix::default(), |m, id| concat(self.node(id).local(), m))
    }

    /// Bounds of an object and its children after applying a matrix, in twips.
    pub fn bounds(&self, id: Id, matrix: Matrix) -> Option<[f32; 4]> {
        let node = self.node(id);
        if let Some([x, y, width, height]) = node.scroll {
            return Some(apply_bounds(matrix, [x, y, x + width, y + height]));
        }
        let mut all = self.own_bounds(id).map(|b| apply_bounds(matrix, b));
        for child in &node.children {
            let matrix = concat(matrix, self.node(*child).local());
            if let Some(new) = self.bounds(*child, matrix) {
                all = Some(all.map_or(new, |old| merge(old, new)));
            }
        }
        all
    }

    /// Bounds of what the object itself draws, in its own space.
    pub fn own_bounds(&self, id: Id) -> Option<[f32; 4]> {
        let node = self.node(id);
        if let Some(picture) = &node.picture {
            let picture = picture.borrow();
            let [w, h] = [picture.pixels.width(), picture.pixels.height()].map(|n| n as f32 * 20.0);
            return (!picture.disposed).then_some([0.0, 0.0, w, h]);
        }
        if let Some(text) = &node.text {
            let [x, y, w, h] = text.area.map(|n| n * 20.0);
            return Some([x, y, x + w, y + h]);
        }
        let shape = node.shape.as_ref().and_then(|s| s.bounds());
        let graphics = node.graphics.as_ref().and_then(|g| g.drawing().bounds());
        match (shape, graphics) {
            (Some(a), Some(b)) => Some(merge(a, b)),
            (a, b) => a.or(b),
        }
    }

    /// True if the object itself, not its children, covers a point given in its
    /// own space.
    pub fn covers(&self, id: Id, x: f32, y: f32) -> bool {
        let node = self.node(id);
        if node.picture.is_some() || node.text.is_some() {
            let inside = |b: [f32; 4]| x >= b[0] && y >= b[1] && x < b[2] && y < b[3];
            return self.own_bounds(id).is_some_and(inside);
        }
        node.shape.as_ref().is_some_and(|s| s.contains(x, y))
            || node.graphics.as_ref().is_some_and(|g| g.drawing().contains(x, y))
    }

    /// True if anything drawn by the object covers a point in stage twips.
    pub fn covers_tree(&self, id: Id, x: f32, y: f32) -> bool {
        let (lx, ly) = crate::geom::apply(invert(self.world(id)), x, y);
        self.covers(id, lx, ly)
            || self.node(id).children.iter().any(|c| self.covers_tree(*c, x, y))
    }

    /// Finds what the mouse points at. The point is in the parent's space.
    /// `Some(None)` means something that cannot receive events itself.
    fn pick(&self, id: Id, x: f32, y: f32, stage: (f32, f32)) -> Option<Option<Id>> {
        let node = self.node(id);
        if !node.visible || node.masks.is_some() || node.clip_depth.is_some() {
            return None;
        }
        if node.mask.is_some_and(|m| self.has(m) && !self.covers_tree(m, stage.0, stage.1)) {
            return None;
        }
        let (x, y) = crate::geom::apply(invert(node.local()), x, y);
        if node.scroll.is_some_and(|[l, t, w, h]| x < l || y < t || x >= l + w || y >= t + h) {
            return None;
        }
        if let Some(button) = &node.button {
            let area = button.looks[3].filter(|area| self.has(*area))?;
            return (node.mouse_enabled && self.covers_tree(area, stage.0, stage.1))
                .then_some(Some(id));
        }
        let itself = node.mouse_enabled.then_some(Some(id));
        let mut below = None;
        for (index, child) in node.children.iter().enumerate().rev() {
            // Skip what a mask on the timeline hides.
            let depth = self.node(*child).depth;
            let hidden = depth > 0
                && node.children[..index].iter().any(|m| {
                    let mask = self.node(*m);
                    mask.clip_depth.is_some_and(|to| mask.depth < depth && depth <= to)
                        && !self.covers_tree(*m, stage.0, stage.1)
                });
            if hidden {
                continue;
            }
            match self.pick(*child, x, y, stage) {
                Some(Some(found)) if node.mouse_children => return Some(Some(found)),
                Some(_) if node.mouse_enabled => return Some(Some(id)),
                Some(_) => below = Some(None),
                None => {}
            }
        }
        let area = node.hit_area.filter(|area| self.has(*area));
        let covered = match area {
            Some(area) => self.covers_tree(area, stage.0, stage.1),
            None => self.covers(id, x, y),
        };
        if covered {
            return if node.kind.interactive() { itself } else { Some(None) };
        }
        if node.kind.interactive() { None } else { below }
    }

    /// Object under the mouse, or the stage.
    pub fn under_mouse(&self) -> Id {
        let (x, y) = (self.mouse.x as f32 * 20.0, self.mouse.y as f32 * 20.0);
        let children = &self.node(self.stage).children;
        let found = children.iter().rev().find_map(|c| self.pick(*c, x, y, (x, y)).flatten());
        found.unwrap_or(self.stage)
    }
}

pub const HOOKS: HostHooks = HostHooks { visit, free, embedded };

fn embedded(vm: &mut Vm, class: ClassId) -> Option<Vec<u8>> {
    let (library, id) = symbol_of(vm, class)?;
    host(vm).libraries[library].data(id).map(<[u8]>::to_vec)
}

fn visit(host: &dyn Any, id: u32, found: &mut dyn FnMut(&Value)) {
    let Some(player) = host.downcast_ref::<Player>() else { return };
    if !player.has(id) {
        return;
    }
    let node = player.node(id);
    let looks = node.button.iter().flat_map(|b| b.looks.iter().flatten());
    let related = node.parent.iter().chain(&node.children).chain(&node.mask).chain(&node.masks);
    let related = related.chain(&node.hit_area);
    let related = related.chain(looks);
    for other in related.filter(|o| player.has(**o)) {
        match player.node(*other).object {
            Some(object) => found(&Value::Object(object)),
            // Objects made for older movies have no script side of their own,
            // but something below them might.
            None if Some(*other) != node.parent => visit(host, *other, found),
            None => {}
        }
    }
    for object in [node.graphics_object, node.info].into_iter().flatten() {
        found(&Value::Object(object));
    }
    if let Some(clip) = &node.clip {
        clip.scripts.values().for_each(found);
    }
}

fn free(host: &mut dyn Any, id: u32) {
    if let Some(player) = host.downcast_mut::<Player>() {
        player.drop_node(id);
    }
}

/// Frees unreachable objects. Only call this between frames.
pub fn collect(vm: &mut Vm) {
    let player = player(vm);
    let mut roots: Vec<Value> = player.kept.values().cloned().collect();
    let used = [Some(player.stage), player.root, player.focus, player.mouse.over];
    for id in used.into_iter().flatten().filter(|id| player.has(*id)) {
        roots.extend(player.node(id).object.map(Value::Object));
    }
    roots.extend(player.mixer.values());
    roots.extend(player.opened.iter().cloned());
    player.loads.iter().for_each(|l| roots.extend(l.values()));
    player.later.iter().for_each(|(a, b)| roots.extend([a.clone(), b.clone()]));
    player.timers.iter().for_each(|t| t.values(&mut |v| roots.push(v.clone())));
    if !vm.collect(&roots) {
        return;
    }
    let mut lists = std::mem::take(&mut host(vm).broadcast);
    for list in lists.values_mut() {
        list.retain(|o| vm.objects.get(o.0 as usize).is_some_and(Option::is_some));
    }
    let player = host(vm);
    player.broadcast = lists;
    let mut loose = std::mem::take(&mut player.loose);
    loose.retain(|id| player.has(*id));
    player.loose = loose;
    let alive = |id: Option<Id>| id.filter(|id| player.nodes[*id as usize].is_some());
    let (over, pressed) = (alive(player.mouse.over), alive(player.mouse.pressed));
    let focus = alive(player.focus);
    let button = alive(player.mouse.button);
    let click = player.mouse.last_click.filter(|(id, _)| alive(Some(*id)).is_some());
    (player.mouse.over, player.mouse.pressed, player.focus) = (over, pressed, focus);
    (player.mouse.last_click, player.mouse.button) = (click, button);
}

/// Notes an error that no script caught. The movie goes on, as in Flash.
pub fn report<T>(vm: &mut Vm, result: Res<T>) -> Res<()> {
    match result {
        Ok(_) => Ok(()),
        Err(Throw::Fatal(text)) => Err(Throw::Fatal(text)),
        Err(error) => {
            let text = vm.describe(error);
            let errors = &mut host(vm).errors;
            if errors.len() < 1000 {
                errors.push(text);
            }
            Ok(())
        }
    }
}

// ----- Loading -----

/// Adds the contents of a SWF file to a domain. Returns the file's number.
pub fn load(vm: &mut Vm, movie: Movie, domain: usize) -> Res<usize> {
    let mut scripts = Vec::new();
    for script in &movie.scripts {
        let unit = vm.load_abc(&script.data, domain)?;
        if !script.lazy {
            scripts.push((script.frame, unit));
        }
    }
    let player = host(vm);
    let mut characters = HashMap::new();
    for (id, character) in movie.characters {
        let item = match character {
            Character::Sprite(timeline) => Item::Sprite(Frames::new(timeline)),
            Character::Font(font) => {
                let face = Face::from_swf(Rc::from(font));
                player.fonts.borrow_mut().push(face.clone());
                Item::Font(face)
            }
            other => Item::Other(other),
        };
        characters.insert(id, item);
    }
    let index = player.libraries.len();
    let mut symbols = HashMap::new();
    for (id, name) in movie.symbols {
        let name = name.replace("::", ".");
        player.symbols.entry(name.clone()).or_default().push((index, id));
        symbols.insert(id, name);
    }
    player.libraries.push(Rc::new(Library {
        characters,
        drawings: RefCell::default(),
        pictures: RefCell::default(),
        tracks: RefCell::default(),
        stream: movie.stream,
        soundtrack: RefCell::default(),
        frame_rate: movie.frame_rate,
        timeline: Frames::with_scenes(movie.timeline, &movie.scenes, &movie.labels),
        symbols,
        grids: movie
            .grids
            .into_iter()
            .map(|(id, r)| (id, [r.x_min, r.y_min, r.x_max, r.y_max].map(|n| n as f32)))
            .collect(),
        scripts,
        domain,
        version: movie.version,
        size: movie.size,
        as3: movie.as3,
    }));
    Ok(index)
}

/// Runs the entry points that belong to one frame of a file.
pub fn run_scripts_of(vm: &mut Vm, library: usize, frame: usize) -> Res<()> {
    let library = host(vm).libraries[library].clone();
    for (_, unit) in library.scripts.iter().filter(|(f, _)| *f == frame) {
        let result = vm.run_unit(unit);
        report(vm, result)?;
    }
    Ok(())
}

/// Creates the main timeline of a file, without running its class yet.
pub fn new_root(vm: &mut Vm, library: usize) -> Id {
    let player = host(vm);
    let id = player.add(Kind::Clip);
    let frames = player.libraries[library].timeline.clone();
    let node = player.node_mut(id);
    node.library = library;
    node.clip = Some(Clip::new(frames));
    node.name = Some(Str::new("root1"));
    id
}

/// True for the main object of a loaded file.
fn is_root(player: &Player, id: Id) -> bool {
    player.root == Some(id) || player.node(id).info.is_some()
}

// ----- Creating objects -----

/// The display object behind a script object, made on first use.
pub fn node_of(vm: &mut Vm, value: &Value) -> Option<Id> {
    let object = value.object()?;
    match vm.get(object).native {
        Native::Host(id) => return Some(id),
        Native::None => {}
        _ => return None,
    }
    let class = vm.get(object).vt.class;
    if !vm.is_subclass(class, vm.native_class("DisplayObject")) {
        return None;
    }
    if host(vm).count() >= MAX_OBJECTS {
        return None;
    }
    let symbol = symbol_of(vm, class);
    let linked = symbol.and_then(|(library, id)| instantiate(vm, library, id));
    let id = linked.unwrap_or_else(|| {
        let is = |name: &str| vm.is_subclass(class, vm.native_class(name));
        let kind = if is("MovieClip") {
            Kind::Clip
        } else if is("TextField") {
            Kind::Text
        } else if is("SimpleButton") {
            Kind::Button
        } else if is("Bitmap") {
            Kind::Bitmap
        } else if is("DisplayObjectContainer") {
            Kind::Sprite
        } else {
            Kind::Shape
        };
        let library = symbol.map_or(0, |s| s.0);
        let is_root = symbol.is_some_and(|s| s.1 == 0);
        let player = host(vm);
        let id = player.add(kind);
        let fonts = player.fonts.clone();
        let node = player.node_mut(id);
        node.library = library;
        match kind {
            Kind::Text => node.text = Some(Box::new(TextBox::new(fonts))),
            Kind::Button => node.button = Some(Box::default()),
            _ => {}
        }
        if kind == Kind::Clip {
            let frames = match player.libraries.get(library) {
                Some(library) if is_root => library.timeline.clone(),
                _ => Frames::new(Vec::new()),
            };
            player.node_mut(id).clip = Some(Clip::new(frames));
        }
        id
    });
    vm.get_mut(object).native = Native::Host(id);
    let player = host(vm);
    player.node_mut(id).object = Some(object);
    name_instance(player, id);
    if player.node(id).kind == Kind::Clip {
        player.loose.push(id);
    }
    populate(vm, id);
    Some(id)
}

fn name_instance(player: &mut Player, id: Id) {
    if player.node(id).name.is_none() {
        player.instances += 1;
        let name = Str::from(format!("instance{}", player.instances));
        player.node_mut(id).name = Some(name);
    }
}

/// Artwork linked to a class or to one it extends.
pub fn symbol_of(vm: &mut Vm, class: ClassId) -> Option<(usize, u16)> {
    if let Some(known) = host(vm).class_symbols.get(&class) {
        return *known;
    }
    let mut current = Some(class);
    let mut found = None;
    while let Some(id) = current {
        let name = vm.qualified_name(id).replace("::", ".");
        for (library, character) in host(vm).symbols.get(&name).cloned().unwrap_or_default() {
            let domain = host(vm).libraries[library].domain;
            if let Ok(Some(value)) = vm.find_class(domain, &name)
                && vm.class_id(&value) == Some(id)
            {
                found = Some((library, character));
            }
        }
        if found.is_some() {
            break;
        }
        current = vm.class(id).base;
    }
    host(vm).class_symbols.insert(class, found);
    found
}

/// Creates an object from the artwork in a file, without its script side.
pub fn instantiate(vm: &mut Vm, library: usize, character: u16) -> Option<Id> {
    let player = host(vm);
    if player.count() >= MAX_PLACED {
        return None;
    }
    let source = player.libraries.get(library)?.clone();
    let item = source.characters.get(&character)?;
    let kind = match item {
        Item::Sprite(_) => Kind::Clip,
        Item::Font(_) => return None,
        Item::Other(other) => match other {
            Character::Shape(_) => Kind::Shape,
            Character::Morph(_) => Kind::Morph,
            Character::Bitmap(_) => Kind::Bitmap,
            Character::Text(_) => Kind::Label,
            Character::Field(_) => Kind::Text,
            Character::Button(_) => Kind::Button,
            _ => return None,
        },
    };
    let id = player.add(kind);
    let fonts = player.fonts.clone();
    let node = player.node_mut(id);
    node.library = library;
    node.character = character;
    node.grid = source.grids.get(&character).copied();
    match item {
        Item::Sprite(frames) => node.clip = Some(Clip::new(frames.clone())),
        Item::Other(Character::Bitmap(_)) => node.picture = source.picture(character),
        Item::Other(Character::Field(field)) => {
            node.text = Some(Box::new(TextBox::from_field(field, &source, fonts)));
        }
        Item::Other(Character::Button(parts)) => {
            node.button = Some(Box::default());
            for look in 0..4 {
                let sprite = host(vm).add(Kind::Sprite);
                let player = host(vm);
                let part = player.node_mut(sprite);
                (part.library, part.parent) = (library, Some(id));
                if let Some(button) = &mut player.node_mut(id).button {
                    button.looks[look] = Some(sprite);
                }
                for part in parts.iter().filter(|p| p.states >> look & 1 != 0) {
                    let inner = part.place.character.and_then(|c| source.characters.get(&c));
                    if matches!(inner, Some(Item::Other(Character::Button(_)))) {
                        continue;
                    }
                    put(vm, sprite, &part.place, 0);
                }
            }
            show_look(host(vm), id, 0);
        }
        _ => node.shape = source.drawing(character, 0),
    }
    Some(id)
}

/// Makes a button look up (0), pointed at (1) or pressed (2).
pub fn show_look(player: &mut Player, id: Id, look: usize) {
    let Some(button) = &mut player.node_mut(id).button else { return };
    button.now = look;
    let shown = button.looks[look];
    player.node_mut(id).children = shown.into_iter().collect();
}

/// Places the objects of a clip's first frame.
fn populate(vm: &mut Vm, id: Id) {
    let node = host(vm).node_mut(id);
    if !std::mem::replace(&mut node.populated, true) && node.clip.is_some() {
        apply_frame(vm, id, 0);
    }
}

/// The class that a file links to one of its characters.
pub fn linked_class(vm: &mut Vm, library: usize, character: u16) -> Res<Option<ClassId>> {
    let Some(library) = host(vm).libraries.get(library).cloned() else { return Ok(None) };
    let Some(name) = library.symbols.get(&character) else { return Ok(None) };
    let class = vm.find_class(library.domain, name)?;
    Ok(class.and_then(|c| vm.class_id(&c)))
}

fn class_for(vm: &mut Vm, id: Id) -> Res<ClassId> {
    let (library, character, kind, named) = {
        let node = host(vm).node(id);
        (node.library, node.character, node.kind, node.class.clone())
    };
    let default = vm.native_class(match kind {
        Kind::Shape => "Shape",
        Kind::Sprite => "Sprite",
        Kind::Clip | Kind::Stage => "MovieClip",
        Kind::Morph => "MorphShape",
        Kind::Bitmap => "Bitmap",
        Kind::Label => "StaticText",
        Kind::Text => "TextField",
        Kind::Button => "SimpleButton",
    });
    let mut class = None;
    if let Some(name) = named {
        let domain = host(vm).library(id).domain;
        class = vm.find_class(domain, &name)?.and_then(|c| vm.class_id(&c));
    } else if character > 0 || is_root(host(vm), id) {
        class = linked_class(vm, library, character)?;
        let sprite = vm.native_class("Sprite");
        if let Some(wrong) = class.filter(|c| character == 0 && !vm.is_subclass(*c, sprite)) {
            let name = vm.qualified_name(wrong);
            vm.output.push(format!(
                "TypeError: Error #2023: Class {name}$ must inherit from Sprite to link to the root."
            ));
        }
    }
    let base = vm.native_class("DisplayObject");
    Ok(class.filter(|c| vm.is_subclass(*c, base)).unwrap_or(default))
}

/// Gives an object its script side, runs its constructor and announces it.
pub fn construct(vm: &mut Vm, id: Id) -> Res<()> {
    let class = match class_for(vm, id) {
        Ok(class) => class,
        Err(error) => {
            report::<()>(vm, Err(error))?;
            vm.native_class("MovieClip")
        }
    };
    let object = vm.alloc(class);
    vm.get_mut(object).native = Native::Host(id);
    let player = host(vm);
    player.node_mut(id).object = Some(object);
    name_instance(player, id);
    populate(vm, id);
    let this = Value::Object(object);
    let result = vm.construct_on(class, &this, &[]);
    report(vm, result)?;
    construct_children(vm, id)?;
    let named = host(vm).node(id).name.clone().filter(|n| !n.starts_with("instance"));
    if let (Some(parent), Some(name)) = (parent_object(vm, id), named) {
        set_child_field(vm, &parent, &name, this.clone())?;
    }
    announce(vm, id)
}

fn parent_object(vm: &mut Vm, id: Id) -> Option<Value> {
    let player = host(vm);
    player.node(player.node(id).parent?).object.map(Value::Object)
}

/// Named objects on a timeline are also properties of their parent.
fn set_child_field(vm: &mut Vm, parent: &Value, name: &str, value: Value) -> Res<()> {
    let name = PropName::public(name);
    let dynamic = vm.vtable(parent).is_some_and(|t| t.dynamic);
    if dynamic || vm.has_trait(parent, &name) {
        let result = vm.set_property(parent, &name, value);
        report(vm, result)?;
    }
    Ok(())
}

/// Sends the events that follow from an object getting a parent.
fn announce(vm: &mut Vm, id: Id) -> Res<()> {
    if host(vm).node(id).parent.is_none() {
        return Ok(());
    }
    if let Some(object) = host(vm).node(id).object {
        events::send(vm, &Value::Object(object), "added", true)?;
    }
    if host(vm).on_stage(id) {
        send_down(vm, id, "addedToStage")?;
    }
    Ok(())
}

/// Sends an event to an object and everything inside it.
fn send_down(vm: &mut Vm, id: Id, kind: &str) -> Res<()> {
    if !host(vm).listened.contains(kind) {
        return Ok(());
    }
    if let Some(object) = host(vm).node(id).object {
        events::send(vm, &Value::Object(object), kind, false)?;
    }
    for child in host(vm).node(id).children.clone() {
        if host(vm).has(child) {
            send_down(vm, child, kind)?;
        }
    }
    Ok(())
}

pub fn construct_children(vm: &mut Vm, id: Id) -> Res<()> {
    for child in host(vm).node(id).children.clone() {
        construct_tree(vm, child)?;
    }
    Ok(())
}

pub fn construct_tree(vm: &mut Vm, id: Id) -> Res<()> {
    if host(vm).node(id).object.is_some() || !host(vm).library(id).as3 {
        populate(vm, id);
        construct_children(vm, id)
    } else {
        construct(vm, id)
    }
}

// ----- Parents and children -----

/// Moves an object to a place in a container. The caller checks for loops.
pub fn insert_child(vm: &mut Vm, parent: Id, child: Id, index: usize) -> Res<()> {
    let old = host(vm).node(child).parent;
    if let Some(old) = old
        && old != parent
    {
        remove_child(vm, child)?;
    }
    let player = host(vm);
    // Listeners may have moved it again in the meantime.
    if let Some(now) = player.node(child).parent {
        player.node_mut(now).children.retain(|c| *c != child);
    }
    let node = player.node_mut(child);
    node.parent = Some(parent);
    node.depth = 0;
    let children = &mut player.node_mut(parent).children;
    children.insert(index.min(children.len()), child);
    if old == Some(parent) { Ok(()) } else { announce(vm, child) }
}

pub fn remove_child(vm: &mut Vm, child: Id) -> Res<()> {
    if let Some(object) = host(vm).node(child).object {
        events::send(vm, &Value::Object(object), "removed", true)?;
    }
    if host(vm).on_stage(child) {
        send_down(vm, child, "removedFromStage")?;
    }
    let player = host(vm);
    if let Some(parent) = player.node_mut(child).parent.take() {
        player.node_mut(parent).children.retain(|c| *c != child);
    }
    player.node_mut(child).depth = 0;
    if player.node(child).object.is_none() {
        player.drop_node(child);
    }
    Ok(())
}

/// Removes an object because the timeline says so.
fn remove_placed(vm: &mut Vm, child: Id) {
    let named = host(vm).node(child).name.clone().filter(|n| !n.starts_with("instance"));
    let parent = parent_object(vm, child);
    let object = host(vm).node(child).object;
    // Errors in listeners were already reported, and a fatal one will show up
    // again as soon as the next script runs.
    let _ = remove_child(vm, child);
    if let (Some(parent), Some(name), Some(object)) = (parent, named, object) {
        let field = PropName::public(&name);
        if let Ok(current) = vm.get_property(&parent, &field)
            && current.object() == Some(object)
        {
            let _ = set_child_field(vm, &parent, &name, Value::Null);
        }
    }
}

// ----- Timelines -----

fn child_at(player: &Player, parent: Id, depth: u16) -> Option<Id> {
    player.node(parent).children.iter().copied().find(|c| player.node(*c).depth == depth)
}

/// Carries out the display list changes of one frame.
fn apply_frame(vm: &mut Vm, id: Id, frame: usize) {
    let Some(clip) = &host(vm).node(id).clip else { return };
    let frames = clip.frames.clone();
    for command in frames.commands.get(frame).into_iter().flatten() {
        match command {
            Command::Label(_) => {}
            Command::Remove(depth) => {
                if let Some(child) = child_at(host(vm), id, *depth) {
                    remove_placed(vm, child);
                }
            }
            Command::Place(place) => run_place(vm, id, place, frame),
            Command::Sound(start) => {
                let library = host(vm).node(id).library;
                sound::timeline(vm, library, start);
            }
            Command::Stream(_) => play_soundtrack(vm, id, frame),
        }
    }
}

fn play_soundtrack(vm: &mut Vm, id: Id, frame: usize) {
    let library = host(vm).library(id);
    if is_root(host(vm), id)
        && let Some((track, first)) = library.soundtrack()
    {
        let seconds = frame.saturating_sub(first) as f64 / library.frame_rate.max(1.0) as f64;
        sound::stream(vm, id, track, seconds);
    }
}

fn run_place(vm: &mut Vm, id: Id, place: &Place, frame: usize) {
    let existing = child_at(host(vm), id, place.depth);
    let mut place = place.clone();
    match (place.is_move, existing) {
        (true, Some(child)) => {
            let node = host(vm).node_mut(child);
            if place.character.is_none_or(|c| c == node.character) {
                if !node.scripted {
                    if let Some(matrix) = place.matrix {
                        node.matrix = matrix;
                        node.pose = None;
                    }
                    node.color = place.color.unwrap_or(node.color);
                }
                dress(host(vm), child, &place);
                return;
            }
            // A shape can turn into another shape and stay the same object.
            if let Some(character) = place.character
                && can_reshape(host(vm), child, character)
            {
                reshape(host(vm), child, character);
                place.character = None;
                run_place(vm, id, &place, frame);
                return;
            }
            let node = host(vm).node(child);
            place.matrix = place.matrix.or(Some(node.matrix));
            place.color = place.color.or(Some(node.color));
            place.clip_depth = place.clip_depth.or(node.clip_depth);
            if place.name.is_none() {
                place.name = node.name.as_ref().map(|n| n.to_string());
            }
            remove_placed(vm, child);
        }
        (false, Some(_)) => return,
        _ => {}
    }
    put(vm, id, &place, frame);
}

fn can_reshape(player: &Player, id: Id, character: u16) -> bool {
    player.node(id).kind == Kind::Shape && is_shape(&player.library(id), character)
}

fn is_shape(library: &Library, character: u16) -> bool {
    matches!(library.characters.get(&character), Some(Item::Other(Character::Shape(_))))
}

fn reshape(player: &mut Player, id: Id, character: u16) {
    let shape = player.library(id).drawing(character, 0);
    let node = player.node_mut(id);
    (node.character, node.shape) = (character, shape);
}

/// Applies the less common settings of a timeline to an object.
fn dress(player: &mut Player, id: Id, place: &Place) {
    if let Some(ratio) = place.ratio
        && player.node(id).kind == Kind::Morph
    {
        let library = player.library(id);
        let shape = library.drawing(player.node(id).character, ratio);
        player.node_mut(id).shape = shape;
    }
    let node = player.node_mut(id);
    if place.blend > 0 {
        node.blend = crate::filters::blend_name(place.blend);
    }
    if !place.filters.is_empty() {
        node.filters = place.filters.clone();
    }
    node.visible = place.visible.unwrap_or(node.visible);
}

/// Adds a new object to a timeline.
fn put(vm: &mut Vm, parent: Id, place: &Place, frame: usize) {
    let named = place.class.as_ref().and_then(|name| {
        let library = host(vm).library(parent);
        library.symbols.iter().find(|(_, n)| *n == name).map(|(id, _)| *id)
    });
    let Some(character) = place.character.or(named) else { return };
    if host(vm).nesting(parent) >= MAX_NESTING {
        return;
    }
    let library = host(vm).node(parent).library;
    let Some(id) = instantiate(vm, library, character) else { return };
    let player = host(vm);
    let node = player.node_mut(id);
    node.parent = Some(parent);
    node.depth = place.depth;
    node.placed = frame;
    node.matrix = place.matrix.unwrap_or_default();
    node.color = place.color.unwrap_or_default();
    node.clip_depth = place.clip_depth;
    node.name = place.name.as_ref().map(|n| Str::new(n));
    node.class = place.class.clone();
    dress(player, id, place);
    let children = &player.node(parent).children;
    let above = children.iter().position(|c| player.node(*c).depth > place.depth);
    let at = above.unwrap_or(children.len());
    player.node_mut(parent).children.insert(at, id);
}

/// Jumps to a frame, keeping objects that are the same in both places.
fn seek(vm: &mut Vm, id: Id, target: usize) {
    let Some(clip) = &mut host(vm).node_mut(id).clip else { return };
    clip.frame = target;
    clip.queued = true;
    let frames = clip.frames.clone();
    sound::stop_stream(vm, id);
    let library = host(vm).library(id);
    let mut state: HashMap<u16, (Place, usize)> = HashMap::new();
    for (frame, commands) in frames.commands.iter().enumerate().take(target + 1) {
        for command in commands {
            match command {
                Command::Label(_) | Command::Sound(_) | Command::Stream(_) => {}
                Command::Remove(depth) => {
                    state.remove(depth);
                }
                Command::Place(place) => match (place.is_move, state.get_mut(&place.depth)) {
                    (true, Some((old, placed))) => {
                        if place.character.is_some_and(|c| Some(c) != old.character) {
                            let shape =
                                |c: Option<u16>| c.is_some_and(|c| is_shape(&library, c));
                            if !shape(old.character) || !shape(place.character) {
                                *placed = frame;
                            }
                            old.character = place.character;
                        }
                        old.matrix = place.matrix.or(old.matrix);
                        old.color = place.color.or(old.color);
                        old.clip_depth = place.clip_depth.or(old.clip_depth);
                        old.ratio = place.ratio.or(old.ratio);
                        old.visible = place.visible.or(old.visible);
                        if place.blend > 0 {
                            old.blend = place.blend;
                        }
                        if !place.filters.is_empty() {
                            old.filters = place.filters.clone();
                        }
                        if place.name.is_some() {
                            old.name = place.name.clone();
                        }
                    }
                    (false, None) => {
                        state.insert(place.depth, (place.clone(), frame));
                    }
                    _ => {}
                },
            }
        }
    }
    for child in host(vm).node(id).children.clone() {
        let player = host(vm);
        if !player.has(child) || player.node(child).depth == 0 {
            continue;
        }
        let node = player.node(child);
        let wanted = state.get(&node.depth).filter(|(_, placed)| *placed == node.placed);
        let wanted = wanted.and_then(|(place, _)| place.character);
        match wanted {
            Some(character) if character == node.character => {}
            Some(character) if can_reshape(player, child, character) => {
                reshape(player, child, character);
            }
            _ => {
                remove_placed(vm, child);
                continue;
            }
        }
        let node = player.node_mut(child);
        if let Some((place, _)) = state.remove(&node.depth) {
            if !node.scripted {
                node.matrix = place.matrix.unwrap_or_default();
                node.pose = None;
                node.color = place.color.unwrap_or_default();
            }
            dress(player, child, &Place { ratio: place.ratio.or(Some(0)), ..place });
        }
    }
    let mut new: Vec<_> = state.into_values().collect();
    new.sort_by_key(|(place, _)| place.depth);
    for (place, frame) in new {
        put(vm, id, &place, frame);
    }
}

/// Whether a script of this clip is running, which delays its jumps.
pub fn is_running(vm: &mut Vm, id: Id) -> bool {
    host(vm).node(id).clip.as_ref().is_some_and(|c| c.running)
}

pub fn set_playing(vm: &mut Vm, id: Id, playing: bool) {
    if let Some(clip) = &mut host(vm).node_mut(id).clip {
        clip.playing = playing;
        clip.play_flag |= playing;
    }
    if !playing {
        sound::stop_stream(vm, id);
    }
}

/// A script asks a clip to go to a frame.
pub fn goto(vm: &mut Vm, id: Id, frame: usize, play: bool) -> Res<()> {
    let Some(clip) = &mut host(vm).node_mut(id).clip else { return Ok(()) };
    let frame = frame.min(clip.frames.len() - 1);
    if clip.running {
        clip.goto = Some((frame, play));
        return Ok(());
    }
    set_playing(vm, id, play);
    let Some(clip) = &host(vm).node(id).clip else { return Ok(()) };
    if frame == clip.frame {
        return Ok(());
    }
    seek(vm, id, frame);
    construct_children(vm, id)?;
    if host(vm).library(id).version > 9 {
        events::broadcast(vm, "frameConstructed")?;
        if host(vm).has(id) {
            run_frame_scripts(vm, id)?;
        }
        return events::broadcast(vm, "exitFrame");
    }
    run_frame_scripts(vm, id)
}

// ----- Frames -----

/// Moves every playing clip to its next frame.
fn enter(vm: &mut Vm, id: Id) {
    for child in host(vm).node(id).children.clone().into_iter().rev() {
        if host(vm).has(child) {
            enter(vm, child);
        }
    }
    let Some(clip) = &mut host(vm).node_mut(id).clip else { return };
    let count = clip.frames.len();
    if !clip.playing || !clip.settled || count < 2 {
        return;
    }
    let next = clip.frame + 1;
    if next == count {
        seek(vm, id, 0);
        return;
    }
    // Objects that go away still see the old frame number.
    let frames = clip.frames.clone();
    for command in frames.commands.get(next).into_iter().flatten() {
        if let Command::Remove(depth) = command
            && let Some(child) = child_at(host(vm), id, *depth)
        {
            remove_placed(vm, child);
        }
    }
    let Some(clip) = &mut host(vm).node_mut(id).clip else { return };
    clip.frame = next;
    clip.queued = true;
    if is_root(host(vm), id) {
        let library = host(vm).node(id).library;
        if let Err(error) = run_scripts_of(vm, library, next) {
            let text = vm.describe(error);
            host(vm).errors.push(text);
        }
    }
    apply_frame(vm, id, next);
}

/// Runs waiting frame scripts, parents before children.
fn run_frame_scripts(vm: &mut Vm, id: Id) -> Res<()> {
    let node = host(vm).node_mut(id);
    if let Some(clip) = &mut node.clip {
        clip.settled = true;
        if std::mem::take(&mut clip.queued)
            && !clip.running
            && let Some(script) = clip.scripts.get(&clip.frame).cloned()
        {
            clip.running = true;
            let this = node.object.map_or(Value::Null, Value::Object);
            let result = vm.call_value(&script, &this, &[]);
            report(vm, result)?;
            if !host(vm).has(id) {
                return Ok(());
            }
            if let Some(clip) = &mut host(vm).node_mut(id).clip {
                clip.running = false;
                if let Some((frame, play)) = clip.goto.take() {
                    goto(vm, id, frame, play)?;
                }
            }
        }
    }
    for child in host(vm).node(id).children.clone() {
        if host(vm).has(child) {
            run_frame_scripts(vm, child)?;
        }
    }
    Ok(())
}

/// The outermost containers of everything that plays without being on stage.
fn loose_clips(vm: &mut Vm) -> Vec<Id> {
    let player = host(vm);
    let mut seen = HashSet::new();
    let alive = player.loose.iter().filter(|id| player.has(**id));
    let tops = alive.filter_map(|id| player.ancestors(*id).last());
    tops.filter(|id| *id != player.stage && seen.insert(*id)).collect()
}

/// Plays one frame of everything.
pub fn run_frame(vm: &mut Vm) -> Res<()> {
    crate::loader::run(vm)?;
    let stage = host(vm).stage;
    let first = !std::mem::replace(&mut host(vm).loaded, true);
    enter(vm, stage);
    for id in loose_clips(vm) {
        enter(vm, id);
    }
    events::broadcast(vm, "enterFrame")?;
    construct_children(vm, stage)?;
    for id in loose_clips(vm) {
        construct_children(vm, id)?;
    }
    events::broadcast(vm, "frameConstructed")?;
    run_frame_scripts(vm, stage)?;
    for id in loose_clips(vm) {
        run_frame_scripts(vm, id)?;
    }
    events::broadcast(vm, "exitFrame")?;
    if first && let Some(info) = host(vm).kept.get("loaderInfo").cloned() {
        events::send(vm, &info, "init", false)?;
        events::send(vm, &info, "complete", false)?;
    }
    for info in std::mem::take(&mut host(vm).opened) {
        events::send(vm, &info, "init", false)?;
        events::send(vm, &info, "complete", false)?;
    }
    if std::mem::take(&mut host(vm).invalidated) {
        events::broadcast(vm, "render")?;
    }
    Ok(())
}

//! The display list: what is on stage, how timelines change it, and the order
//! in which each frame happens.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rp_avm2::vm::{ClassId, HostHooks};
use rp_avm2::{Native, Obj, PropName, Res, Str, Throw, Value, Vm};
use rp_swf::{ColorTransform, Command, Matrix, Movie, Place};

use crate::events;
use crate::geom::{apply_bounds, concat, invert};
use crate::graphics::Canvas;
use crate::shapes::{Drawing, merge};
use crate::time::Timer;

/// Number of a display object.
pub type Id = u32;

/// Sprites can contain sprites, so a tiny file can ask for billions of
/// objects. Anything past these limits is not created.
const MAX_OBJECTS: usize = 200_000;
const MAX_PLACED: usize = 50_000;
const MAX_NESTING: usize = 64;

/// One loaded SWF file.
pub struct Library {
    pub characters: HashMap<u16, Item>,
    pub timeline: Rc<Frames>,
    pub symbols: HashMap<u16, String>,
    /// Entry points to run when the main timeline reaches a frame.
    pub scripts: Vec<(usize, Rc<rp_avm2::vm::Unit>)>,
    pub domain: usize,
    pub version: u8,
    /// Unpacked size in bytes.
    pub size: usize,
    pub as3: bool,
}

pub enum Item {
    Shape(Rc<Drawing>),
    Sprite(Rc<Frames>),
}

pub struct Frames {
    pub commands: Vec<Vec<Command>>,
    pub labels: Vec<(usize, Str)>,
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
        Rc::new(Self { commands, labels })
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
    pub graphics: Option<Box<Canvas>>,
    pub graphics_object: Option<Obj>,
    pub clip: Option<Box<Clip>>,
    pub mouse_enabled: bool,
    pub mouse_children: bool,
    populated: bool,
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
    pub scripts: HashMap<usize, Value>,
    /// The script of this frame has not run yet.
    pub queued: bool,
    /// Has been through a whole frame, so it may move on to the next one.
    settled: bool,
    running: bool,
    /// Requested by a script of this clip that is still running.
    goto: Option<usize>,
}

impl Clip {
    pub fn new(frames: Rc<Frames>) -> Box<Self> {
        Box::new(Self {
            frames,
            frame: 0,
            playing: true,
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
    /// Movie clips made by scripts. They play even when not on stage.
    loose: Vec<Id>,
    pub broadcast: HashMap<Str, Vec<Obj>>,
    /// Every event type that something has ever listened for.
    pub listened: HashSet<Str>,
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
    pub errors: Vec<String>,
    pub invalidated: bool,
    /// Objects the player itself needs, by name.
    pub kept: HashMap<&'static str, Value>,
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
            broadcast: HashMap::new(),
            listened: HashSet::new(),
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
            errors: Vec::new(),
            invalidated: false,
            kept: HashMap::new(),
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
            for child in node.children {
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
        self.ancestors(id).fold(Matrix::default(), |m, id| concat(self.node(id).matrix, m))
    }

    /// Bounds of an object and its children after applying a matrix, in twips.
    pub fn bounds(&self, id: Id, matrix: Matrix) -> Option<[f32; 4]> {
        let node = self.node(id);
        let mut all = self.own_bounds(id).map(|b| apply_bounds(matrix, b));
        for child in &node.children {
            let matrix = concat(matrix, self.node(*child).matrix);
            if let Some(new) = self.bounds(*child, matrix) {
                all = Some(all.map_or(new, |old| merge(old, new)));
            }
        }
        all
    }

    /// Bounds of what the object itself draws, in its own space.
    pub fn own_bounds(&self, id: Id) -> Option<[f32; 4]> {
        let node = self.node(id);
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
        let (x, y) = crate::geom::apply(invert(node.matrix), x, y);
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
        if self.covers(id, x, y) {
            return if node.kind == Kind::Shape { Some(None) } else { itself };
        }
        if node.kind == Kind::Shape { below } else { None }
    }

    /// Object under the mouse, or the stage.
    pub fn under_mouse(&self) -> Id {
        let (x, y) = (self.mouse.x as f32 * 20.0, self.mouse.y as f32 * 20.0);
        let children = &self.node(self.stage).children;
        let found = children.iter().rev().find_map(|c| self.pick(*c, x, y, (x, y)).flatten());
        found.unwrap_or(self.stage)
    }
}

pub const HOOKS: HostHooks = HostHooks { visit, free };

fn visit(host: &dyn Any, id: u32, found: &mut dyn FnMut(&Value)) {
    let Some(player) = host.downcast_ref::<Player>() else { return };
    if !player.has(id) {
        return;
    }
    let node = player.node(id);
    let related = node.parent.iter().chain(&node.children).chain(&node.mask).chain(&node.masks);
    for other in related.filter(|o| player.has(**o)) {
        match player.node(*other).object {
            Some(object) => found(&Value::Object(object)),
            // Objects made for older movies have no script side of their own,
            // but something below them might.
            None if Some(*other) != node.parent => visit(host, *other, found),
            None => {}
        }
    }
    if let Some(object) = node.graphics_object {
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
    let click = player.mouse.last_click.filter(|(id, _)| alive(Some(*id)).is_some());
    (player.mouse.over, player.mouse.pressed, player.focus) = (over, pressed, focus);
    player.mouse.last_click = click;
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

/// Adds the contents of a SWF file. Returns its number.
pub fn load(vm: &mut Vm, movie: Movie, parent_domain: usize) -> Res<usize> {
    let domain = vm.new_domain(parent_domain);
    let mut scripts = Vec::new();
    for script in &movie.scripts {
        let unit = vm.load_abc(&script.data, domain)?;
        if !script.lazy {
            scripts.push((script.frame, unit));
        }
    }
    let characters = movie
        .characters
        .into_iter()
        .map(|(id, character)| {
            let item = match character {
                rp_swf::Character::Shape(shape) => Item::Shape(Rc::new(Drawing::new(&shape))),
                rp_swf::Character::Sprite(timeline) => Item::Sprite(Frames::new(timeline)),
            };
            (id, item)
        })
        .collect();
    let player = host(vm);
    let index = player.libraries.len();
    let mut symbols = HashMap::new();
    for (id, name) in movie.symbols {
        let name = name.replace("::", ".");
        player.symbols.entry(name.clone()).or_default().push((index, id));
        symbols.insert(id, name);
    }
    player.libraries.push(Rc::new(Library {
        characters,
        timeline: Frames::new(movie.timeline),
        symbols,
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
        } else if is("DisplayObjectContainer") {
            Kind::Sprite
        } else {
            Kind::Shape
        };
        let library = symbol.map_or(0, |s| s.0);
        let is_root = symbol.is_some_and(|s| s.1 == 0);
        let player = host(vm);
        let id = player.add(kind);
        player.node_mut(id).library = library;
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
fn symbol_of(vm: &mut Vm, class: ClassId) -> Option<(usize, u16)> {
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
    let id = match source.characters.get(&character)? {
        Item::Shape(drawing) => {
            let id = player.add(Kind::Shape);
            player.node_mut(id).shape = Some(drawing.clone());
            id
        }
        Item::Sprite(frames) => {
            let id = player.add(Kind::Clip);
            player.node_mut(id).clip = Some(Clip::new(frames.clone()));
            id
        }
    };
    let node = player.node_mut(id);
    node.library = library;
    node.character = character;
    Some(id)
}

/// Places the objects of a clip's first frame.
fn populate(vm: &mut Vm, id: Id) {
    let node = host(vm).node_mut(id);
    if !std::mem::replace(&mut node.populated, true) && node.clip.is_some() {
        apply_frame(vm, id, 0);
    }
}

fn class_for(vm: &mut Vm, id: Id) -> Res<ClassId> {
    let (library, character, kind) = {
        let player = host(vm);
        let node = player.node(id);
        (player.library(id), node.character, node.kind)
    };
    let default = vm.native_class(match kind {
        Kind::Shape => "Shape",
        Kind::Sprite => "Sprite",
        Kind::Clip | Kind::Stage => "MovieClip",
    });
    let is_root = host(vm).root == Some(id);
    if (character > 0 || is_root)
        && let Some(name) = library.symbols.get(&character)
        && let Some(value) = vm.find_class(library.domain, name)?
        && let Some(class) = vm.class_id(&value)
        && vm.is_subclass(class, vm.native_class("DisplayObject"))
    {
        return Ok(class);
    }
    Ok(default)
}

/// Gives an object its script side, runs its constructor and announces it.
fn construct(vm: &mut Vm, id: Id) -> Res<()> {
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

fn construct_tree(vm: &mut Vm, id: Id) -> Res<()> {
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
        }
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
                return;
            }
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

/// Adds a new object to a timeline.
fn put(vm: &mut Vm, parent: Id, place: &Place, frame: usize) {
    let Some(character) = place.character else { return };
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
    let mut state: HashMap<u16, (Place, usize)> = HashMap::new();
    for (frame, commands) in frames.commands.iter().enumerate().take(target + 1) {
        for command in commands {
            match command {
                Command::Label(_) => {}
                Command::Remove(depth) => {
                    state.remove(depth);
                }
                Command::Place(place) => match (place.is_move, state.get_mut(&place.depth)) {
                    (true, Some((old, placed))) => {
                        if place.character.is_some_and(|c| Some(c) != old.character) {
                            old.character = place.character;
                            *placed = frame;
                        }
                        old.matrix = place.matrix.or(old.matrix);
                        old.color = place.color.or(old.color);
                        old.clip_depth = place.clip_depth.or(old.clip_depth);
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
        let node = player.node_mut(child);
        let same = state.get(&node.depth).is_some_and(|(place, placed)| {
            *placed == node.placed && place.character == Some(node.character)
        });
        if !same {
            remove_placed(vm, child);
            continue;
        }
        if let Some((place, _)) = state.remove(&node.depth)
            && !node.scripted
        {
            node.matrix = place.matrix.unwrap_or_default();
            node.pose = None;
            node.color = place.color.unwrap_or_default();
        }
    }
    let mut new: Vec<_> = state.into_values().collect();
    new.sort_by_key(|(place, _)| place.depth);
    for (place, frame) in new {
        put(vm, id, &place, frame);
    }
}

/// A script asks a clip to go to a frame.
pub fn goto(vm: &mut Vm, id: Id, frame: usize) -> Res<()> {
    let Some(clip) = &mut host(vm).node_mut(id).clip else { return Ok(()) };
    let frame = frame.min(clip.frames.len() - 1);
    if clip.running {
        clip.goto = Some(frame);
        return Ok(());
    }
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
    clip.frame = next;
    clip.queued = true;
    if host(vm).root == Some(id) {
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
                if let Some(frame) = clip.goto.take() {
                    goto(vm, id, frame)?;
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

/// Clips made by scripts that are not inside anything.
fn loose_clips(vm: &mut Vm) -> Vec<Id> {
    let player = host(vm);
    let free = |id: &&Id| player.has(**id) && player.node(**id).parent.is_none();
    player.loose.iter().filter(free).copied().collect()
}

/// Plays one frame of everything.
pub fn run_frame(vm: &mut Vm) -> Res<()> {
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
    if std::mem::take(&mut host(vm).invalidated) {
        events::broadcast(vm, "render")?;
    }
    Ok(())
}

//! Plays SWF files: the display list, events and drawing.

mod bitmap;
mod display;
mod events;
mod extras;
mod face;
mod field;
mod filters;
mod geom;
mod graphics;
mod input;
mod layout;
mod loader;
mod scene;
mod shapes;
mod sound;
mod stage;
mod system;
mod time;

use std::sync::Arc;
use std::time::{Duration, Instant};

use rp_avm2::{Res, Vm, builtins};
use rp_core::{Error, Input, Machine, Result, meter};
use rp_swf::Movie;
use stage::{Id, Player, host, player};
use tiny_skia::Transform;

const TWIPS: f32 = 20.0;
const MAX_STAGE: usize = 4096;
/// Paints a shape on a transparent picture of `width` by `height` pixels, for
/// programs that make them. A pixel of the shape becomes `scale` pixels, and its
/// middle goes to `origin`. Returns red, green, blue and alpha, with the colours
/// multiplied by alpha.
pub fn paint_shape(shape: &rp_swf::Shape, width: u32, height: u32, scale: f32, origin: (f32, f32)) -> Option<Vec<u8>> {
    let mut pixels = tiny_skia::Pixmap::new(width, height)?;
    let view = Transform::from_row(scale / TWIPS, 0.0, 0.0, scale / TWIPS, origin.0, origin.1);
    let drawing = shapes::Drawing::new(shape, &|_| None);
    drawing.draw(&mut pixels.as_mut(), view, rp_swf::ColorTransform::default(), None, &[]);
    Some(pixels.take())
}

/// Longest a script may keep the player busy, as in Flash.
const TIME_LIMIT: Duration = Duration::from_secs(15);

pub struct Flash {
    vm: Vm,
    root: Id,
    view: Transform,
    size: (usize, usize),
    pixels: Vec<u32>,
}

impl Flash {
    pub fn new(movie: Movie) -> Result<Self> {
        Self::with_saves(movie, loader::Saves::new())
    }

    /// Starts a game that finds what it saved before.
    pub fn with_saves(movie: Movie, saves: loader::Saves) -> Result<Self> {
        let size = movie.stage;
        let pixels = |min: i32, max: i32| (max as f32 - min as f32) / TWIPS;
        let width = pixels(size.x_min, size.x_max).ceil() as usize;
        let height = pixels(size.y_min, size.y_max).ceil() as usize;
        if !(1..=MAX_STAGE).contains(&width) || !(1..=MAX_STAGE).contains(&height) {
            return Err(Error::new(format!("unsupported stage size {width} x {height}")));
        }
        let rate = if movie.frame_rate > 0.0 { movie.frame_rate.clamp(1.0, 120.0) } else { 12.0 };

        let mut vm = Vm::new();
        vm.host =
            Box::new(Player::new(width as f64, height as f64, rate as f64, movie.background));
        vm.hooks = Some(stage::HOOKS);
        host(&mut vm).saves = saves;
        events::register(&mut vm);
        geom::register(&mut vm);
        graphics::register(&mut vm);
        display::register(&mut vm);
        bitmap::register(&mut vm);
        filters::register(&mut vm);
        field::register(&mut vm);
        loader::register(&mut vm);
        sound::register(&mut vm);
        time::register(&mut vm);
        system::register(&mut vm);
        extras::register(&mut vm);
        let functions = [builtins::FUNCTIONS, time::FUNCTIONS, system::FUNCTIONS, extras::FUNCTIONS].concat();
        let constants = builtins::constants(&mut vm);
        vm.publish(&functions, &constants);
        display::start(&mut vm);
        vm.deadline = Some(Instant::now() + TIME_LIMIT);

        let root = start(&mut vm, movie).map_err(|e| Error::new(vm.describe(e)))?;
        Ok(Self {
            vm,
            root,
            view: Transform::from_scale(1.0 / TWIPS, 1.0 / TWIPS)
                .pre_translate(-size.x_min as f32, -size.y_min as f32),
            size: (width, height),
            pixels: vec![0; width * height],
        })
    }

    /// Number of objects currently on stage, including those inside sprites.
    pub fn object_count(&self) -> usize {
        let player = player(&self.vm);
        let mut pending = vec![self.root];
        let mut count = 0;
        while let Some(id) = pending.pop() {
            let children = &player.node(id).children;
            count += children.len();
            pending.extend(children);
        }
        count
    }

    /// Takes the lines printed by scripts since the last call.
    pub fn take_output(&mut self) -> Vec<String> {
        std::mem::take(&mut self.vm.output)
    }

    /// Takes the script errors that nothing handled.
    pub fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut host(&mut self.vm).errors)
    }

    /// Handles input without running a frame.
    pub fn send_input(&mut self, input: &Input) -> Result<()> {
        self.vm.deadline = Some(Instant::now() + TIME_LIMIT);
        let result = input::handle(&mut self.vm, input);
        result.map_err(|e| Error::new(self.vm.describe(e)))
    }

    /// Runs a frame without drawing it.
    pub fn run_scripts(&mut self, input: &Input) -> Result<()> {
        self.vm.deadline = Some(Instant::now() + TIME_LIMIT);
        let result = self.step(input);
        result.map_err(|e| Error::new(self.vm.describe(e)))?;
        let _span = meter::part("clean up memory");
        stage::collect(&mut self.vm);
        Ok(())
    }

    fn step(&mut self, input: &Input) -> Res<()> {
        let _span = meter::part("events, timelines and sound");
        let vm = &mut self.vm;
        input::handle(vm, input)?;
        stage::run_frame(vm)?;
        let elapsed = 1000.0 / host(vm).frame_rate;
        sound::advance(vm, elapsed)?;
        time::advance(vm, elapsed)
    }
}

fn start(vm: &mut Vm, movie: Movie) -> Res<Id> {
    let domain = vm.new_domain(0);
    let library = stage::load(vm, movie, domain)?;
    stage::run_scripts_of(vm, library, 0)?;
    let root = stage::new_root(vm, library);
    host(vm).root = Some(root);
    loader::start(vm, library);
    let stage = host(vm).stage;
    host(vm).node_mut(root).parent = Some(stage);
    host(vm).node_mut(stage).children.push(root);
    Ok(root)
}

impl Machine for Flash {
    fn size(&self) -> (usize, usize) {
        self.size
    }

    fn frame_rate(&self) -> f64 {
        player(&self.vm).frame_rate
    }

    fn run_frame(&mut self, input: &Input) -> Result<()> {
        self.run_scripts(input)?;
        self.scene().paint(self.size.0, self.size.1, &mut self.pixels);
        Ok(())
    }

    fn advance(&mut self, input: &Input) -> Result<()> {
        self.run_scripts(input)
    }

    fn handle_input(&mut self, input: &Input) -> Result<()> {
        self.send_input(input)
    }

    fn framebuffer(&self) -> &[u32] {
        &self.pixels
    }

    fn scene(&self) -> Arc<dyn rp_core::Scene> {
        let _span = meter::part("list what to draw");
        Arc::new(scene::Scene::new(player(&self.vm), self.size, self.view))
    }

    fn saves(&mut self, closing: bool) -> Vec<(String, Vec<u8>)> {
        if closing {
            self.vm.deadline = Some(Instant::now() + TIME_LIMIT);
            if let Err(error) = loader::save_all(&mut self.vm) {
                let error = self.vm.describe(error);
                host(&mut self.vm).errors.push(error);
            }
        }
        let player = host(&mut self.vm);
        let names = std::mem::take(&mut player.unsaved);
        let file = |name: String| player.saves.get(&name).cloned().map(|file| (name, file));
        names.into_iter().filter_map(file).collect()
    }

    fn sound(&mut self) -> Option<Box<dyn rp_core::Sound>> {
        Some(Box::new(host(&mut self.vm).mixer.output()))
    }

    fn messages(&mut self) -> Vec<String> {
        let mut all = self.take_output();
        all.extend(self.take_errors().into_iter().map(|e| format!("Script error: {e}")));
        all
    }
}

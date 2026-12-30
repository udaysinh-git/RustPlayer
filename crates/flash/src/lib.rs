//! Plays SWF timelines. Scripts can run on their own, but cannot control what is
//! on screen yet.

pub mod script;
mod shapes;

use std::collections::{BTreeMap, HashMap};

use rp_core::{Error, Input, Machine, Result};
use rp_swf::{Character, ColorTransform, Command, Matrix, Movie, Place, Timeline};
use shapes::Drawing;
use tiny_skia::{Color, Pixmap, Transform};

const TWIPS: f32 = 20.0;
const MAX_STAGE: usize = 4096;
/// Sprites can contain sprites, so a tiny file can ask for billions of
/// objects. Anything past these limits is not created.
const MAX_OBJECTS: usize = 20_000;
const MAX_NESTING: usize = 64;

type Characters = HashMap<u16, Item>;

enum Item {
    Shape(Drawing),
    Sprite(Timeline),
}

pub struct Flash {
    characters: Characters,
    timeline: Timeline,
    root: Clip,
    started: bool,
    frame_rate: f64,
    background: Color,
    view: Transform,
    canvas: Pixmap,
    pixels: Vec<u32>,
}

/// A playing timeline: the main movie or a sprite inside it.
#[derive(Default)]
struct Clip {
    frame: usize,
    /// Keyed by depth, so iterating goes from back to front.
    objects: BTreeMap<u16, Object>,
}

struct Object {
    character: u16,
    matrix: Matrix,
    color: ColorTransform,
    is_mask: bool,
    /// Present when the character is a sprite.
    clip: Option<Clip>,
}

impl Flash {
    pub fn new(movie: Movie) -> Result<Self> {
        let stage = movie.stage;
        let pixels = |min: i32, max: i32| (max as f32 - min as f32) / TWIPS;
        let width = pixels(stage.x_min, stage.x_max).ceil() as usize;
        let height = pixels(stage.y_min, stage.y_max).ceil() as usize;
        if !(1..=MAX_STAGE).contains(&width) || !(1..=MAX_STAGE).contains(&height) {
            return Err(Error::new(format!("unsupported stage size {width} x {height}")));
        }
        let canvas = Pixmap::new(width as u32, height as u32)
            .ok_or_else(|| Error::new("cannot create the stage"))?;
        let characters: Characters = movie
            .characters
            .into_iter()
            .map(|(id, character)| {
                let item = match character {
                    Character::Shape(shape) => Item::Shape(Drawing::new(&shape)),
                    Character::Sprite(timeline) => Item::Sprite(timeline),
                };
                (id, item)
            })
            .collect();
        let [r, g, b, _] = movie.background;
        let mut flash = Self {
            characters,
            timeline: movie.timeline,
            root: Clip::default(),
            started: false,
            frame_rate: if movie.frame_rate > 0.0 {
                movie.frame_rate.clamp(1.0, 120.0) as f64
            } else {
                12.0
            },
            background: Color::from_rgba8(r, g, b, 255),
            view: Transform::from_scale(1.0 / TWIPS, 1.0 / TWIPS)
                .pre_translate(-stage.x_min as f32, -stage.y_min as f32),
            canvas,
            pixels: vec![0; width * height],
        };
        flash.draw();
        Ok(flash)
    }

    /// Number of objects currently on stage, including those inside sprites.
    pub fn object_count(&self) -> usize {
        self.root.count()
    }

    fn draw(&mut self) {
        self.canvas.fill(self.background);
        self.root.draw(&self.characters, &mut self.canvas, self.view, ColorTransform::default());
        for (out, pixel) in self.pixels.iter_mut().zip(self.canvas.pixels()) {
            *out = (pixel.red() as u32) << 16 | (pixel.green() as u32) << 8 | pixel.blue() as u32;
        }
    }
}

impl Machine for Flash {
    fn size(&self) -> (usize, usize) {
        (self.canvas.width() as usize, self.canvas.height() as usize)
    }

    fn frame_rate(&self) -> f64 {
        self.frame_rate
    }

    fn run_frame(&mut self, _input: Input) -> Result<()> {
        let mut budget = MAX_OBJECTS.saturating_sub(self.root.count());
        if self.started {
            self.root.advance(&self.timeline, &self.characters, &mut budget, 0);
        } else {
            self.started = true;
            self.root.run_commands(&self.timeline, &self.characters, &mut budget, 0);
        }
        self.draw();
        Ok(())
    }

    fn framebuffer(&self) -> &[u32] {
        &self.pixels
    }
}

impl Clip {
    fn count(&self) -> usize {
        self.objects.values().map(|o| 1 + o.clip.as_ref().map_or(0, Clip::count)).sum()
    }

    fn advance(&mut self, timeline: &Timeline, all: &Characters, budget: &mut usize, nesting: usize) {
        for object in self.objects.values_mut() {
            if let (Some(clip), Some(Item::Sprite(inner))) =
                (&mut object.clip, all.get(&object.character))
            {
                clip.advance(inner, all, budget, nesting + 1);
            }
        }
        if timeline.len() < 2 {
            return;
        }
        self.frame += 1;
        if self.frame < timeline.len() {
            self.run_commands(timeline, all, budget, nesting);
            return;
        }
        // Back to the first frame. Sprites that are still there keep playing
        // from where they were instead of starting over.
        self.frame = 0;
        let mut previous = std::mem::take(&mut self.objects);
        self.run_commands(timeline, all, budget, nesting);
        for (depth, object) in &mut self.objects {
            if let Some(old) = previous.remove(depth)
                && old.character == object.character
            {
                object.clip = old.clip;
            }
        }
    }

    fn run_commands(
        &mut self,
        timeline: &Timeline,
        all: &Characters,
        budget: &mut usize,
        nesting: usize,
    ) {
        for command in timeline.get(self.frame).into_iter().flatten() {
            match command {
                Command::Remove(depth) => {
                    self.objects.remove(depth);
                }
                Command::Place(place) => self.place(place, all, budget, nesting),
            }
        }
    }

    fn place(&mut self, place: &Place, all: &Characters, budget: &mut usize, nesting: usize) {
        let existing = self.objects.get_mut(&place.depth);
        let (mut matrix, mut color) = Default::default();
        match (place.is_move, existing) {
            (true, Some(object)) => {
                object.matrix = place.matrix.unwrap_or(object.matrix);
                object.color = place.color.unwrap_or(object.color);
                if place.character.is_none_or(|id| id == object.character) {
                    return;
                }
                (matrix, color) = (object.matrix, object.color);
            }
            (false, Some(_)) => return,
            _ => {}
        }
        let Some(character) = place.character else { return };
        let Some(item) = all.get(&character) else { return };
        if *budget == 0 || nesting >= MAX_NESTING {
            return;
        }
        *budget -= 1;
        let clip = match item {
            Item::Shape(_) => None,
            Item::Sprite(timeline) => {
                let mut clip = Clip::default();
                clip.run_commands(timeline, all, budget, nesting + 1);
                Some(clip)
            }
        };
        self.objects.insert(
            place.depth,
            Object {
                character,
                matrix: place.matrix.unwrap_or(matrix),
                color: place.color.unwrap_or(color),
                is_mask: place.clip_depth.is_some(),
                clip,
            },
        );
    }

    fn draw(&self, all: &Characters, canvas: &mut Pixmap, view: Transform, color: ColorTransform) {
        // Masks are not applied yet, so what they cover is drawn in full.
        for object in self.objects.values().filter(|o| !o.is_mask) {
            let view = view.pre_concat(shapes::transform(object.matrix));
            let color = combine(color, object.color);
            match (&object.clip, all.get(&object.character)) {
                (Some(clip), _) => clip.draw(all, canvas, view, color),
                (None, Some(Item::Shape(drawing))) => drawing.draw(canvas, view, color),
                _ => {}
            }
        }
    }
}

fn combine(outer: ColorTransform, inner: ColorTransform) -> ColorTransform {
    let mut result = ColorTransform::default();
    for i in 0..4 {
        result.multiply[i] = outer.multiply[i] * inner.multiply[i];
        result.add[i] = outer.multiply[i] * inner.add[i] + outer.add[i];
    }
    result
}

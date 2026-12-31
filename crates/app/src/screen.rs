//! Paints pictures on a thread of its own, so that scripts never wait for them.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use rp_core::Scene;

use crate::Result;

struct Job {
    scene: Arc<dyn Scene>,
    size: (usize, usize),
    pixels: Vec<u32>,
}

pub struct Picture {
    pub pixels: Vec<u32>,
    pub size: (usize, usize),
    /// How long it took to paint.
    pub time: Duration,
}

pub struct Screen {
    jobs: Sender<Job>,
    done: Receiver<Picture>,
    busy: bool,
    scene: Option<Arc<dyn Scene>>,
    /// Set until the scene has been painted.
    is_new: bool,
    size: (usize, usize),
    spare: Vec<u32>,
}

impl Screen {
    pub fn new() -> Result<Self> {
        let (jobs, todo) = channel::<Job>();
        let (finished, done) = channel();
        thread::Builder::new().name("painter".into()).stack_size(64 * 1024 * 1024).spawn(move || {
            for Job { scene, size, mut pixels } in todo {
                let start = Instant::now();
                pixels.resize(size.0 * size.1, 0);
                scene.paint(size.0, size.1, &mut pixels);
                if finished.send(Picture { pixels, size, time: start.elapsed() }).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self { jobs, done, busy: false, scene: None, is_new: false, size: (0, 0), spare: Vec::new() })
    }

    /// Shows this from now on. Leaves out the one before if there was no time for it.
    pub fn show(&mut self, scene: Arc<dyn Scene>) {
        self.scene = Some(scene);
        self.is_new = true;
    }

    /// Starts painting if there is something new to see at this size, and hands
    /// over the last picture once it is done.
    pub fn update(&mut self, size: (usize, usize)) -> Result<Option<Picture>> {
        let picture = match self.done.try_recv() {
            Ok(picture) => Some(picture),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => return Err("drawing the game failed".into()),
        };
        self.busy &= picture.is_none();
        let visible = size.0 > 0 && size.1 > 0;
        if !self.busy
            && visible
            && (self.is_new || size != self.size)
            && let Some(scene) = &self.scene
        {
            let pixels = std::mem::take(&mut self.spare);
            self.jobs.send(Job { scene: scene.clone(), size, pixels })?;
            (self.busy, self.is_new, self.size) = (true, false, size);
        }
        Ok(picture)
    }

    /// Takes back a picture that is no longer needed, to use its memory again.
    pub fn recycle(&mut self, picture: Picture) {
        self.spare = picture.pixels;
    }
}

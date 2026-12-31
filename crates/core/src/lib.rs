//! The interface every engine implements, so the app can run any of them.

pub mod meter;

use std::fmt;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

/// What the player is pressing during one frame.
#[derive(Debug, Clone, Default)]
pub struct Input {
    /// One bit per key of a 16 key hex keypad.
    pub keypad: u16,
    /// Pointer position in pixels of the game, which can be outside of it.
    pub mouse: (f32, f32),
    pub mouse_down: bool,
    /// The button went down since the last frame, even if it is up again.
    pub clicked: bool,
    /// Lines scrolled, positive when scrolling up.
    pub wheel: f32,
    /// Keys pressed and released since the last frame, in order.
    pub keys: Vec<Key>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Key {
    /// Windows virtual key code, which is also what Flash uses.
    pub code: u32,
    /// The character it types, 0 if none.
    pub character: u32,
    pub down: bool,
    pub effect: KeyEffect,
}

/// What a key does. Real keys do both, but test scripts keep the two apart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeyEffect {
    #[default]
    Both,
    /// Only tells the game about the key.
    Events,
    /// Only changes the text field that has the focus.
    Text,
}

/// What a game plays. Speakers ask for more whenever they need it, on their own
/// thread, so a slow frame does not leave a gap.
pub trait Sound: Send {
    /// Writes the next part: pairs of left and right between -1 and 1, `rate`
    /// pairs per second.
    fn fill(&mut self, out: &mut [[f32; 2]], rate: u32);
}

/// Where a game goes in a window of another shape: in the middle, as large as
/// fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    pub left: usize,
    pub top: usize,
    pub width: usize,
    pub height: usize,
}

impl Fit {
    pub fn new(game: (usize, usize), window: (usize, usize)) -> Self {
        let size = |n: usize| n.max(1) as f64;
        let scale = (window.0 as f64 / size(game.0)).min(window.1 as f64 / size(game.1));
        let width = ((game.0 as f64 * scale).round() as usize).clamp(1, window.0.max(1));
        let height = ((game.1 as f64 * scale).round() as usize).clamp(1, window.1.max(1));
        let left = window.0.saturating_sub(width) / 2;
        Self { left, top: window.1.saturating_sub(height) / 2, width, height }
    }

    /// Finds the pixel of the game at a position in the window.
    pub fn to_game(self, game: (usize, usize), (x, y): (f32, f32)) -> (f32, f32) {
        let at = |n: f32, start: usize, shown: usize, size: usize| {
            (n - start as f32) * size as f32 / shown as f32
        };
        (at(x, self.left, self.width, game.0), at(y, self.top, self.height, game.1))
    }
}

/// What a game shows at one moment. It can be painted at any size, on another
/// thread, while the game goes on.
pub trait Scene: Send + Sync {
    /// Fills `out` with `width * height` pixels as `0x00RRGGBB`, row by row. The
    /// game goes where [`Fit`] puts it, with black around it.
    fn paint(&self, width: usize, height: usize, out: &mut [u32]);
}

/// A finished picture, shown with sharp pixels when it is enlarged.
struct Pixels {
    size: (usize, usize),
    data: Vec<u32>,
}

impl Scene for Pixels {
    fn paint(&self, width: usize, height: usize, out: &mut [u32]) {
        out.fill(0);
        let fit = Fit::new(self.size, (width, height));
        for y in 0..fit.height.min(height) {
            let row = &self.data[y * self.size.1 / fit.height * self.size.0..][..self.size.0];
            let start = (fit.top + y) * width + fit.left;
            for (x, out) in out[start..][..fit.width.min(width)].iter_mut().enumerate() {
                *out = row[x * self.size.0 / fit.width];
            }
        }
    }
}

/// A loaded game. Engines get no access to files or the network: they are
/// given the game's bytes and can only hand back pixels.
pub trait Machine {
    /// Width and height of the framebuffer in pixels. Never changes.
    fn size(&self) -> (usize, usize);
    fn frame_rate(&self) -> f64;
    fn run_frame(&mut self, input: &Input) -> Result<()>;
    /// Runs a frame without filling the framebuffer, for use with `scene`.
    fn advance(&mut self, input: &Input) -> Result<()> {
        self.run_frame(input)
    }
    /// Handles input between two frames, for games that care about its order.
    fn handle_input(&mut self, _input: &Input) -> Result<()> {
        Ok(())
    }
    /// Row by row pixels as `0x00RRGGBB`, `width * height` long.
    fn framebuffer(&self) -> &[u32];
    /// What the game shows now.
    fn scene(&self) -> Arc<dyn Scene> {
        Arc::new(Pixels { size: self.size(), data: self.framebuffer().to_vec() })
    }
    /// The game's sound, if it can make any. From this call until the result is
    /// dropped, sound follows the pace of whoever fills buffers with it.
    fn sound(&mut self) -> Option<Box<dyn Sound>> {
        None
    }
    /// Saved games that changed since the last call, by name. `closing` asks
    /// for everything, because the game is about to end.
    fn saves(&mut self, _closing: bool) -> Vec<(String, Vec<u8>)> {
        Vec::new()
    }
    /// Lines the game printed since the last call, for developers.
    fn messages(&mut self) -> Vec<String> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn games_keep_their_shape() {
        let fit = Fit::new((200, 100), (900, 300));
        assert_eq!(fit, Fit { left: 150, top: 0, width: 600, height: 300 });
        assert_eq!(fit.to_game((200, 100), (450.0, 150.0)), (100.0, 50.0));
        assert_eq!(Fit::new((2, 3), (2, 3)), Fit { left: 0, top: 0, width: 2, height: 3 });
        // As small as a window can get.
        Fit::new((900, 500), (1, 1));
    }

    #[test]
    fn enlarged_pixels_stay_sharp() {
        let pixels = Pixels { size: (2, 1), data: vec![1, 2] };
        let mut out = vec![9; 24];
        pixels.paint(4, 6, &mut out);
        assert_eq!(out[8..16], [1, 1, 2, 2, 1, 1, 2, 2]);
        assert!(out[..8].iter().chain(&out[16..]).all(|n| *n == 0));
    }
}

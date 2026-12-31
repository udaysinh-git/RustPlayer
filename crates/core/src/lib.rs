//! The interface every engine implements, so the app can run any of them.

pub mod meter;

use std::fmt;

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
    /// Pointer position in pixels of the framebuffer.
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

/// A loaded game. Engines get no access to files or the network: they are
/// given the game's bytes and can only hand back pixels.
pub trait Machine {
    /// Width and height of the framebuffer in pixels. Never changes.
    fn size(&self) -> (usize, usize);
    fn frame_rate(&self) -> f64;
    fn run_frame(&mut self, input: &Input) -> Result<()>;
    /// Runs a frame that will not be shown, to catch up after slow ones.
    fn skip_frame(&mut self, input: &Input) -> Result<()> {
        self.run_frame(input)
    }
    /// Handles input between two frames, for games that care about its order.
    fn handle_input(&mut self, _input: &Input) -> Result<()> {
        Ok(())
    }
    /// Row by row pixels as `0x00RRGGBB`, `width * height` long.
    fn framebuffer(&self) -> &[u32];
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

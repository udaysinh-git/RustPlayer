//! The interface every engine implements, so the app can run any of them.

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
#[derive(Debug, Clone, Copy, Default)]
pub struct Input {
    /// One bit per key of a 16 key hex keypad.
    pub keypad: u16,
}

/// A loaded game. Engines get no access to files or the network: they are
/// given the game's bytes and can only hand back pixels.
pub trait Machine {
    /// Width and height of the framebuffer in pixels. Never changes.
    fn size(&self) -> (usize, usize);
    fn frame_rate(&self) -> f64;
    fn run_frame(&mut self, input: Input) -> Result<()>;
    /// Row by row pixels as `0x00RRGGBB`, `width * height` long.
    fn framebuffer(&self) -> &[u32];
}

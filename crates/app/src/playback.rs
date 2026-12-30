//! Plays back mouse and keyboard input written in a text file, one step per
//! line, so that games can be tried without a window.
//!
//! ```text
//! wait            let one frame pass
//! move 10 20      move the mouse
//! down 10 20      press the mouse button
//! up 10 20        let go of it
//! wheel -3        scroll by a number of lines
//! press 65 97     press a key: its key code and the character it stands for
//! release 65 97   let go of it
//! type 97         type a character, without key events
//! edit 8          use an editing key in a text field, without key events
//! ```

use rp_core::{Input, Key, KeyEffect};

/// The steps that follow each frame.
pub struct Playback {
    frames: std::vec::IntoIter<Vec<Input>>,
    /// Where the mouse is now.
    pub held: Input,
}

impl Playback {
    pub fn new(text: &str) -> Result<Self, String> {
        let mut frames = vec![Vec::new()];
        let mut held = Input::default();
        for (number, line) in text.lines().enumerate() {
            let mut words = line.split_whitespace();
            let Some(word) = words.next() else { continue };
            let numbers: Vec<f32> = words.map_while(|w| w.parse().ok()).collect();
            let number_at = |i: usize| numbers.get(i).copied().unwrap_or(0.0);
            let mut step = held.clone();
            let mut key = |down: bool, effect: KeyEffect| {
                let (first, second) = (number_at(0) as u32, number_at(1) as u32);
                let (code, character) =
                    if effect == KeyEffect::Text && word == "type" { (0, first) } else { (first, second) };
                step.keys.push(Key { code, character, down, effect });
            };
            match word {
                "wait" => {
                    frames.push(Vec::new());
                    continue;
                }
                "move" | "down" | "up" => {
                    held.mouse = (number_at(0), number_at(1));
                    held.mouse_down = word == "down" || (word == "move" && held.mouse_down);
                    step = held.clone();
                    step.clicked = word == "down";
                }
                // The engine counts three lines for each notch of the wheel.
                "wheel" => step.wheel = number_at(0) / 3.0,
                "press" => key(true, KeyEffect::Events),
                "release" => key(false, KeyEffect::Events),
                "type" | "edit" => key(true, KeyEffect::Text),
                _ => return Err(format!("line {}: unknown step {word}", number + 1)),
            }
            if let Some(frame) = frames.last_mut() {
                frame.push(step);
            }
        }
        Ok(Self { frames: frames.into_iter(), held: Input::default() })
    }

    /// The steps to take after the frame that just ended.
    pub fn steps(&mut self) -> Vec<Input> {
        let steps = self.frames.next().unwrap_or_default();
        if let Some(last) = steps.last() {
            self.held.mouse = last.mouse;
            self.held.mouse_down = last.mouse_down;
        }
        steps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_steps_into_frames() {
        let mut playback = Playback::new("down 5 6\nmove 7 8\nwait\n\nup 7 8\npress 65 97").unwrap();
        let first = playback.steps();
        assert_eq!(first.len(), 2);
        assert!(first[0].clicked && first[1].mouse_down && !first[1].clicked);
        assert_eq!(playback.held.mouse, (7.0, 8.0));
        let second = playback.steps();
        assert!(!second[1].mouse_down);
        assert_eq!(second[1].keys[0].code, 65);
        assert!(playback.steps().is_empty());
        assert!(Playback::new("jump").is_err());
    }
}

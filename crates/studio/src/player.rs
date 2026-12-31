//! Runs a game in the player, as a program of its own. A game that hangs or
//! crashes then leaves the studio alone.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};

use eframe::egui;

/// Lines that wait for the studio before the game has to.
const WAITING: usize = 1000;
/// Longer lines get cut.
const LONGEST: u64 = 10_000;

pub struct Player {
    child: Child,
    lines: Receiver<String>,
}

/// The player sits next to the studio.
fn program() -> PathBuf {
    let name = format!("rustplayer{}", std::env::consts::EXE_SUFFIX);
    let here = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join(&name)));
    here.filter(|p| p.is_file()).unwrap_or_else(|| name.into())
}

fn forward(output: impl Read + Send + 'static, lines: SyncSender<String>, context: egui::Context) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(output);
        let mut line = Vec::new();
        loop {
            line.clear();
            match (&mut reader).take(LONGEST).read_until(b'\n', &mut line) {
                Ok(count) if count > 0 => {}
                _ => break,
            }
            let text = String::from_utf8_lossy(&line).trim_end().to_string();
            if lines.send(text).is_err() {
                break;
            }
            context.request_repaint();
        }
        // Let go of the channel first, so that the end is there to be seen.
        drop(lines);
        context.request_repaint();
    });
}

impl Player {
    pub fn start(game: &Path, context: &egui::Context) -> Result<Self, String> {
        let program = program();
        let mut command = Command::new(&program);
        command.arg("test").arg(game).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|e| format!("Cannot start {}: {e}", program.display()))?;
        let (sender, lines) = sync_channel(WAITING);
        if let Some(output) = child.stdout.take() {
            forward(output, sender.clone(), context.clone());
        }
        if let Some(output) = child.stderr.take() {
            forward(output, sender, context.clone());
        }
        Ok(Self { child, lines })
    }

    /// What the game has printed since the last time, and whether it has ended.
    pub fn lines(&self) -> (Vec<String>, bool) {
        let mut lines = Vec::new();
        while lines.len() < WAITING {
            match self.lines.try_recv() {
                Ok(line) => lines.push(line),
                Err(TryRecvError::Empty) => break,
                // Both threads are done, so everything has been read.
                Err(TryRecvError::Disconnected) => return (lines, true),
            }
        }
        (lines, false)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

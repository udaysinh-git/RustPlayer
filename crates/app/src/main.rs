mod audio;
mod keys;
mod playback;
mod saves;
mod screen;

use std::collections::BTreeMap;
use std::error::Error;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use minifb::{Key, KeyRepeat, MouseButton, MouseMode, Scale, ScaleMode, Window, WindowOptions};
use playback::Playback;
use rp_core::{Fit, Input, KeyEffect, Machine, meter};
use screen::{Picture, Screen};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const MAX_FILE: u64 = 256 * 1024 * 1024;

const USAGE: &str = "Usage:
  rustplayer <game>                        play a game
  rustplayer test <game>                   play a game that is still being made
  rustplayer speed <game> <report.txt>     play a game and write down what takes time
  rustplayer build <Main.as> <out.swf>     make a game from ActionScript 3 source
  rustplayer info <game.swf>               show what a Flash file contains
  rustplayer shot <game> <out.png> [n] [input]
                                           save frame n as an image (default 1)
  rustplayer sound <game> <out.wav> [n] [input]
                                           save the sound of n frames (default 1)
  rustplayer trace <game.swf> [n] [input]  run n frames and show what scripts print (default 1)

The input file has mouse and keyboard steps to play back, such as: down 10 20

Plays .swf and .ch8 files.";

/// CHIP-8 keypad on the left of the keyboard, listed by key value 0 to F.
const KEYPAD: [Key; 16] = [
    Key::X,
    Key::Key1,
    Key::Key2,
    Key::Key3,
    Key::Q,
    Key::W,
    Key::E,
    Key::A,
    Key::S,
    Key::D,
    Key::Z,
    Key::C,
    Key::Key4,
    Key::R,
    Key::F,
    Key::V,
];

fn main() -> ExitCode {
    // Deeply nested scripts need far more stack than the main thread has.
    let thread = std::thread::Builder::new().stack_size(512 * 1024 * 1024).spawn(run);
    match thread.map(|t| t.join()) {
        Ok(Ok(code)) => code,
        Ok(Err(_)) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["info", path] => info(path),
        ["build", path, out] => build(path, out),
        ["trace", path] => trace(path, 1, None),
        ["trace", path, frames, ref rest @ ..] if rest.len() < 2 => match frames.parse() {
            Ok(frames) => trace(path, frames, rest.first().copied()),
            _ => Err("the number of frames must be 0 or more".into()),
        },
        ["shot", path, out] => shot(path, out, 1, None),
        ["shot", path, out, frames, ref rest @ ..] if rest.len() < 2 => match frames.parse() {
            Ok(frames) if frames > 0 => shot(path, out, frames, rest.first().copied()),
            _ => Err("the frame number must be 1 or more".into()),
        },
        ["sound", path, out] => sound(path, out, 1, None),
        ["sound", path, out, frames, ref rest @ ..] if rest.len() < 2 => match frames.parse() {
            Ok(frames) => sound(path, out, frames, rest.first().copied()),
            _ => Err("the number of frames must be 0 or more".into()),
        },
        ["speed", path, report] => Watch::new(report).and_then(|w| play(path, Some(w), false)),
        ["test", path] => play(path, None, true),
        [path] if !path.starts_with('-') => play(path, None, false),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn read(path: &str) -> Result<Vec<u8>> {
    let size = std::fs::metadata(path).map_err(|e| format!("cannot open {path}: {e}"))?.len();
    if size > MAX_FILE {
        return Err("this file is too large".into());
    }
    Ok(std::fs::read(path)?)
}

fn load(data: &[u8], path: &str, saves: BTreeMap<String, Vec<u8>>) -> Result<Box<dyn Machine>> {
    if rp_swf::is_swf(data) {
        let movie = rp_swf::parse(data)?;
        return Ok(Box::new(rp_flash::Flash::with_saves(movie, saves)?));
    }
    let extension = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default();
    match extension.to_ascii_lowercase().as_str() {
        "ch8" => Ok(Box::new(rp_chip8::Chip8::new(data)?)),
        _ => Err("this type of game is not supported".into()),
    }
}

fn build(main: &str, out: &str) -> Result<()> {
    let game = rp_project::build(Path::new(main))?;
    Ok(std::fs::write(out, game.swf)?)
}

/// A game that is `in_the_making` keeps its saved games when its file changes.
fn play(path: &str, mut watch: Option<Watch>, in_the_making: bool) -> Result<()> {
    let data = read(path)?;
    let folder = saves::Folder::new(path, if in_the_making { path.as_bytes() } else { &data });
    let mut machine = load(&data, path, folder.read())?;
    let size = machine.size();
    let name = Path::new(path).file_name().unwrap_or_default().to_string_lossy();
    let options = WindowOptions {
        resize: true,
        scale: if size.0 <= 160 { Scale::X8 } else { Scale::FitScreen },
        // Pictures are painted at the size of the window, so nothing stretches
        // except for a moment while the size changes.
        scale_mode: ScaleMode::AspectRatioStretch,
        ..WindowOptions::default()
    };
    let mut window = Window::new(&format!("{name} - RustPlayer"), size.0, size.1, options)?;
    window.set_target_fps(0);
    let mut speaker = open_speaker(machine.as_mut()).unwrap_or_else(|error| {
        eprintln!("Playing without sound: {error}");
        None
    });
    let mut retry = None;
    let mut next = Instant::now();
    let mut screen = Screen::new()?;
    // The window keeps using the memory of the last picture it was given.
    let mut shown: Option<Picture> = None;
    let mut input = Input::default();
    while window.is_open() && !window.is_key_down(Key::Escape) {
        read_input(&window, size, &mut input);
        let now = Instant::now();
        if now >= next {
            let frame = Duration::from_secs_f64(1.0 / machine.frame_rate());
            machine.advance(&input)?;
            screen.show(machine.scene());
            input = Input { mouse: input.mouse, mouse_down: input.mouse_down, ..Input::default() };
            if speaker.as_ref().is_some_and(audio::Speaker::is_lost) {
                speaker = None;
                retry = Some(now);
            }
            if retry.is_some_and(|at| now >= at) {
                // Go on with the device that is there now, or look again soon.
                speaker = open_speaker(machine.as_mut()).unwrap_or(None);
                retry = speaker.is_none().then(|| now + Duration::from_secs(2));
            }
            for line in machine.messages() {
                println!("{line}");
            }
            folder.write(machine.saves(false));
            if let Some(watch) = &mut watch {
                watch.frame(now.elapsed(), machine.frame_rate(), window.get_size())?;
            }
            // Keep a steady pace, but do not rush to catch up after a stall.
            next = (next + frame).max(now.checked_sub(frame * 3).unwrap_or(now));
        } else {
            // Wake up often enough that no key press or click is missed.
            std::thread::sleep((next - now).min(Duration::from_millis(1)));
        }
        if let Some(picture) = screen.update(window.get_size())? {
            if let Some(watch) = &mut watch {
                watch.painted(picture.time);
            }
            let _span = meter::part("show the picture in the window");
            window.update_with_buffer(&picture.pixels, picture.size.0, picture.size.1)?;
            if let Some(old) = shown.replace(picture) {
                screen.recycle(old);
            }
        } else {
            window.update();
        }
    }
    folder.write(machine.saves(true));
    Ok(())
}

/// Writes a report about every ten seconds of play.
struct Watch {
    file: File,
    start: Instant,
    since: Instant,
    frames: u32,
    shown: u32,
    painting: Duration,
    busy: Duration,
    slowest: Duration,
}

impl Watch {
    fn new(path: &str) -> Result<Self> {
        meter::start();
        let now = Instant::now();
        let zero = Duration::ZERO;
        let file = File::create(path)?;
        Ok(Self {
            file,
            start: now,
            since: now,
            frames: 0,
            shown: 0,
            painting: zero,
            busy: zero,
            slowest: zero,
        })
    }

    fn painted(&mut self, time: Duration) {
        self.shown += 1;
        self.painting += time;
    }

    fn frame(&mut self, busy: Duration, rate: f64, size: (usize, usize)) -> Result<()> {
        self.frames += 1;
        self.busy += busy;
        self.slowest = self.slowest.max(busy);
        let passed = self.since.elapsed().as_secs_f64();
        if passed < 10.0 {
            return Ok(());
        }
        let frames = self.frames as f64;
        let each = |time: Duration| time.as_secs_f64() * 1000.0 / frames;
        writeln!(
            self.file,
            "Second {:.0}: {:.1} of {rate:.0} frames a second, {:.1} shown at {} x {}. \
             Scripts {:.1} ms each, slowest {:.0} ms. Painting {:.1} ms each, meanwhile.",
            self.start.elapsed().as_secs_f64(),
            frames / passed,
            self.shown as f64 / passed,
            size.0,
            size.1,
            each(self.busy),
            self.slowest.as_secs_f64() * 1000.0,
            self.painting.as_secs_f64() * 1000.0 / self.shown.max(1) as f64,
        )?;
        writeln!(self.file, "Several threads draw at the same time. Their times are added up here:")?;
        for entry in meter::take().iter().take(45) {
            let calls = entry.count as f64 / frames;
            writeln!(self.file, "{:9.3} ms {calls:9.1} x  {}", each(entry.time), entry.name)?;
        }
        writeln!(self.file)?;
        (self.since, self.frames, self.shown) = (Instant::now(), 0, 0);
        (self.busy, self.slowest, self.painting) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
        Ok(())
    }
}

fn open_speaker(machine: &mut dyn Machine) -> Result<Option<audio::Speaker>> {
    machine.sound().map(audio::Speaker::new).transpose()
}

/// Adds what happened since the last look.
fn read_input(window: &Window, size: (usize, usize), input: &mut Input) {
    input.keypad = 0;
    for (bit, key) in KEYPAD.iter().enumerate() {
        input.keypad |= (window.is_key_down(*key) as u16) << bit;
    }
    if let Some(position) = window.get_unscaled_mouse_pos(MouseMode::Clamp) {
        input.mouse = Fit::new(size, window.get_size()).to_game(size, position);
    }
    let down = window.get_mouse_down(MouseButton::Left);
    input.clicked |= down && !input.mouse_down;
    input.mouse_down = down;
    if let Some((_, y)) = window.get_scroll_wheel() {
        input.wheel += y;
    }
    let shift = window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);
    let events = [(window.get_keys_pressed(KeyRepeat::Yes), true), (window.get_keys_released(), false)];
    for (keys, down) in events {
        for key in keys {
            if let Some((code, character)) = keys::flash_code(key, shift) {
                input.keys.push(rp_core::Key {
                    code,
                    character: character as u32,
                    down,
                    effect: KeyEffect::Both,
                });
            }
        }
    }
}

fn read_steps(input: Option<&str>) -> Result<Playback> {
    let text = input.map(std::fs::read_to_string).transpose()?.unwrap_or_default();
    Ok(Playback::new(&text)?)
}

fn shot(path: &str, out: &str, frames: u32, input: Option<&str>) -> Result<()> {
    let mut machine = load(&read(path)?, path, BTreeMap::new())?;
    let mut playback = read_steps(input)?;
    for frame in 1..=frames {
        machine.run_frame(&playback.held)?;
        // The last frame is the one to look at.
        if frame < frames {
            for step in playback.steps() {
                machine.handle_input(&step)?;
            }
        }
        for line in machine.messages() {
            println!("Frame {frame}: {line}");
        }
    }
    let (width, height) = machine.size();
    let mut encoder = png::Encoder::new(BufWriter::new(File::create(out)?), width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let rgb: Vec<u8> =
        machine.framebuffer().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    encoder.write_header()?.write_image_data(&rgb)?;
    Ok(())
}

fn sound(path: &str, out: &str, frames: u32, input: Option<&str>) -> Result<()> {
    const RATE: u32 = 44_100;
    let mut machine = load(&read(path)?, path, BTreeMap::new())?;
    let mut playback = read_steps(input)?;
    let mut sound = machine.sound().ok_or("this type of game has no sound yet")?;
    let mut data = Vec::new();
    let mut rest = 0.0;
    for _ in 0..frames {
        machine.run_frame(&playback.held)?;
        for step in playback.steps() {
            machine.handle_input(&step)?;
        }
        let exact = RATE as f64 / machine.frame_rate() + rest;
        rest = exact.fract();
        let mut pairs = vec![[0.0; 2]; exact as usize];
        sound.fill(&mut pairs, RATE);
        data.extend(pairs.as_flattened().iter().flat_map(|n| ((n * 32767.0) as i16).to_le_bytes()));
    }
    let size = u32::try_from(data.len()).ok().filter(|n| *n < u32::MAX - 36);
    let size = size.ok_or("this is too long for one file")?;
    let mut file = Vec::with_capacity(data.len() + 44);
    file.extend(b"RIFF");
    file.extend((size + 36).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    // Plain samples in two channels, four bytes a pair, 16 bits each.
    file.extend([1u16, 2].map(u16::to_le_bytes).concat());
    file.extend([RATE, RATE * 4].map(u32::to_le_bytes).concat());
    file.extend([4u16, 16].map(u16::to_le_bytes).concat());
    file.extend(b"data");
    file.extend(size.to_le_bytes());
    file.extend(data);
    std::fs::write(out, file)?;
    Ok(())
}

fn trace(path: &str, frames: u32, input: Option<&str>) -> Result<()> {
    let mut playback = read_steps(input)?;
    let mut flash = rp_flash::Flash::new(rp_swf::parse(&read(path)?)?)?;
    for frame in 0..=frames {
        for line in flash.take_output() {
            println!("{line}");
        }
        for error in flash.take_errors() {
            eprintln!("Frame {frame}: {error}");
        }
        if frame < frames {
            flash.run_scripts(&playback.held)?;
            for step in playback.steps() {
                flash.send_input(&step)?;
            }
        }
    }
    Ok(())
}

fn info(path: &str) -> Result<()> {
    let movie = rp_swf::parse(&read(path)?)?;
    let size = |min: i32, max: i32| (max as f32 - min as f32) / 20.0;
    println!("Flash version  {}", movie.version);
    println!(
        "Stage          {} x {}",
        size(movie.stage.x_min, movie.stage.x_max),
        size(movie.stage.y_min, movie.stage.y_max)
    );
    println!("Frame rate     {:.2}", movie.frame_rate);
    println!("Frames         {}", movie.timeline.len());
    println!("Characters     {}", movie.characters.len());
    if movie.damaged > 0 {
        println!("Damaged tags   {}", movie.damaged);
    }
    let mut missing: BTreeMap<&str, usize> = BTreeMap::new();
    for (code, count) in &movie.unsupported {
        *missing.entry(rp_swf::tag_name(*code)).or_default() += count;
    }
    if !missing.is_empty() {
        println!("Not supported yet:");
        for (name, count) in missing {
            println!("  {name} ({count})");
        }
    }
    Ok(())
}

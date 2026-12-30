use std::collections::BTreeMap;
use std::error::Error;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use minifb::{Key, Scale, ScaleMode, Window, WindowOptions};
use rp_core::{Input, Machine};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const MAX_FILE: u64 = 256 * 1024 * 1024;

const USAGE: &str = "Usage:
  rustplayer <game>                        play a game
  rustplayer info <game.swf>               show what a Flash file contains
  rustplayer shot <game> <out.png> [n]     save frame n as an image (default 1)
  rustplayer trace <game.swf>              run the ActionScript 3 code and show its output

Plays .swf (drawing and animation only, no scripts yet) and .ch8 files.";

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
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args[..] {
        ["info", path] => info(path),
        ["trace", path] => trace(path),
        ["shot", path, out] => shot(path, out, 1),
        ["shot", path, out, frames] => match frames.parse() {
            Ok(frames) if frames > 0 => shot(path, out, frames),
            _ => Err("the frame number must be 1 or more".into()),
        },
        [path] if !path.starts_with('-') => play(path),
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

fn load(path: &str) -> Result<Box<dyn Machine>> {
    let data = read(path)?;
    if rp_swf::is_swf(&data) {
        return Ok(Box::new(rp_flash::Flash::new(rp_swf::parse(&data)?)?));
    }
    let extension = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or_default();
    match extension.to_ascii_lowercase().as_str() {
        "ch8" => Ok(Box::new(rp_chip8::Chip8::new(&data)?)),
        _ => Err("this type of game is not supported".into()),
    }
}

fn play(path: &str) -> Result<()> {
    let mut machine = load(path)?;
    let (width, height) = machine.size();
    let name = Path::new(path).file_name().unwrap_or_default().to_string_lossy();
    let options = WindowOptions {
        resize: true,
        scale: if width <= 160 { Scale::X8 } else { Scale::X1 },
        scale_mode: ScaleMode::AspectRatioStretch,
        ..WindowOptions::default()
    };
    let mut window = Window::new(&format!("{name} - RustPlayer"), width, height, options)?;
    window.set_target_fps(0);
    let frame_time = Duration::from_secs_f64(1.0 / machine.frame_rate());
    let mut next = Instant::now();
    while window.is_open() && !window.is_key_down(Key::Escape) {
        let now = Instant::now();
        if now >= next {
            let mut input = Input::default();
            for (bit, key) in KEYPAD.iter().enumerate() {
                input.keypad |= (window.is_key_down(*key) as u16) << bit;
            }
            machine.run_frame(input)?;
            window.update_with_buffer(machine.framebuffer(), width, height)?;
            // Keep a steady pace, but do not rush to catch up after a stall.
            next = (next + frame_time).max(now);
        } else {
            // Wake up often enough that the window responds at low frame rates.
            std::thread::sleep((next - now).min(Duration::from_millis(15)));
            window.update();
        }
    }
    Ok(())
}

fn shot(path: &str, out: &str, frames: u32) -> Result<()> {
    let mut machine = load(path)?;
    for _ in 0..frames {
        machine.run_frame(Input::default())?;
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

fn trace(path: &str) -> Result<()> {
    let movie = rp_swf::parse(&read(path)?)?;
    // Deeply nested script calls need far more stack than the main thread has.
    let run = move || rp_flash::script::run(&movie);
    let thread = std::thread::Builder::new().stack_size(512 * 1024 * 1024).spawn(run)?;
    let (output, error) = thread.join().map_err(|_| "the script engine crashed")?;
    for line in output {
        println!("{line}");
    }
    match error {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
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

//! flash.media: decoding sounds and mixing everything that plays.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use rp_avm2::builtins::{arg, bytes, int_arg, nothing, number_arg};
use rp_avm2::{Kind, Res, Value, Vm};
use rp_swf::{Sound, SoundFormat, SoundStart};

use crate::events::{self, get, set};
use crate::stage::{Id, host, symbol_of};

/// Samples per second when no speaker sets the pace.
const RATE: u32 = 44_100;
/// Flash plays at most this many sounds at once.
const MAX_VOICES: usize = 32;
/// Longest sound to unpack: twenty minutes.
const MAX_SAMPLES: usize = RATE as usize * 60 * 20;
/// Seconds a full change of volume takes. Sudden changes are heard as clicks.
const FADE: f32 = 0.005;

/// Bytes of a long MP3 sound to unpack before it starts. A few seconds' worth.
const HEAD: usize = 48 * 1024;

type Samples = Vec<[i16; 2]>;

/// An unpacked sound.
pub struct Track {
    /// All of it, or just the start if `whole` is there.
    samples: Samples,
    /// Another thread unpacks long sounds, so that the game does not wait.
    whole: Option<Arc<OnceLock<Samples>>>,
    rate: u32,
}

impl Track {
    pub fn new(sound: &Sound) -> Arc<Self> {
        let count = (sound.samples as usize).clamp(1, MAX_SAMPLES);
        // MP3 sounds start with the length of the silence that encoders add.
        if sound.format.codec == 2 {
            let (lead, data) = sound.data.split_at(sound.data.len().min(2));
            return Arc::new(Self::packed(sound.format, data, lead, count));
        }
        let mut track = decode(sound.format, &sound.data);
        track.samples.truncate(count);
        Arc::new(track)
    }

    /// Joins the pieces of a timeline's soundtrack.
    pub fn stream(format: SoundFormat, blocks: &[&[u8]]) -> Arc<Self> {
        if format.codec == 2 {
            let data: Vec<u8> =
                blocks.iter().flat_map(|b| b.get(4..).unwrap_or_default()).copied().collect();
            let lead = blocks.first().and_then(|b| b.get(2..4)).unwrap_or_default();
            return Arc::new(Self::packed(format, &data, lead, MAX_SAMPLES));
        }
        let mut samples = Vec::new();
        for block in blocks {
            samples.extend(decode(format, block).samples);
        }
        samples.truncate(MAX_SAMPLES);
        Arc::new(Self { samples, whole: None, rate: format.rate })
    }

    /// An MP3 sound.
    fn packed(format: SoundFormat, data: &[u8], lead: &[u8], count: usize) -> Self {
        let unpack = |data: &[u8], lead: &[u8]| {
            let mut track = decode(format, data);
            track.trim(lead, count);
            track
        };
        if data.len() < HEAD * 2 {
            return unpack(data, lead);
        }
        let mut track = unpack(&data[..HEAD], lead);
        let whole = Arc::new(OnceLock::new());
        let (result, all, skipped) = (whole.clone(), data.to_vec(), lead.to_vec());
        let work = move || {
            let mut track = decode(format, &all);
            track.trim(&skipped, count);
            let _ = result.set(track.samples);
        };
        match std::thread::Builder::new().spawn(work) {
            Ok(_) => track.whole = Some(whole),
            Err(_) => return unpack(data, lead),
        }
        track
    }

    /// The samples up to a position at least. Waits for them if it has to.
    fn until(&self, position: f64) -> &[[i16; 2]] {
        match &self.whole {
            None => &self.samples,
            Some(whole) => match whole.get() {
                Some(whole) => whole,
                None if position < self.samples.len() as f64 => &self.samples,
                None => whole.wait(),
            },
        }
    }

    fn all(&self) -> &[[i16; 2]] {
        self.until(f64::INFINITY)
    }

    /// Removes the lead-in, whose length is given as two bytes, and what comes
    /// after `count` samples. Loops only join up without both.
    fn trim(&mut self, lead: &[u8], count: usize) {
        let lead = lead.first_chunk().map_or(0, |b| i16::from_le_bytes(*b)).max(0) as usize;
        self.samples.drain(..lead.min(self.samples.len()));
        self.samples.truncate(count);
    }

    fn milliseconds(&self) -> f64 {
        self.all().len() as f64 * 1000.0 / self.rate as f64
    }

    /// Follows a smooth curve through the four samples around a position.
    fn at(samples: &[[i16; 2]], position: f64) -> Option<[f32; 2]> {
        let index = position as usize;
        let here = *samples.get(index)?;
        let part = (position - index as f64) as f32;
        if part == 0.0 {
            return Some(here.map(|n| n as f32 / 32768.0));
        }
        let before = samples[index.saturating_sub(1)];
        let next = samples.get(index + 1).copied().unwrap_or(here);
        let after = samples.get(index + 2).copied().unwrap_or(next);
        Some([0, 1].map(|i| {
            let [a, b, c, d] = [before[i], here[i], next[i], after[i]].map(f32::from);
            let first = (c - a) / 2.0;
            let second = a - 2.5 * b + 2.0 * c - d / 2.0;
            let third = (d - a) / 2.0 + 1.5 * (b - c);
            (((third * part + second) * part + first) * part + b) / 32768.0
        }))
    }
}

fn pairs(samples: impl Iterator<Item = i16>, stereo: bool) -> Vec<[i16; 2]> {
    let mut samples = samples;
    let mut out = Vec::new();
    while let Some(left) = samples.next() {
        let right = if stereo { samples.next().unwrap_or(left) } else { left };
        out.push([left, right]);
        if out.len() >= MAX_SAMPLES {
            break;
        }
    }
    out
}

fn decode(format: SoundFormat, data: &[u8]) -> Track {
    let mut rate = format.rate;
    let samples = match format.codec {
        0 | 3 if format.wide => {
            let words = data.as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b));
            pairs(words, format.stereo)
        }
        0 | 3 => pairs(data.iter().map(|b| (*b as i16 - 128) << 8), format.stereo),
        1 => decode_adpcm(data, format.stereo),
        2 => {
            let decoded = nanomp3::decode_all::<i16>(data);
            if decoded.sample_rate > 0 {
                rate = decoded.sample_rate;
            }
            let stereo = decoded.channels.is_some_and(|c| c.num() == 2);
            pairs(decoded.samples.iter().copied(), stereo)
        }
        // Speech codecs are not supported and stay silent.
        _ => Vec::new(),
    };
    Track { samples, whole: None, rate }
}

const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73,
    80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494,
    544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499,
    2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487,
    12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn take(&mut self, count: usize) -> Option<i32> {
        if self.at + count > self.data.len() * 8 {
            return None;
        }
        let mut value = 0;
        for _ in 0..count {
            value = value << 1 | (self.data[self.at / 8] >> (7 - self.at % 8) & 1) as i32;
            self.at += 1;
        }
        Some(value)
    }
}

fn decode_adpcm(data: &[u8], stereo: bool) -> Vec<[i16; 2]> {
    const CHANGES: [&[i32]; 4] =
        [&[-1, 2], &[-1, -1, 2, 4], &[-1, -1, -1, -1, 2, 4, 6, 8], &[
            -1, -1, -1, -1, -1, -1, -1, -1, 1, 2, 4, 6, 8, 10, 13, 16,
        ]];
    let mut bits = Bits { data, at: 0 };
    let mut out = Vec::new();
    let Some(size) = bits.take(2) else { return out };
    let size = size as usize + 2;
    let channels = if stereo { 2 } else { 1 };
    // Each packet starts with plain values, then holds 4095 changes.
    'packets: while out.len() < MAX_SAMPLES {
        let mut state = [(0i32, 0i32); 2];
        for channel in state.iter_mut().take(channels) {
            let (Some(sample), Some(step)) = (bits.take(16), bits.take(6)) else { break 'packets };
            *channel = (sample as i16 as i32, step);
        }
        for index in 0..4096 {
            if index > 0 {
                for (sample, step) in state.iter_mut().take(channels) {
                    let Some(code) = bits.take(size) else { break 'packets };
                    let sign = 1 << (size - 1);
                    let magnitude = code & (sign - 1);
                    let width = STEPS[(*step).clamp(0, 88) as usize];
                    let mut change = width >> (size - 1);
                    for bit in 0..size - 1 {
                        if magnitude >> (size - 2 - bit) & 1 != 0 {
                            change += width >> bit;
                        }
                    }
                    *sample += if code & sign != 0 { -change } else { change };
                    *sample = (*sample).clamp(-32768, 32767);
                    *step = (*step + CHANGES[size - 2][magnitude as usize]).clamp(0, 88);
                }
            }
            let left = state[0].0 as i16;
            out.push([left, if stereo { state[1].0 as i16 } else { left }]);
        }
    }
    out
}

/// A sound being played.
struct Voice {
    number: i32,
    track: Arc<Track>,
    position: f64,
    start: f64,
    /// Times still to play, including this one.
    loops: i32,
    /// Left to left, left to right, right to left, right to right.
    volume: [f32; 4],
    /// The volume right now, on its way to `volume`.
    level: [f32; 4],
    source: Source,
    /// Fading out because it was told to stop.
    stopping: bool,
    over: bool,
}

/// What started a sound: a script, a timeline or a clip's soundtrack.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Script,
    Timeline(usize, u16),
    Stream(Id),
}

const FULL: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

/// Moves a volume towards another by at most `most`.
fn glide(level: &mut [f32; 4], volume: &[f32; 4], most: f32) {
    if level != volume {
        for (now, then) in level.iter_mut().zip(volume) {
            *now += (then - *now).clamp(-most, most);
        }
    }
}

impl Voice {
    fn new(track: Arc<Track>, loops: i32, source: Source) -> Self {
        Self {
            number: 0,
            track,
            position: 0.0,
            start: 0.0,
            loops: loops.max(1),
            volume: FULL,
            level: FULL,
            source,
            stopping: false,
            over: false,
        }
    }

    fn add_to(&mut self, out: &mut [[f32; 2]], rate: u32) {
        let step = self.track.rate as f64 / rate as f64;
        let most = 1.0 / (FADE * rate as f32);
        // The curve between samples looks a little ahead.
        let samples = self.track.until(self.position + out.len() as f64 * step + 4.0);
        let length = samples.len() as f64;
        for out in out {
            if self.position >= length {
                self.loops -= 1;
                // Keep the part of a step that went past the end.
                self.position += self.start - length;
                if self.position >= length {
                    self.position = self.start;
                }
            }
            glide(&mut self.level, &self.volume, most);
            let silent = self.stopping && self.level == [0.0; 4];
            let sample = Track::at(samples, self.position);
            let (false, 1.., Some([left, right])) = (silent, self.loops, sample) else {
                self.over = true;
                return;
            };
            let v = self.level;
            out[0] += left * v[0] + right * v[2];
            out[1] += left * v[1] + right * v[3];
            self.position += step;
        }
    }
}

/// Everything that plays. The thread that feeds the speakers uses this too.
struct Voices {
    list: Vec<Voice>,
    next: i32,
    volume: [f32; 4],
    level: [f32; 4],
    /// Sounds that came to an end since the last frame.
    finished: Vec<i32>,
    /// Speakers set the pace, not the frames of the game.
    live: bool,
}

impl Voices {
    fn playing(&mut self) -> impl Iterator<Item = &mut Voice> {
        self.list.iter_mut().filter(|v| !v.stopping)
    }

    fn stop(&mut self, which: impl Fn(&Voice) -> bool) {
        for voice in self.playing().filter(|v| which(v)) {
            voice.stopping = true;
            voice.volume = [0.0; 4];
        }
    }

    fn fill(&mut self, out: &mut [[f32; 2]], rate: u32) {
        out.fill([0.0; 2]);
        let rate = rate.max(1);
        for voice in &mut self.list {
            voice.add_to(out, rate);
        }
        let most = 1.0 / (FADE * rate as f32);
        for out in out {
            glide(&mut self.level, &self.volume, most);
            let ([left, right], v) = (*out, self.level);
            *out = [left * v[0] + right * v[2], left * v[1] + right * v[3]].map(|n| n.clamp(-1.0, 1.0));
        }
        let ended = self.list.iter().filter(|v| v.over && !v.stopping);
        self.finished.extend(ended.map(|v| v.number));
        self.list.retain(|v| !v.over);
    }
}

pub struct Mixer {
    voices: Arc<Mutex<Voices>>,
    /// The SoundChannel of each sound that has one.
    channels: HashMap<i32, Value>,
    /// Part of a sample left over from the last frame.
    rest: f64,
}

impl Default for Mixer {
    fn default() -> Self {
        let voices = Voices {
            list: Vec::new(),
            next: 1,
            volume: FULL,
            level: FULL,
            finished: Vec::new(),
            live: false,
        };
        Self { voices: Arc::new(Mutex::new(voices)), channels: HashMap::new(), rest: 0.0 }
    }
}

fn lock(voices: &Mutex<Voices>) -> MutexGuard<'_, Voices> {
    voices.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Mixer {
    pub fn values(&self) -> impl Iterator<Item = Value> {
        self.channels.values().cloned()
    }

    fn voices(&self) -> MutexGuard<'_, Voices> {
        lock(&self.voices)
    }

    /// Hands the sound over to the speakers, which then set its pace.
    pub fn output(&self) -> Output {
        self.voices().live = true;
        Output(self.voices.clone())
    }

    fn start(&self, mut voice: Voice) -> Option<i32> {
        let mut voices = self.voices();
        if voices.playing().count() >= MAX_VOICES || voice.track.samples.is_empty() {
            return None;
        }
        let number = voices.next;
        voices.next += 1;
        voice.number = number;
        voice.level = voice.volume;
        voices.list.push(voice);
        Some(number)
    }

    fn stop(&mut self, number: i32) {
        self.channels.remove(&number);
        self.voices().stop(|v| v.number == number);
    }

    fn position(&self, number: i32) -> Option<f64> {
        let mut voices = self.voices();
        let voice = voices.playing().find(|v| v.number == number)?;
        Some(voice.position * 1000.0 / voice.track.rate as f64)
    }

    /// Lets some time pass, unless speakers do that. Returns the channels that
    /// came to an end.
    fn advance(&mut self, seconds: f64) -> Vec<Value> {
        let mut voices = lock(&self.voices);
        if !voices.live && !voices.list.is_empty() {
            let exact = seconds * RATE as f64 + self.rest;
            self.rest = exact.fract();
            voices.fill(&mut vec![[0.0; 2]; exact as usize], RATE);
        }
        let finished = std::mem::take(&mut voices.finished);
        drop(voices);
        finished.iter().filter_map(|n| self.channels.remove(n)).collect()
    }
}

/// The sound of a game, for the thread that feeds the speakers.
pub struct Output(Arc<Mutex<Voices>>);

impl rp_core::Sound for Output {
    fn fill(&mut self, out: &mut [[f32; 2]], rate: u32) {
        lock(&self.0).fill(out, rate);
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        lock(&self.0).live = false;
    }
}

/// Lets one frame's worth of time pass.
pub fn advance(vm: &mut Vm, milliseconds: f64) -> Res<()> {
    for channel in host(vm).mixer.advance(milliseconds / 1000.0) {
        events::send(vm, &channel, "soundComplete", false)?;
    }
    Ok(())
}

/// Carries out a sound command of a timeline.
pub fn timeline(vm: &mut Vm, library: usize, command: &SoundStart) {
    let source = Source::Timeline(library, command.id);
    let mut voices = host(vm).mixer.voices();
    if command.stop {
        voices.stop(|v| v.source == source);
        return;
    }
    if command.only_once && voices.playing().any(|v| v.source == source) {
        return;
    }
    drop(voices);
    let Some(track) = host(vm).libraries[library].clone().track(command.id) else { return };
    host(vm).mixer.start(Voice::new(track, command.loops as i32, source));
}

/// Starts the soundtrack of the main timeline of a file, if it is not playing.
pub fn stream(vm: &mut Vm, clip: Id, track: Arc<Track>, seconds: f64) {
    let mixer = &host(vm).mixer;
    let source = Source::Stream(clip);
    if mixer.voices().playing().any(|v| v.source == source) {
        return;
    }
    let mut voice = Voice::new(track, 1, source);
    voice.position = seconds * voice.track.rate as f64;
    mixer.start(voice);
}

pub fn stop_stream(vm: &mut Vm, clip: Id) {
    host(vm).mixer.voices().stop(|v| v.source == Source::Stream(clip));
}

// ----- Classes -----

const VOICE: &str = "\0voice";
const LAST: &str = "\0last";
const TRANSFORM: &str = "\0transform";
const DATA: &str = "\0data";

const PARTS: [&str; 4] = ["leftToLeft", "leftToRight", "rightToLeft", "rightToRight"];

/// Volume of each channel that a SoundTransform asks for.
fn read_volume(vm: &mut Vm, value: &Value) -> Res<[f32; 4]> {
    if value.is_nothing() {
        return Ok(FULL);
    }
    let volume = get(vm, value, "volume")?;
    let volume = vm.to_number(&volume)? as f32;
    let mut out = [0.0; 4];
    for (part, name) in out.iter_mut().zip(PARTS) {
        let number = get(vm, value, name)?;
        let number = vm.to_number(&number)? as f32 * volume;
        *part = if number.is_finite() { number } else { 0.0 };
    }
    Ok(out)
}

fn copy_transform(vm: &mut Vm, value: &Value) -> Value {
    let copy = vm.alloc(vm.native_class("SoundTransform"));
    if let Value::Object(from) = value {
        let count = vm.get(copy).slots.len();
        let slots = vm.get(*from).slots.iter().take(count).cloned().collect();
        vm.get_mut(copy).slots = slots;
    }
    Value::Object(copy)
}

/// The sound behind a Sound object, unpacked if needed.
fn track_of(vm: &mut Vm, this: &Value) -> Res<Option<Arc<Track>>> {
    let data = get(vm, this, DATA)?;
    if let Value::Object(o) = data {
        if let rp_avm2::Native::Shared(track) = &vm.get(o).native {
            return Ok(track.downcast_ref::<Arc<Track>>().cloned());
        }
        return Ok(None);
    }
    let class = vm.class_of(this);
    let symbol = class.and_then(|c| symbol_of(vm, c));
    Ok(symbol.and_then(|(library, id)| host(vm).libraries[library].clone().track(id)))
}

fn keep_track(vm: &mut Vm, this: &Value, track: Track) -> Res<()> {
    let object = vm.alloc(vm.core.object);
    vm.get_mut(object).native = rp_avm2::Native::Shared(Rc::new(Arc::new(track)));
    set(vm, this, DATA, Value::Object(object))?;
    Ok(())
}

fn play(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let start = number_arg(vm, args, 0, 0.0)?.max(0.0);
    let loops = int_arg(vm, args, 1, 0)?;
    let transform = arg(args, 2);
    let volume = read_volume(vm, &transform)?;
    let Some(track) = track_of(vm, this)? else { return Ok(Value::Null) };
    let channel = Value::Object(vm.alloc(vm.native_class("SoundChannel")));
    let mut voice = Voice::new(track, loops, Source::Script);
    voice.start = start / 1000.0 * voice.track.rate as f64;
    voice.position = voice.start;
    voice.volume = volume;
    let Some(number) = host(vm).mixer.start(voice) else { return Ok(Value::Null) };
    host(vm).mixer.channels.insert(number, channel.clone());
    set(vm, &channel, VOICE, Value::Int(number))?;
    let transform = copy_transform(vm, &transform);
    set(vm, &channel, TRANSFORM, transform)?;
    Ok(channel)
}

fn number_of(vm: &mut Vm, channel: &Value) -> Res<i32> {
    let number = get(vm, channel, VOICE)?;
    vm.to_i32(&number)
}

pub fn register(vm: &mut Vm) {
    let mut builder = vm.define("flash.media", "SoundTransform", "Object");
    builder = builder.slot("volume", Value::Number(1.0), Kind::Number);
    for (name, value) in PARTS.into_iter().zip(FULL) {
        builder = builder.slot(name, Value::Number(value as f64), Kind::Number);
    }
    builder
        .init(|vm, this, args| {
            let volume = number_arg(vm, args, 0, 1.0)?;
            set(vm, this, "volume", volume.into())?;
            let pan = number_arg(vm, args, 1, 0.0)?;
            set_pan(vm, this, &[Value::Number(pan)])
        })
        .accessor(
            "pan",
            |vm, this, _| {
                let left = get(vm, this, PARTS[0])?;
                let left = vm.to_number(&left)?;
                Ok((1.0 - left * left).into())
            },
            set_pan,
        )
        .build();
    vm.define("flash.media", "SoundLoaderContext", "Object")
        .slot("bufferTime", Value::Number(1000.0), Kind::Number)
        .slot("checkPolicyFile", Value::Bool(false), Kind::Bool)
        .init(|vm, this, args| {
            let time = number_arg(vm, args, 0, 1000.0)?;
            set(vm, this, "bufferTime", time.into())?;
            set(vm, this, "checkPolicyFile", arg(args, 1).to_bool().into())
        })
        .build();
    vm.define("flash.media", "ID3Info", "Object").dynamic().build();
    vm.define("flash.media", "SoundChannel", "EventDispatcher")
        .slot(VOICE, Value::Int(0), Kind::Int)
        .slot(LAST, Value::Number(0.0), Kind::Number)
        .slot(TRANSFORM, Value::Null, Kind::Any)
        .getter("leftPeak", |_, _, _| Ok(0.0.into()))
        .getter("rightPeak", |_, _, _| Ok(0.0.into()))
        .getter("position", |vm, this, _| {
            let number = number_of(vm, this)?;
            match host(vm).mixer.position(number) {
                Some(position) => {
                    set(vm, this, LAST, position.into())?;
                    Ok(position.into())
                }
                None => get(vm, this, LAST),
            }
        })
        .accessor(
            "soundTransform",
            |vm, this, _| {
                let transform = get(vm, this, TRANSFORM)?;
                Ok(copy_transform(vm, &transform))
            },
            |vm, this, args| {
                let volume = read_volume(vm, &arg(args, 0))?;
                let copy = copy_transform(vm, &arg(args, 0));
                set(vm, this, TRANSFORM, copy)?;
                let number = number_of(vm, this)?;
                if let Some(voice) = host(vm).mixer.voices().playing().find(|v| v.number == number) {
                    voice.volume = volume;
                }
                Ok(Value::Undefined)
            },
        )
        .method("stop", |vm, this, _| {
            // Remember where it was, for games that pause sounds this way.
            get(vm, this, "position")?;
            let number = number_of(vm, this)?;
            host(vm).mixer.stop(number);
            Ok(Value::Undefined)
        })
        .build();
    vm.define("flash.media", "Sound", "EventDispatcher")
        .slot(DATA, Value::Null, Kind::Any)
        .slot("url", Value::Null, Kind::Str)
        .slot("isBuffering", Value::Bool(false), Kind::Bool)
        .slot("isURLInaccessible", Value::Bool(false), Kind::Bool)
        .init(|vm, this, args| {
            if arg(args, 0).is_nothing() {
                return Ok(Value::Undefined);
            }
            crate::loader::refuse(vm, this, &args[0])
        })
        .getter("length", |vm, this, _| {
            Ok(track_of(vm, this)?.map_or(0.0, |t| t.milliseconds()).into())
        })
        .getter("bytesLoaded", |vm, this, _| Ok(size_of(vm, this)?.into()))
        .getter("bytesTotal", |vm, this, _| Ok(size_of(vm, this)?.into()))
        .getter("id3", |vm, _, _| Ok(Value::Object(vm.alloc(vm.native_class("ID3Info")))))
        .method("play", play)
        .method("load", |vm, this, args| crate::loader::refuse(vm, this, &arg(args, 0)))
        .method("close", nothing)
        .method("loadCompressedDataFromByteArray", |vm, this, args| {
            let count = int_arg(vm, args, 1, 0)?.max(0) as usize;
            let source = bytes::own(vm, &arg(args, 0))?;
            let end = source.pos.saturating_add(count).min(source.data.len());
            let data = source.data.get(source.pos..end).unwrap_or_default().to_vec();
            source.pos = end;
            let format = SoundFormat { codec: 2, rate: RATE, wide: true, stereo: true };
            let track = decode(format, &data);
            keep_track(vm, this, track)?;
            Ok(Value::Undefined)
        })
        .method("extract", |vm, this, args| {
            let Some(track) = track_of(vm, this)? else { return Ok(0.0.into()) };
            let count = number_arg(vm, args, 1, 0.0)?.clamp(0.0, 1e6) as usize;
            let start = number_arg(vm, args, 2, 0.0)?;
            let from = if start >= 0.0 { start } else { number_of_last(vm, this)? };
            let target = bytes::own(vm, &arg(args, 0))?;
            let samples = track.all();
            let mut done = 0;
            for index in 0..count {
                let at = (from + index as f64) * track.rate as f64 / RATE as f64;
                let Some(pair) = Track::at(samples, at) else { break };
                for value in pair {
                    let value =
                        if target.little_endian { value.to_le_bytes() } else { value.to_be_bytes() };
                    target.data.truncate(target.pos.max(target.data.len()));
                    target.data.splice(target.pos.min(target.data.len()).., value);
                    target.pos = target.data.len();
                }
                done += 1;
            }
            set(vm, this, LAST, (from + done as f64).into())?;
            Ok((done as f64).into())
        })
        .slot(LAST, Value::Number(0.0), Kind::Number)
        .build();
    vm.define("flash.media", "SoundMixer", "Object")
        .static_accessor("bufferTime", |_, _, _| Ok(Value::Int(0)), Some(nothing))
        .static_accessor(
            "soundTransform",
            |vm, _, _| {
                let known = host(vm).kept.get("sound").cloned().unwrap_or(Value::Null);
                Ok(copy_transform(vm, &known))
            },
            Some(|vm, _, args| {
                let volume = read_volume(vm, &arg(args, 0))?;
                let copy = copy_transform(vm, &arg(args, 0));
                host(vm).kept.insert("sound", copy);
                host(vm).mixer.voices().volume = volume;
                Ok(Value::Undefined)
            }),
        )
        .static_method("stopAll", |vm, _, _| {
            let mixer = &mut host(vm).mixer;
            mixer.channels.clear();
            mixer.voices().stop(|_| true);
            Ok(Value::Undefined)
        })
        .static_method("areSoundsInaccessible", |_, _, _| Ok(false.into()))
        .static_method("computeSpectrum", |vm, _, args| {
            let target = bytes::own(vm, &arg(args, 0))?;
            (target.data, target.pos) = (vec![0; 2048], 0);
            Ok(Value::Undefined)
        })
        .build();
}

fn number_of_last(vm: &mut Vm, this: &Value) -> Res<f64> {
    let last = get(vm, this, LAST)?;
    vm.to_number(&last)
}

fn size_of(vm: &mut Vm, this: &Value) -> Res<u32> {
    Ok(track_of(vm, this)?.map_or(0, |t| t.all().len() as u32))
}

fn set_pan(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let pan = number_arg(vm, args, 0, 0.0)?.clamp(-1.0, 1.0);
    let parts = [(1.0 - pan).sqrt(), 0.0, 0.0, (1.0 + pan).sqrt()];
    for (name, value) in PARTS.iter().zip(parts) {
        set(vm, this, name, value.into())?;
    }
    Ok(Value::Undefined)
}

#[cfg(test)]
mod tests {
    use rp_core::Sound as _;

    use super::*;

    fn track(samples: &[i16]) -> Arc<Track> {
        Arc::new(Track { samples: samples.iter().map(|n| [*n; 2]).collect(), whole: None, rate: RATE })
    }

    #[test]
    fn lead_in_is_skipped() {
        let mut track = Track { samples: (0..10).map(|n| [n; 2]).collect(), whole: None, rate: RATE };
        track.trim(&[3, 0], 4);
        assert_eq!(track.samples, [[3; 2], [4; 2], [5; 2], [6; 2]]);
        track.trim(&[200, 0], 4);
        assert!(track.samples.is_empty());
    }

    #[test]
    fn long_sounds_go_on_after_their_start() {
        let whole = Arc::new(OnceLock::new());
        let start = vec![[16384; 2]; 100];
        let track = Arc::new(Track { samples: start, whole: Some(whole.clone()), rate: RATE });
        let mixer = Mixer::default();
        mixer.start(Voice::new(track, 1, Source::Script));
        let mut output = mixer.output();
        let mut out = [[0.0; 2]; 50];
        output.fill(&mut out, RATE);
        assert_eq!(out, [[0.5; 2]; 50]);
        // The next part needs more than the start, so it waits for the rest.
        let work = std::thread::spawn(move || whole.set(vec![[16384; 2]; 120]).unwrap());
        let mut out = [[0.0; 2]; 80];
        output.fill(&mut out, RATE);
        work.join().unwrap();
        assert_eq!(out[..70], [[0.5; 2]; 70]);
        assert_eq!(out[70..], [[0.0; 2]; 10]);
    }

    #[test]
    fn loops_have_no_gap() {
        let mixer = Mixer::default();
        mixer.start(Voice::new(track(&[16384; 7]), 3, Source::Script));
        let mut out = [[0.0; 2]; 25];
        mixer.output().fill(&mut out, RATE);
        assert_eq!(out[..21], [[0.5; 2]; 21]);
        assert_eq!(out[21..], [[0.0; 2]; 4]);
        assert_eq!(mixer.voices().finished, [1]);
    }

    #[test]
    fn speakers_set_the_pace() {
        let mut mixer = Mixer::default();
        mixer.start(Voice::new(track(&[1000; 4410]), 1, Source::Script));
        let mut output = mixer.output();
        mixer.advance(1.0);
        assert_eq!(mixer.position(1), Some(0.0));
        output.fill(&mut [[0.0; 2]; 441], RATE);
        assert!((mixer.position(1).unwrap() - 10.0).abs() < 1e-6);
        // Without speakers the game keeps its own time.
        drop(output);
        mixer.advance(0.01);
        assert!((mixer.position(1).unwrap() - 20.0).abs() < 1e-6);
    }

    #[test]
    fn stopped_sounds_fade_out() {
        let mut mixer = Mixer::default();
        mixer.start(Voice::new(track(&[16384; 4410]), 1, Source::Script));
        let mut output = mixer.output();
        let mut out = [[0.0; 2]; 441];
        output.fill(&mut out, RATE);
        mixer.stop(1);
        output.fill(&mut out, RATE);
        assert!(out.windows(2).all(|w| (w[0][0] - w[1][0]).abs() < 0.01));
        assert_eq!(out[440], [0.0; 2]);
        let voices = mixer.voices();
        assert!(voices.list.is_empty() && voices.finished.is_empty());
    }

    #[test]
    fn other_rates_stay_smooth() {
        let wave = |at: f64| (at * 0.05).sin();
        let samples: Vec<i16> = (0..2000).map(|n| (wave(n as f64) * 16384.0) as i16).collect();
        let mixer = Mixer::default();
        mixer.start(Voice::new(track(&samples), 1, Source::Script));
        let mut out = [[0.0; 2]; 1500];
        mixer.output().fill(&mut out, 48_000);
        for (index, [left, _]) in out.iter().enumerate() {
            let expected = wave(index as f64 * RATE as f64 / 48_000.0) / 2.0;
            assert!((*left as f64 - expected).abs() < 0.001);
        }
    }
}

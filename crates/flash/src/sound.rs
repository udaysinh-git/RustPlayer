//! flash.media: decoding sounds and mixing everything that plays.

use std::rc::Rc;

use rp_avm2::builtins::{arg, bytes, int_arg, nothing, number_arg};
use rp_avm2::{Kind, Res, Value, Vm};
use rp_swf::{Sound, SoundFormat, SoundStart};

use crate::events::{self, get, set};
use crate::stage::{Id, host, symbol_of};

/// Samples per second handed to the app.
pub const RATE: u32 = 44_100;
/// Flash plays at most this many sounds at once.
const MAX_VOICES: usize = 32;
/// Longest sound to unpack: twenty minutes.
const MAX_SAMPLES: usize = RATE as usize * 60 * 20;

/// An unpacked sound.
pub struct Track {
    samples: Vec<[i16; 2]>,
    rate: u32,
}

impl Track {
    pub fn new(sound: &Sound) -> Rc<Self> {
        // MP3 sounds start with the number of samples to skip.
        let skip = if sound.format.codec == 2 { 2 } else { 0 };
        let data = sound.data.get(skip..).unwrap_or_default();
        let mut track = decode(sound.format, data);
        track.samples.truncate((sound.samples as usize).clamp(1, MAX_SAMPLES));
        Rc::new(track)
    }

    /// Joins the pieces of a timeline's soundtrack.
    pub fn stream(format: SoundFormat, blocks: &[&[u8]]) -> Rc<Self> {
        if format.codec == 2 {
            let data: Vec<u8> =
                blocks.iter().flat_map(|b| b.get(4..).unwrap_or_default()).copied().collect();
            return Rc::new(decode(format, &data));
        }
        let mut samples = Vec::new();
        for block in blocks {
            samples.extend(decode(format, block).samples);
        }
        samples.truncate(MAX_SAMPLES);
        Rc::new(Self { samples, rate: format.rate })
    }

    fn milliseconds(&self) -> f64 {
        self.samples.len() as f64 * 1000.0 / self.rate as f64
    }

    /// Sound between samples is a mix of its neighbours.
    fn at(&self, position: f64) -> Option<[f32; 2]> {
        let index = position as usize;
        let first = *self.samples.get(index)?;
        let second = self.samples.get(index + 1).copied().unwrap_or(first);
        let part = (position - index as f64) as f32;
        Some([0, 1].map(|i| {
            let (a, b) = (first[i] as f32, second[i] as f32);
            (a + (b - a) * part) / 32768.0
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
    Track { samples, rate }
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
pub struct Voice {
    number: i32,
    track: Rc<Track>,
    position: f64,
    start: f64,
    /// Times still to play, including this one.
    loops: i32,
    /// Left to left, left to right, right to left, right to right.
    volume: [f32; 4],
    channel: Option<Value>,
    /// Character for sounds started by timelines, the clip for soundtracks.
    source: Source,
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Script,
    Timeline(usize, u16),
    Stream(Id),
}

pub struct Mixer {
    voices: Vec<Voice>,
    next: i32,
    volume: [f32; 4],
    /// Part of a sample left over from the last frame.
    rest: f64,
    pub output: Vec<f32>,
}

impl Default for Mixer {
    fn default() -> Self {
        Self { voices: Vec::new(), next: 1, volume: FULL, rest: 0.0, output: Vec::new() }
    }
}

const FULL: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

impl Mixer {
    pub fn values(&self) -> impl Iterator<Item = Value> {
        self.voices.iter().filter_map(|v| v.channel.clone())
    }

    fn start(&mut self, mut voice: Voice) -> Option<i32> {
        if self.voices.len() >= MAX_VOICES || voice.track.samples.is_empty() {
            return None;
        }
        voice.number = self.next;
        self.next += 1;
        self.voices.push(voice);
        Some(self.next - 1)
    }

    fn find(&mut self, number: i32) -> Option<&mut Voice> {
        self.voices.iter_mut().find(|v| v.number == number)
    }

    /// Mixes some time into `output`. Returns channels that came to an end.
    fn mix(&mut self, seconds: f64) -> Vec<Value> {
        let exact = seconds * RATE as f64 + self.rest;
        let count = exact as usize;
        self.rest = exact - count as f64;
        let mut mixed = vec![0.0f32; count * 2];
        for voice in &mut self.voices {
            let step = voice.track.rate as f64 / RATE as f64;
            let v = voice.volume;
            for out in mixed.as_chunks_mut::<2>().0 {
                let mut sample = voice.track.at(voice.position);
                if sample.is_none() {
                    voice.loops -= 1;
                    if voice.loops <= 0 {
                        break;
                    }
                    voice.position = voice.start;
                    sample = voice.track.at(voice.position);
                }
                let Some([left, right]) = sample else {
                    voice.loops = 0;
                    break;
                };
                out[0] += left * v[0] + right * v[2];
                out[1] += left * v[1] + right * v[3];
                voice.position += step;
            }
        }
        let v = self.volume;
        for out in mixed.as_chunks_mut::<2>().0 {
            let [left, right] = *out;
            *out = [left * v[0] + right * v[2], left * v[1] + right * v[3]].map(|n| n.clamp(-1.0, 1.0));
        }
        self.output.extend(mixed);
        // Nobody is listening if this piles up.
        if self.output.len() > RATE as usize * 4 {
            self.output.clear();
        }
        let (over, playing) =
            std::mem::take(&mut self.voices).into_iter().partition(|v: &Voice| v.loops <= 0);
        self.voices = playing;
        let over: Vec<Voice> = over;
        over.into_iter().filter_map(|v| v.channel).collect()
    }
}

/// Plays one frame's worth of sound.
pub fn advance(vm: &mut Vm, milliseconds: f64) -> Res<()> {
    for channel in host(vm).mixer.mix(milliseconds / 1000.0) {
        events::send(vm, &channel, "soundComplete", false)?;
    }
    Ok(())
}

/// Carries out a sound command of a timeline.
pub fn timeline(vm: &mut Vm, library: usize, command: &SoundStart) {
    let source = Source::Timeline(library, command.id);
    let mixer = &mut host(vm).mixer;
    if command.stop {
        mixer.voices.retain(|v| v.source != source);
        return;
    }
    if command.only_once && mixer.voices.iter().any(|v| v.source == source) {
        return;
    }
    let Some(track) = host(vm).libraries[library].clone().track(command.id) else { return };
    host(vm).mixer.start(voice(track, command.loops as i32, source));
}

fn voice(track: Rc<Track>, loops: i32, source: Source) -> Voice {
    let loops = loops.max(1);
    Voice { number: 0, track, position: 0.0, start: 0.0, loops, volume: FULL, channel: None, source }
}

/// Starts or stops the soundtrack of the main timeline of a file.
pub fn stream(vm: &mut Vm, clip: Id, track: Rc<Track>, seconds: f64) {
    let mixer = &mut host(vm).mixer;
    if mixer.voices.iter().any(|v| v.source == Source::Stream(clip)) {
        return;
    }
    let mut voice = voice(track, 1, Source::Stream(clip));
    voice.position = seconds * voice.track.rate as f64;
    mixer.start(voice);
}

pub fn stop_stream(vm: &mut Vm, clip: Id) {
    host(vm).mixer.voices.retain(|v| v.source != Source::Stream(clip));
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
fn track_of(vm: &mut Vm, this: &Value) -> Res<Option<Rc<Track>>> {
    let data = get(vm, this, DATA)?;
    if let Value::Object(o) = data {
        if let rp_avm2::Native::Shared(track) = &vm.get(o).native {
            return Ok(track.clone().downcast::<Track>().ok());
        }
        return Ok(None);
    }
    let class = vm.class_of(this);
    let symbol = class.and_then(|c| symbol_of(vm, c));
    Ok(symbol.and_then(|(library, id)| host(vm).libraries[library].clone().track(id)))
}

fn keep_track(vm: &mut Vm, this: &Value, track: Track) -> Res<()> {
    let object = vm.alloc(vm.core.object);
    vm.get_mut(object).native = rp_avm2::Native::Shared(Rc::new(track));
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
    let mut voice = voice(track, loops, Source::Script);
    voice.start = start / 1000.0 * voice.track.rate as f64;
    voice.position = voice.start;
    voice.volume = volume;
    voice.channel = Some(channel.clone());
    let Some(number) = host(vm).mixer.start(voice) else { return Ok(Value::Null) };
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
            match host(vm).mixer.find(number) {
                Some(voice) => {
                    let position = voice.position * 1000.0 / voice.track.rate as f64;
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
                if let Some(voice) = host(vm).mixer.find(number) {
                    voice.volume = volume;
                }
                Ok(Value::Undefined)
            },
        )
        .method("stop", |vm, this, _| {
            // Remember where it was, for games that pause sounds this way.
            get(vm, this, "position")?;
            let number = number_of(vm, this)?;
            host(vm).mixer.voices.retain(|v| v.number != number);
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
            let mut done = 0;
            for index in 0..count {
                let at = (from + index as f64) * track.rate as f64 / RATE as f64;
                let Some(pair) = track.at(at) else { break };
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
                host(vm).mixer.volume = volume;
                Ok(Value::Undefined)
            }),
        )
        .static_method("stopAll", |vm, _, _| {
            host(vm).mixer.voices.clear();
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
    Ok(track_of(vm, this)?.map_or(0, |t| t.samples.len() as u32))
}

fn set_pan(vm: &mut Vm, this: &Value, args: &[Value]) -> Res<Value> {
    let pan = number_arg(vm, args, 0, 0.0)?.clamp(-1.0, 1.0);
    let parts = [(1.0 - pan).sqrt(), 0.0, 0.0, (1.0 + pan).sqrt()];
    for (name, value) in PARTS.iter().zip(parts) {
        set(vm, this, name, value.into())?;
    }
    Ok(Value::Undefined)
}

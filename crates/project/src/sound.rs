//! Turns MP3 and WAV files into sounds for a SWF file.

use rp_swf::{Sound, SoundFormat};

/// Samples in a second that a SWF file can have.
const RATES: [u32; 4] = [5512, 11025, 22050, 44100];
const MAX_SAMPLES: usize = 44100 * 60 * 60;

pub fn read(data: &[u8]) -> Result<Sound, String> {
    if data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WAVE") {
        read_wave(data)
    } else {
        read_mp3(data)
    }
}

// ----- MP3 -----

struct Frame {
    size: usize,
    rate: u32,
    samples: u32,
    stereo: bool,
    /// Where the sound starts, after the header and what describes the frame.
    body: usize,
}

const FAST: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const SLOW: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

/// Reads the header of a piece of an MP3 file.
fn frame(data: &[u8]) -> Option<Frame> {
    let [a, b, c, d] = *data.first_chunk()?;
    let version = b >> 3 & 3;
    // Eleven set bits, then a version that exists and layer 3.
    if a != 0xFF || b >> 5 != 7 || version == 1 || b >> 1 & 3 != 1 {
        return None;
    }
    let is_fast = version == 3;
    let table = if is_fast { FAST } else { SLOW };
    let kilobits = *table.get((c >> 4) as usize).filter(|n| **n > 0)?;
    let rate = *[44100, 48000, 32000].get((c >> 2 & 3) as usize)? >> [2, 0, 1, 0][version as usize];
    let samples = if is_fast { 1152 } else { 576 };
    let stereo = d >> 6 != 3;
    let size = (samples / 8 * kilobits * 1000 / rate + (c >> 1 & 1) as u32) as usize;
    let side = match (is_fast, stereo) {
        (true, true) => 32,
        (false, false) => 9,
        _ => 17,
    };
    Some(Frame { size, rate, samples, stereo, body: 4 + side })
}

/// Silence that the encoder added in front and at the end, from a frame that
/// has no sound but describes the others. `None` if it is an ordinary one.
fn described(data: &[u8], frame: &Frame) -> Option<(u32, u32)> {
    let info = data.get(frame.body..frame.size)?;
    if !info.starts_with(b"Xing") && !info.starts_with(b"Info") {
        return None;
    }
    let flags = info.get(7)?;
    let sizes = [4, 4, 100, 4];
    let skip: usize = (0..4).filter(|bit| flags >> bit & 1 == 1).map(|bit| sizes[bit]).sum();
    // The encoder's name, then what it did, with two numbers of 12 bits.
    let padding = info.get(8 + skip + 21..).and_then(|rest| rest.first_chunk::<3>());
    let (front, end) = padding.map_or((0, 0), |[a, b, c]| {
        ((*a as u32) << 4 | (*b as u32) >> 4, (*b as u32 & 15) << 8 | *c as u32)
    });
    Some((front, end))
}

fn read_mp3(data: &[u8]) -> Result<Sound, String> {
    // Titles and pictures come first, with their length in four times 7 bits.
    let mut at = match data.first_chunk::<10>() {
        Some([b'I', b'D', b'3', _, _, _, size @ ..]) => {
            10 + size.iter().fold(0, |all, n| all << 7 | (*n & 0x7F) as usize)
        }
        _ => 0,
    };
    let is_start = |at: usize| {
        let first = frame(data.get(at..)?)?;
        // Other data can look like a frame, but not twice in a row.
        let next = data.get(at + first.size..)?;
        (next.len() < 4 || frame(next).is_some() || next.starts_with(b"TAG")).then_some(())
    };
    while at < data.len() && is_start(at).is_none() {
        at += 1;
    }
    let first = data.get(at..).and_then(frame).ok_or("it is not an MP3 or WAV file")?;
    if !RATES.contains(&first.rate) {
        return Err(format!(
            "it has {} samples a second, which Flash cannot play. Save it with 44100, or as a WAV file",
            first.rate
        ));
    }
    let mut silence = None;
    if let Some(found) = described(&data[at..], &first) {
        silence = Some(found).filter(|(front, _)| *front > 0);
        at += first.size;
    }
    let mut sound = Vec::new();
    let mut samples = 0;
    while let Some(next) = data.get(at..).and_then(frame) {
        let Some(bytes) = data.get(at..at + next.size) else { break };
        sound.extend(bytes);
        samples += next.samples;
        at += next.size;
    }
    if samples == 0 {
        return Err("it has no sound in it".into());
    }
    // Decoders add 529 samples of silence of their own.
    let (front, end) = silence.map_or((0, 0), |(front, end)| (front + 529, end.saturating_sub(529)));
    let out = [&(front as u16).to_le_bytes(), &sound[..]].concat();
    let format = SoundFormat { codec: 2, rate: first.rate, wide: true, stereo: first.stereo };
    Ok(Sound { format, samples: samples.saturating_sub(front + end), data: out })
}

// ----- WAV -----

/// Turns one sample into a number from -1 to 1.
fn sample(bytes: &[u8], is_float: bool) -> f32 {
    match *bytes {
        [a] => (a as f32 - 128.0) / 128.0,
        [a, b] => i16::from_le_bytes([a, b]) as f32 / 32768.0,
        [a, b, c] => i32::from_le_bytes([0, a, b, c]) as f32 / 2_147_483_648.0,
        [a, b, c, d] if is_float => f32::from_le_bytes([a, b, c, d]),
        [a, b, c, d] => i32::from_le_bytes([a, b, c, d]) as f32 / 2_147_483_648.0,
        _ => 0.0,
    }
}

fn read_wave(data: &[u8]) -> Result<Sound, String> {
    let mut rest = &data[12..];
    let (mut head, mut body) = (None, None);
    while let Some((start, after)) = rest.split_first_chunk::<8>() {
        let size = u32::from_le_bytes([start[4], start[5], start[6], start[7]]) as usize;
        let chunk = &after[..size.min(after.len())];
        match &start[..4] {
            b"fmt " => head = Some(chunk),
            b"data" => body = body.or(Some(chunk)),
            _ => {}
        }
        rest = after.get(size + size % 2..).unwrap_or_default();
    }
    let (Some(head), Some(body)) = (head.filter(|h| h.len() >= 16), body) else {
        return Err("it is damaged".into());
    };
    let word = |at: usize| head.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    // Newer files keep the real format further on.
    let kind = if word(0) == 0xFFFE { word(24) } else { word(0) };
    let (channels, bits) = (word(2) as usize, word(14));
    let rate = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
    let is_known = matches!((kind, bits), (1, 8 | 16 | 24 | 32) | (3, 32));
    if !is_known || channels == 0 || !(1000..=384_000).contains(&rate) {
        return Err("it is packed in a way we cannot read. Save it as PCM with 16 bits".into());
    }
    let width = bits as usize / 8;
    let stereo = channels > 1;
    let frames: Vec<[f32; 2]> = body
        .chunks_exact(width * channels)
        .map(|frame| {
            let left = sample(&frame[..width], kind == 3);
            [left, if stereo { sample(&frame[width..width * 2], kind == 3) } else { left }]
        })
        .collect();
    let new_rate = if RATES.contains(&rate) { rate } else { 44100 };
    let count = (frames.len() as u64 * new_rate as u64 / rate as u64) as usize;
    if count == 0 || count > MAX_SAMPLES {
        return Err("it is empty or longer than an hour".into());
    }
    let mut out = Vec::with_capacity(count * 4);
    for index in 0..count {
        let position = index as f64 * rate as f64 / new_rate as f64;
        let (at, part) = (position as usize, position.fract() as f32);
        let here = frames[at.min(frames.len() - 1)];
        let next = frames[(at + 1).min(frames.len() - 1)];
        for (from, to) in here.into_iter().zip(next).take(1 + stereo as usize) {
            let value = from + (to - from) * part;
            out.extend(((value * 32768.0).round() as i16).to_le_bytes());
        }
    }
    let format = SoundFormat { codec: 3, rate: new_rate, wide: true, stereo };
    Ok(Sound { format, samples: count as u32, data: out })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(kind: u16, channels: u16, rate: u32, bits: u16, body: &[u8]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
        out.extend(kind.to_le_bytes());
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend([0; 6]);
        out.extend(bits.to_le_bytes());
        out.extend(b"data");
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }

    #[test]
    fn waves_keep_their_samples() {
        let sound = read(&wave(1, 1, 22050, 16, &[1, 2, 0xFF, 0x7F, 0, 0x80])).unwrap();
        assert_eq!((sound.samples, &sound.data[..]), (3, &[1, 2, 0xFF, 0x7F, 0, 0x80][..]));
        assert_eq!(sound.format, SoundFormat { codec: 3, rate: 22050, wide: true, stereo: false });
        let sound = read(&wave(1, 2, 44100, 8, &[128, 192])).unwrap();
        assert_eq!((sound.samples, &sound.data[..]), (1, &[0, 0, 0, 64][..]));
        let floats: Vec<u8> = [0.5f32, 7.0].iter().flat_map(|f| f.to_le_bytes()).collect();
        assert_eq!(read(&wave(3, 1, 44100, 32, &floats)).unwrap().data, [0, 64, 0xFF, 0x7F]);
    }

    #[test]
    fn other_rates_are_changed() {
        let sound = read(&wave(1, 1, 48000, 16, &[0; 960])).unwrap();
        assert_eq!((sound.samples, sound.format.rate), (441, 44100));
    }

    /// A file of `count` frames of 128 kilobits, 44100 samples and two channels.
    fn mp3(count: usize, first: impl Fn(&mut [u8])) -> Vec<u8> {
        let mut frame = vec![0; 417];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0]);
        let mut out = b"ID3\x03\0\0\0\0\x01\x02".to_vec();
        out.extend([0xFF; 130]);
        out.extend(frame.repeat(count));
        first(&mut out[140..557]);
        out.extend(b"TAG and a title");
        out
    }

    #[test]
    fn mp3_files_are_measured() {
        let sound = read(&mp3(3, |_| {})).unwrap();
        assert_eq!((sound.samples, sound.data.len()), (3 * 1152, 2 + 3 * 417));
        assert_eq!(sound.format, SoundFormat { codec: 2, rate: 44100, wide: true, stereo: true });
    }

    #[test]
    fn added_silence_is_left_out() {
        let sound = read(&mp3(4, |frame| {
            frame[36..44].copy_from_slice(b"Info\0\0\0\x0F");
            // 576 samples in front and 1000 at the end.
            frame[36 + 8 + 112 + 21..][..3].copy_from_slice(&[0x24, 0x03, 0xE8]);
        }));
        let sound = sound.unwrap();
        assert_eq!((sound.samples, sound.data.len()), (3 * 1152 - 1576, 2 + 3 * 417));
        assert_eq!(sound.data[..2], 1105u16.to_le_bytes());
    }

    #[test]
    fn broken_files_are_refused() {
        assert!(read(b"").is_err() && read(&[0xFF; 5000]).is_err() && read(b"RIFF\0\0\0\0WAVE").is_err());
        let good = [wave(1, 2, 44100, 16, &[9; 64]), mp3(2, |_| {})];
        for file in good {
            for length in 0..file.len() {
                let _ = read(&file[..length]);
            }
        }
        assert!(read(&wave(1, 0, 44100, 16, &[0; 8])).is_err() && read(&wave(2, 1, 44100, 4, &[0; 8])).is_err());
    }
}

//! Sends what a game plays to the speakers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};
use rp_core::Sound;

pub struct Speaker {
    /// The device went away, for example because headphones were unplugged.
    lost: Arc<AtomicBool>,
    /// Sound stops when this is dropped.
    _stream: Stream,
}

impl Speaker {
    pub fn new(sound: Box<dyn Sound>) -> Result<Self, Box<dyn std::error::Error>> {
        let device = cpal::default_host().default_output_device().ok_or("no sound device")?;
        let supported = device.default_output_config()?;
        let format = supported.sample_format();
        let config = supported.config();
        let lost = Arc::new(AtomicBool::new(false));
        let flag = lost.clone();
        let stream = match format {
            SampleFormat::F32 => open::<f32>(&device, config, sound, flag)?,
            SampleFormat::I16 => open::<i16>(&device, config, sound, flag)?,
            SampleFormat::U16 => open::<u16>(&device, config, sound, flag)?,
            SampleFormat::I32 => open::<i32>(&device, config, sound, flag)?,
            other => return Err(format!("sound format {other} is not supported").into()),
        };
        stream.play()?;
        Ok(Self { lost, _stream: stream })
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}

fn open<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    mut sound: Box<dyn Sound>,
    lost: Arc<AtomicBool>,
) -> Result<Stream, cpal::Error> {
    let channels = usize::from(config.channels).max(1);
    let rate = config.sample_rate;
    let mut pairs = Vec::new();
    device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            pairs.resize(out.len().div_ceil(channels), [0.0; 2]);
            sound.fill(&mut pairs, rate);
            for (frame, [left, right]) in out.chunks_mut(channels).zip(&pairs) {
                if let [only] = frame {
                    *only = T::from_sample((left + right) / 2.0);
                    continue;
                }
                for (index, sample) in frame.iter_mut().enumerate() {
                    *sample = T::from_sample([*left, *right].get(index).copied().unwrap_or(0.0));
                }
            }
        },
        move |error| match error.kind() {
            ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => {
                lost.store(true, Ordering::Relaxed);
            }
            // The computer was too busy for a moment. Sound goes on by itself.
            ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {}
            _ => eprintln!("Sound problem: {error}"),
        },
        None,
    )
}

//! Sends what a game plays to the speakers.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

/// Samples per second and channel that machines produce.
const RATE: f64 = 44_100.0;
/// Most sound to keep waiting: a fifth of a second. More would be heard late.
const LONGEST: usize = 8820;
/// Sound to collect before starting, so that uneven frames do not cause gaps.
const CUSHION: usize = 2646;

#[derive(Default)]
struct Queue {
    samples: VecDeque<[f32; 2]>,
    /// Position between the first two samples.
    part: f64,
    started: bool,
}

impl Queue {
    fn next(&mut self, step: f64) -> [f32; 2] {
        self.started |= self.samples.len() >= CUSHION;
        if !self.started {
            return [0.0; 2];
        }
        let Some(first) = self.samples.front().copied() else {
            self.started = false;
            return [0.0; 2];
        };
        let second = self.samples.get(1).copied().unwrap_or(first);
        let part = self.part as f32;
        self.part += step;
        while self.part >= 1.0 {
            self.part -= 1.0;
            self.samples.pop_front();
        }
        [0, 1].map(|i| first[i] + (second[i] - first[i]) * part)
    }
}

pub struct Speaker {
    queue: Arc<Mutex<Queue>>,
    /// Sound stops when this is dropped.
    _stream: Stream,
}

impl Speaker {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let device = cpal::default_host().default_output_device().ok_or("no sound device")?;
        let supported = device.default_output_config()?;
        let format = supported.sample_format();
        let config = supported.config();
        let queue = Arc::new(Mutex::new(Queue::default()));
        let shared = queue.clone();
        let stream = match format {
            SampleFormat::F32 => open::<f32>(&device, config, shared)?,
            SampleFormat::I16 => open::<i16>(&device, config, shared)?,
            SampleFormat::U16 => open::<u16>(&device, config, shared)?,
            SampleFormat::I32 => open::<i32>(&device, config, shared)?,
            other => return Err(format!("sound format {other} is not supported").into()),
        };
        stream.play()?;
        Ok(Self { queue, _stream: stream })
    }

    /// Adds samples, left and right in turn.
    pub fn push(&self, samples: &[f32]) {
        let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        queue.samples.extend(samples.as_chunks::<2>().0);
        let extra = queue.samples.len().saturating_sub(LONGEST);
        queue.samples.drain(..extra);
    }
}

fn open<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: StreamConfig,
    queue: Arc<Mutex<Queue>>,
) -> Result<Stream, cpal::Error> {
    let channels = usize::from(config.channels).max(1);
    let step = RATE / f64::from(config.sample_rate);
    device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
            for frame in out.chunks_mut(channels) {
                let [left, right] = queue.next(step);
                if let [only] = frame {
                    *only = T::from_sample((left + right) / 2.0);
                    continue;
                }
                for (index, sample) in frame.iter_mut().enumerate() {
                    *sample = T::from_sample([left, right].get(index).copied().unwrap_or(0.0));
                }
            }
        },
        |error| eprintln!("Sound problem: {error}"),
        None,
    )
}

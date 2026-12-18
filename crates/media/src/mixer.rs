//! Sounds that must come at once, many of them close together or on top of
//! each other (the games' notes): one output kept open, mixed here.
//!
//! ```text
//! appsrc (blocks mixed on demand) → audioconvert → audioresample → pulsesink
//! ```
//!
//! [`crate::sound`] opens an output per sound, which is fine for the odd
//! message but late and uneven for a melody. Marked `harmony.stream`, so it
//! never ends up in a transmission.

use std::sync::{Arc, Mutex};

use gst::prelude::*;
use gstreamer as gst;

use crate::MediaError;
use crate::clip::audio_sink;
use crate::util::make_with;

/// Samples per second of what [`Mixer::play`] takes (mono).
pub const RATE: u32 = 48_000;
/// 10 ms.
const BLOCK: usize = RATE as usize / 100;
/// More at once than anyone can tell apart; the oldest gives way.
const MAX_VOICES: usize = 16;

struct Voice {
    samples: Arc<[f32]>,
    at: usize,
    volume: f32,
}

/// An open output; dropping it closes it (and cuts what still sounds).
pub struct Mixer {
    pipeline: gst::Pipeline,
    voices: Arc<Mutex<Vec<Voice>>>,
}

impl Mixer {
    pub fn new() -> Result<Self, MediaError> {
        let pipeline = gst::Pipeline::with_name("harmony-mixer");
        let src = make_with(
            "appsrc",
            &[
                ("format", "time"),
                // Two blocks ahead at most: what waits here is delay.
                ("max-bytes", &(2 * BLOCK * size_of::<f32>()).to_string()),
            ],
        )?;
        let caps = gst::Caps::builder("audio/x-raw")
            .field("format", "F32LE")
            .field("layout", "interleaved")
            .field("rate", RATE as i32)
            .field("channels", 1i32)
            .build();
        src.set_property("caps", caps);
        let voices: Arc<Mutex<Vec<Voice>>> = Arc::default();
        let mixed = voices.clone();
        let blocks = Mutex::new(0u64);
        src.connect("need-data", false, move |values| {
            let src = values.first()?.get::<gst::Element>().ok()?;
            let block = mix(&mut *mixed.lock().ok()?);
            let mut count = blocks.lock().ok()?;
            let bytes: Vec<u8> = block.iter().flat_map(|s| s.to_le_bytes()).collect();
            let mut buffer = gst::Buffer::from_mut_slice(bytes);
            if let Some(buffer) = buffer.get_mut() {
                let length = gst::ClockTime::from_mseconds(10);
                buffer.set_pts(length * *count);
                buffer.set_duration(length);
            }
            *count += 1;
            let _ = src.emit_by_name::<gst::FlowReturn>("push-buffer", &[&buffer]);
            None
        });
        let sink = audio_sink("harmony-game", "game")?;
        // A name of its own: the desktop remembers one volume per
        // `application.name`, and the home page's music leaves its low one
        // under "Harmony".
        crate::util::set_props(
            &sink,
            &[(
                "stream-properties",
                "props,media.name=harmony-game,application.name=\"Harmony (jogos)\",\
                 harmony.stream=game",
            )],
        );
        // Microseconds; 200 ms by default.
        crate::util::set_props(
            &sink,
            &[("buffer-time", "40000"), ("latency-time", "10000")],
        );
        // Development: where the voices go (see `sound`).
        if let Ok(target) = std::env::var("HARMONY_VOICE_OUTPUT") {
            crate::util::set_props(&sink, &[("device", &target)]);
        }
        let elements = [
            src,
            make_with("audioconvert", &[])?,
            make_with("audioresample", &[])?,
            sink,
        ];
        pipeline.add_many(&elements)?;
        gst::Element::link_many(&elements)?;
        let mixer = Self { pipeline, voices };
        mixer.pipeline.set_state(gst::State::Playing)?;
        Ok(mixer)
    }

    /// Plays `samples` ([`RATE`], mono) from now, over whatever else sounds;
    /// `volume` is linear, 0.0 to 1.0.
    pub fn play(&self, samples: Arc<[f32]>, volume: f64) {
        if let Ok(mut voices) = self.voices.lock() {
            if voices.len() >= MAX_VOICES {
                voices.remove(0);
            }
            voices.push(Voice {
                samples,
                at: 0,
                volume: volume.clamp(0.0, 1.0) as f32,
            });
        }
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

/// The next block; voices that ended leave.
fn mix(voices: &mut Vec<Voice>) -> [f32; BLOCK] {
    let mut block = [0.0; BLOCK];
    for voice in voices.iter_mut() {
        for (out, sample) in block.iter_mut().zip(&voice.samples[voice.at..]) {
            *out += sample * voice.volume;
        }
        voice.at = (voice.at + BLOCK).min(voice.samples.len());
    }
    voices.retain(|v| v.at < v.samples.len());
    block.map(|s| s.clamp(-1.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(value: f32, len: usize, volume: f32) -> Voice {
        Voice {
            samples: vec![value; len].into(),
            at: 0,
            volume,
        }
    }

    #[test]
    fn mixes_until_each_voice_ends() {
        let mut voices = vec![voice(0.5, BLOCK + 10, 0.5), voice(0.25, 20, 1.0)];
        let first = mix(&mut voices);
        assert_eq!((first[0], first[19], first[20]), (0.5, 0.5, 0.25));
        assert_eq!(voices.len(), 1);
        let second = mix(&mut voices);
        assert_eq!((second[9], second[10]), (0.25, 0.0));
        assert!(voices.is_empty());
        assert_eq!(mix(&mut voices), [0.0; BLOCK]);
    }

    /// Four short notes, 300 ms apart (record the null sink to look at them).
    #[test]
    #[ignore = "needs a sound server; set HARMONY_VOICE_OUTPUT to a null sink"]
    fn plays_notes_on_time() {
        gst::init().expect("GStreamer");
        let mixer = Mixer::new().expect("mixer");
        let note: Arc<[f32]> = (0..RATE / 10)
            .map(|i| 0.3 * (i as f32 * 440.0 * std::f32::consts::TAU / RATE as f32).sin())
            .collect();
        std::thread::sleep(std::time::Duration::from_millis(700));
        for _ in 0..4 {
            mixer.play(note.clone(), 1.0);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        let bus = mixer.pipeline.bus().expect("bus");
        assert!(bus.pop_filtered(&[gst::MessageType::Error]).is_none());
        assert!(mixer.voices.lock().expect("voices").is_empty());
    }

    #[test]
    fn never_goes_over_full_scale() {
        let mut voices = vec![voice(0.8, 10, 1.0), voice(0.8, 10, 1.0)];
        assert_eq!(mix(&mut voices)[0], 1.0);
    }
}

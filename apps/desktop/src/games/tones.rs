//! The games' sounds, made here rather than recorded: a soft marimba, like
//! the interface's own sounds (no hard attack, little above 2.5 kHz).

use std::cell::OnceCell;
use std::f32::consts::TAU;
use std::sync::Arc;

use harmony_media::mixer::{Mixer, RATE};

use super::echo::{Cue, Pad};

/// Each sector's note, clockwise from the top: G, B, D and E, from the
/// G major pentatonic the interface's sounds use.
const NOTES: [f32; 4] = [392.0, 493.9, 587.3, 329.6];

type Samples = Arc<[f32]>;

/// The notes, made once, and the output while a game is on.
#[derive(Default)]
pub struct Tones {
    made: OnceCell<([Samples; 4], Samples, Samples)>,
    output: std::cell::RefCell<Option<Mixer>>,
}

impl Tones {
    /// Opens the output, before the first note is due.
    pub fn open(&self) {
        let mut output = self.output.borrow_mut();
        if output.is_none() {
            match Mixer::new() {
                Ok(mixer) => *output = Some(mixer),
                Err(err) => tracing::warn!("the game plays without sound: {err}"),
            }
        }
    }

    pub fn close(&self) {
        self.output.take();
    }

    pub fn play(&self, cue: Cue) {
        let (notes, mark, fail) = self
            .made
            .get_or_init(|| (NOTES.map(marimba), mark(), fading_flame()));
        let samples = match cue {
            Cue::Note(pad) => &notes[usize::from(pad % Pad::try_from(NOTES.len()).unwrap_or(1))],
            Cue::Mark => mark,
            Cue::Fail => fail,
        };
        if let Some(mixer) = self.output.borrow().as_ref() {
            let volume = crate::settings::gain(crate::settings::sound().interface);
            mixer.play(samples.clone(), volume);
        }
    }
}

/// `seconds` of `wave` (time to value).
fn render(seconds: f32, mut wave: impl FnMut(f32) -> f32) -> Vec<f32> {
    let count = (seconds * RATE as f32) as usize;
    let end = 0.02 * RATE as f32;
    (0..count)
        .map(|i| {
            // Ends at zero: no click.
            let fade = ((count - i) as f32 / end).min(1.0);
            wave(i as f32 / RATE as f32) * fade
        })
        .collect()
}

fn marimba_wave(freq: f32, t: f32) -> f32 {
    let attack = (t / 0.009).min(1.0);
    let attack = attack * attack * (3.0 - 2.0 * attack);
    let tone = |ratio: f32, decay: f32| (TAU * freq * ratio * t).sin() * (-t / decay).exp();
    attack * (tone(1.0, 0.26) + 0.22 * tone(2.0, 0.12) + 0.10 * tone(4.0, 0.05))
}

fn marimba(freq: f32) -> Samples {
    render(0.9, |t| 0.30 * marimba_wave(freq, t)).into()
}

/// A new modifier: two low notes, a fifth apart.
fn mark() -> Samples {
    render(1.2, |t| {
        let second = t - 0.16;
        let mut sum = marimba_wave(196.0, t);
        if second > 0.0 {
            sum += marimba_wave(293.7, second);
        }
        0.26 * sum
    })
    .into()
}

/// A flame going out: a breath that darkens and a note that sinks.
fn fading_flame() -> Samples {
    let mut noise = 0x2545_f491_u32;
    let (mut low, mut lower) = (0.0f32, 0.0f32);
    let mut phase = 0.0f32;
    render(1.1, move |t| {
        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        let white = noise as f32 / u32::MAX as f32 * 2.0 - 1.0;
        let cutoff = 160.0 + 700.0 * (-t / 0.25).exp();
        let k = 1.0 - (-TAU * cutoff / RATE as f32).exp();
        low += (white - low) * k;
        lower += (low - lower) * k;
        let breath = lower * (t / 0.04).min(1.0) * (-t / 0.3).exp();
        phase += TAU * (110.0 + 110.0 * (-t / 0.35).exp()) / RATE as f32;
        let sinking = phase.sin() * (t / 0.02).min(1.0) * (-t / 0.35).exp();
        0.9 * breath + 0.20 * sinking
    })
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Soft: nothing near full scale, no step at either end.
    #[test]
    fn sounds_are_soft() {
        let all = NOTES
            .iter()
            .map(|f| marimba(*f))
            .chain([mark(), fading_flame()]);
        for samples in all {
            let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!((0.05..0.6).contains(&peak), "peak {peak}");
            assert!(samples[0].abs() < 0.01);
            assert!(samples.last().is_some_and(|s| s.abs() < 0.01));
        }
    }
}

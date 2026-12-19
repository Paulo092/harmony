//! The games' sounds, made here rather than recorded: a soft marimba, like
//! the interface's own sounds (no hard attack, little above 2.5 kHz).

use std::cell::{OnceCell, RefCell};
use std::f32::consts::TAU;
use std::sync::Arc;

use harmony_media::mixer::{Mixer, RATE};

use super::echo::{self, Pad};
use super::flare::{self, PUFF, Size};

/// Each sector's note, clockwise from the top: G, B, D and E, from the
/// G major pentatonic the interface's sounds use.
const NOTES: [f32; 4] = [392.0, 493.9, 587.3, 329.6];

type Samples = Arc<[f32]>;

/// The output, open while a game is on.
#[derive(Default)]
struct Output(RefCell<Option<Mixer>>);

impl Output {
    /// Before the first sound is due.
    fn open(&self) {
        let mut output = self.0.borrow_mut();
        if output.is_none() {
            match Mixer::new() {
                Ok(mixer) => *output = Some(mixer),
                Err(err) => tracing::warn!("the game plays without sound: {err}"),
            }
        }
    }

    fn close(&self) {
        self.0.take();
    }

    fn play(&self, samples: &Samples) {
        if let Some(mixer) = self.0.borrow().as_ref() {
            let volume = crate::settings::gain(crate::settings::sound().interface);
            mixer.play(samples.clone(), volume);
        }
    }
}

struct EchoSounds {
    notes: [Samples; 4],
    mark: Samples,
    fail: Samples,
}

/// "Eco de Brasas": its sounds, made once.
#[derive(Default)]
pub struct EchoTones {
    made: OnceCell<EchoSounds>,
    output: Output,
}

impl EchoTones {
    pub fn open(&self) {
        self.output.open();
    }

    pub fn close(&self) {
        self.output.close();
    }

    pub fn play(&self, cue: echo::Cue) {
        let made = self.made.get_or_init(|| EchoSounds {
            notes: NOTES.map(marimba),
            mark: mark(),
            fail: fading_flame(),
        });
        self.output.play(match cue {
            echo::Cue::Note(pad) => {
                &made.notes[usize::from(pad % Pad::try_from(NOTES.len()).unwrap_or(1))]
            }
            echo::Cue::Mark => &made.mark,
            echo::Cue::Fail => &made.fail,
        });
    }
}

struct FlareSounds {
    shot: Samples,
    puff: Samples,
    /// Large, medium, small.
    split: [Samples; 3],
    clang: Samples,
    burst: Samples,
    hit: Samples,
    wave: Samples,
    count: Samples,
}

impl FlareSounds {
    fn make() -> Self {
        Self {
            shot: spit(),
            puff: puff(),
            split: [(130.8, 420.0), (196.0, 620.0), (293.7, 900.0)]
                .map(|(note, cutoff)| crumble(note, cutoff)),
            clang: clang(),
            burst: crumble(98.0, 1100.0),
            hit: fading_flame(),
            wave: mark(),
            count: render(0.35, |t| 0.22 * marimba_wave(392.0, t)).into(),
        }
    }
}

/// "Hyperflare": its sounds, made once.
#[derive(Default)]
pub struct FlareTones {
    made: OnceCell<FlareSounds>,
    output: Output,
}

impl FlareTones {
    pub fn open(&self) {
        self.output.open();
    }

    pub fn close(&self) {
        self.output.close();
    }

    pub fn play(&self, cue: flare::Cue) {
        let made = self.made.get_or_init(FlareSounds::make);
        self.output.play(match cue {
            flare::Cue::Shot => &made.shot,
            flare::Cue::Thrust => &made.puff,
            flare::Cue::Split(Size::Large) => &made.split[0],
            flare::Cue::Split(Size::Medium) => &made.split[1],
            flare::Cue::Split(Size::Small) => &made.split[2],
            flare::Cue::Clang => &made.clang,
            flare::Cue::Burst => &made.burst,
            flare::Cue::Hit => &made.hit,
            flare::Cue::Wave => &made.wave,
            flare::Cue::Count => &made.count,
        });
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

/// Noise through two low-pass filters in a row: breath, not hiss.
struct Breath {
    noise: u32,
    low: f32,
    lower: f32,
}

impl Breath {
    fn new() -> Self {
        Self {
            noise: 0x2545_f491,
            low: 0.0,
            lower: 0.0,
        }
    }

    fn next(&mut self, cutoff: f32) -> f32 {
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        let white = self.noise as f32 / u32::MAX as f32 * 2.0 - 1.0;
        let k = 1.0 - (-TAU * cutoff / RATE as f32).exp();
        self.low += (white - self.low) * k;
        self.lower += (self.low - self.lower) * k;
        self.lower
    }
}

/// A flame going out: a breath that darkens and a note that sinks.
fn fading_flame() -> Samples {
    let mut breath = Breath::new();
    let mut phase = 0.0f32;
    render(1.1, move |t| {
        let wind =
            breath.next(160.0 + 700.0 * (-t / 0.25).exp()) * (t / 0.04).min(1.0) * (-t / 0.3).exp();
        phase += TAU * (110.0 + 110.0 * (-t / 0.35).exp()) / RATE as f32;
        let sinking = phase.sin() * (t / 0.02).min(1.0) * (-t / 0.35).exp();
        0.9 * wind + 0.20 * sinking
    })
    .into()
}

/// A shot: a short, quiet note that slides down; it comes often.
fn spit() -> Samples {
    let mut phase = 0.0f32;
    render(0.16, move |t| {
        phase += TAU * (330.0 + 440.0 * (-t / 0.045).exp()) / RATE as f32;
        0.11 * phase.sin() * (t / 0.006).min(1.0) * (-t / 0.05).exp()
    })
    .into()
}

/// The engine: a low breath that swells and fades over two [`PUFF`]s, so
/// one after the other make an even sound.
fn puff() -> Samples {
    let mut breath = Breath::new();
    let length = 2.0 * PUFF;
    render(length, move |t| {
        let swell = (std::f32::consts::PI * t / length).sin().powi(2);
        0.9 * swell * breath.next(260.0)
    })
    .into()
}

/// A rock that comes apart: a low wooden note in a puff of dust.
fn crumble(note: f32, cutoff: f32) -> Samples {
    let mut breath = Breath::new();
    render(0.7, move |t| {
        let dust = breath.next(cutoff * (0.35 + 0.65 * (-t / 0.12).exp()))
            * (t / 0.012).min(1.0)
            * (-t / 0.14).exp();
        0.9 * dust + 0.20 * marimba_wave(note, t)
    })
    .into()
}

/// A shot on metal: two partials out of tune, as a small bell.
fn clang() -> Samples {
    render(0.5, |t| {
        let tone = |freq: f32, decay: f32| (TAU * freq * t).sin() * (-t / decay).exp();
        (t / 0.008).min(1.0) * (0.11 * tone(587.3, 0.16) + 0.06 * tone(1384.0, 0.08))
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
        let flare = FlareSounds::make();
        let all = all.chain(flare.split).chain([
            flare.shot,
            flare.puff,
            flare.clang,
            flare.burst,
            flare.count,
        ]);
        for samples in all {
            let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
            assert!((0.05..0.6).contains(&peak), "peak {peak}");
            assert!(samples[0].abs() < 0.01);
            assert!(samples.last().is_some_and(|s| s.abs() < 0.01));
        }
    }
}

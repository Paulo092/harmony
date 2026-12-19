//! The voice changer: ready-made voices for our own microphone, applied on
//! this computer before the voice is encoded (see [`crate::voice`]), so
//! everyone in the room hears the changed voice and no server is involved.
//!
//! ```text
//! gate → pitch and throat → drive → rumble cut → crush → ring → band → tremolo
//!      → chorus → echo → reverb → gain → limiter
//! ```
//!
//! A [`Voice`](VoiceEffect) is only a list of values ([`Recipe`]). Pitch and
//! throat size are in [`crate::pitch`]; the rest is here. All of it works on
//! 48 kHz mono, one sample after the other, whatever the block size.

use std::f32::consts::{FRAC_1_SQRT_2, TAU};
use std::sync::{Arc, Mutex};

use gst::prelude::*;
use gstreamer as gst;

use crate::pitch::{Pitch, Shifter};

/// Samples per second of the voice.
pub const RATE: u32 = 48_000;
const RATE_F: f32 = RATE as f32;

/// How long a test recording takes.
pub const RECORD_SECONDS: u32 = 3;
const RECORD_SAMPLES: usize = (RATE * RECORD_SECONDS) as usize;
/// Skipped before a recording: the click that asked for it.
const RECORD_SKIP: usize = RATE as usize / 5;

/// A voice to speak with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VoiceEffect {
    Robot,
    Radio,
    Ghost,
    Squirrel,
    Orc,
    Demon,
    Alien,
}

impl VoiceEffect {
    pub const ALL: [Self; 7] = [
        Self::Robot,
        Self::Radio,
        Self::Ghost,
        Self::Squirrel,
        Self::Orc,
        Self::Demon,
        Self::Alien,
    ];

    /// For files and the command line.
    pub fn id(self) -> &'static str {
        match self {
            Self::Robot => "robot",
            Self::Radio => "radio",
            Self::Ghost => "ghost",
            Self::Squirrel => "squirrel",
            Self::Orc => "orc",
            Self::Demon => "demon",
            Self::Alien => "alien",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|effect| effect.id() == id)
    }

    fn recipe(self) -> Recipe {
        match self {
            // One note for everything, as if a machine read it out.
            Self::Robot => Recipe {
                pitch: Pitch::Fixed(105.0),
                crush: Some(Crush {
                    bits: 7,
                    hold: 4,
                    mix: 0.35,
                }),
                ring: Some(Ring {
                    hz: 52.0,
                    mix: 0.25,
                }),
                echo: Some(Echo {
                    ms: 11.0,
                    feedback: 0.45,
                    mix: 0.35,
                }),
                gain: 1.3,
                ..Recipe::PLAIN
            },
            Self::Radio => Recipe {
                drive: 5.0,
                band: Some((420.0, 2900.0)),
                gain: 0.42,
                ..Recipe::PLAIN
            },
            Self::Ghost => Recipe {
                band: Some((220.0, 7000.0)),
                tremolo: Some(Wobble {
                    hz: 4.2,
                    depth: 0.45,
                }),
                chorus: Some(Chorus {
                    hz: 0.7,
                    ms: 5.0,
                    mix: 0.5,
                }),
                reverb: Some(Reverb {
                    room: 0.72,
                    mix: 0.4,
                }),
                gain: 2.4,
                ..Recipe::PLAIN
            },
            Self::Squirrel => Recipe {
                pitch: Pitch::Semitones(7.0),
                throat: 1.28,
                gain: 1.1,
                ..Recipe::PLAIN
            },
            Self::Orc => Recipe {
                pitch: Pitch::Semitones(-5.0),
                throat: 0.8,
                drive: 2.2,
                gain: 0.56,
                ..Recipe::PLAIN
            },
            Self::Demon => Recipe {
                pitch: Pitch::Semitones(-7.0),
                throat: 0.76,
                drive: 3.0,
                chorus: Some(Chorus {
                    hz: 0.4,
                    ms: 7.0,
                    mix: 0.35,
                }),
                reverb: Some(Reverb {
                    room: 0.8,
                    mix: 0.25,
                }),
                gain: 0.76,
                ..Recipe::PLAIN
            },
            Self::Alien => Recipe {
                pitch: Pitch::Semitones(3.0),
                throat: 1.14,
                ring: Some(Ring {
                    hz: 38.0,
                    mix: 0.45,
                }),
                vibrato: Some(Wobble {
                    hz: 5.5,
                    depth: 0.9,
                }),
                gain: 1.45,
                ..Recipe::PLAIN
            },
        }
    }
}

// ------------------------------------------------------------ recipes ----

/// What a voice is made of. `mix` is always how much of the effect replaces
/// what came before it, 0 to 1.
#[derive(Debug, Clone, Copy)]
struct Recipe {
    pitch: Pitch,
    /// Moves the formants: above 1 a smaller throat, below it a larger one.
    throat: f32,
    /// How hard the voice is pushed into the distortion (1: none).
    drive: f32,
    crush: Option<Crush>,
    ring: Option<Ring>,
    /// What passes, from one frequency to the other.
    band: Option<(f32, f32)>,
    /// Loudness that comes and goes; `depth` 0 to 1.
    tremolo: Option<Wobble>,
    /// Pitch that comes and goes; `depth` in milliseconds.
    vibrato: Option<Wobble>,
    chorus: Option<Chorus>,
    echo: Option<Echo>,
    reverb: Option<Reverb>,
    /// Brings the voice back to about the loudness it came in with (the
    /// test `voices_keep_the_loudness`).
    gain: f32,
}

impl Recipe {
    const PLAIN: Self = Self {
        pitch: Pitch::Semitones(0.0),
        throat: 1.0,
        drive: 1.0,
        crush: None,
        ring: None,
        band: None,
        tremolo: None,
        vibrato: None,
        chorus: None,
        echo: None,
        reverb: None,
        gain: 1.0,
    };
}

#[derive(Debug, Clone, Copy)]
struct Crush {
    bits: u32,
    /// Each sample repeats this many times.
    hold: u32,
    mix: f32,
}

#[derive(Debug, Clone, Copy)]
struct Ring {
    hz: f32,
    mix: f32,
}

#[derive(Debug, Clone, Copy)]
struct Wobble {
    hz: f32,
    depth: f32,
}

#[derive(Debug, Clone, Copy)]
struct Chorus {
    hz: f32,
    ms: f32,
    mix: f32,
}

#[derive(Debug, Clone, Copy)]
struct Echo {
    ms: f32,
    feedback: f32,
    mix: f32,
}

#[derive(Debug, Clone, Copy)]
struct Reverb {
    /// How long it rings, 0 to 1.
    room: f32,
    mix: f32,
}

// ------------------------------------------------------------- pieces ----

/// A sine, from 0 up.
struct Oscillator {
    phase: f32,
    step: f32,
}

impl Oscillator {
    fn new(hz: f32) -> Self {
        Self {
            phase: 0.0,
            step: hz / RATE_F,
        }
    }

    /// −1 to 1.
    fn next(&mut self) -> f32 {
        let value = (self.phase * TAU).sin();
        self.phase = (self.phase + self.step).fract();
        value
    }
}

/// Second-order filter (the usual "audio EQ cookbook" ones, Q = 1/√2).
pub(crate) struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    x: [f32; 2],
    y: [f32; 2],
}

impl Biquad {
    pub(crate) fn low_pass(hz: f32) -> Self {
        Self::new(hz, |cos| [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0])
    }

    pub(crate) fn high_pass(hz: f32) -> Self {
        Self::new(hz, |cos| {
            [(1.0 + cos) / 2.0, -(1.0 + cos), (1.0 + cos) / 2.0]
        })
    }

    fn new(hz: f32, b: impl Fn(f32) -> [f32; 3]) -> Self {
        let (sin, cos) = (TAU * hz / RATE_F).sin_cos();
        let alpha = sin * FRAC_1_SQRT_2;
        let a0 = 1.0 + alpha;
        Self {
            b: b(cos).map(|b| b / a0),
            a: [-2.0 * cos / a0, (1.0 - alpha) / a0],
            x: [0.0; 2],
            y: [0.0; 2],
        }
    }

    pub(crate) fn next(&mut self, x: f32) -> f32 {
        let y = self.b[0] * x + self.b[1] * self.x[0] + self.b[2] * self.x[1]
            - self.a[0] * self.y[0]
            - self.a[1] * self.y[1];
        let y = settle(y);
        self.x = [x, self.x[0]];
        self.y = [y, self.y[0]];
        y
    }
}

/// Nothing instead of next to nothing: numbers this small (denormals) are
/// very slow, and a fading reverb is full of them.
fn settle(x: f32) -> f32 {
    if x.abs() < 1e-15 { 0.0 } else { x }
}

/// The last samples, to read from some time ago.
struct DelayLine {
    samples: Vec<f32>,
    at: usize,
}

impl DelayLine {
    fn new(longest: usize) -> Self {
        Self {
            samples: vec![0.0; longest + 2],
            at: 0,
        }
    }

    fn push(&mut self, x: f32) {
        self.at = (self.at + 1) % self.samples.len();
        self.samples[self.at] = settle(x);
    }

    /// `delay` samples before the last one pushed (0: that one).
    fn read(&self, delay: f32) -> f32 {
        let longest = self.samples.len() - 2;
        let delay = delay.clamp(0.0, longest as f32);
        let whole = delay as usize;
        let part = delay - whole as f32;
        let get =
            |back: usize| self.samples[(self.at + self.samples.len() - back) % self.samples.len()];
        get(whole) * (1.0 - part) + get(whole + 1) * part
    }
}

fn samples(ms: f32) -> f32 {
    ms * RATE_F / 1000.0
}

/// Turns the room's noise down between words: the distortion would bring it
/// up, and not every computer has noise suppression (`webrtcdsp`).
struct Gate {
    level: f32,
    gain: f32,
}

impl Gate {
    /// About −58 dBFS.
    const OPENS: f32 = 0.00126;
    const FLOOR: f32 = 0.1;

    fn new() -> Self {
        Self {
            level: 0.0,
            gain: 1.0,
        }
    }

    fn next(&mut self, x: f32) -> f32 {
        let now = x.abs();
        // Quick to open (1 ms), slow to close (150 ms).
        let follow = if now > self.level { 0.02 } else { 0.00014 };
        self.level = settle(self.level + (now - self.level) * follow);
        let target = (self.level / Self::OPENS).clamp(Self::FLOOR, 1.0);
        self.gain += (target - self.gain) * 0.01;
        x * self.gain
    }
}

struct Crusher {
    set: Crush,
    steps: f32,
    held: f32,
    left: u32,
}

impl Crusher {
    fn new(set: Crush) -> Self {
        Self {
            steps: (1u32 << (set.bits.clamp(2, 16) - 1)) as f32,
            set,
            held: 0.0,
            left: 0,
        }
    }

    fn next(&mut self, x: f32) -> f32 {
        if self.left == 0 {
            self.left = self.set.hold.max(1);
            self.held = (x * self.steps).round() / self.steps;
        }
        self.left -= 1;
        x + (self.held - x) * self.set.mix
    }
}

/// A copy of the voice a little later, the delay coming and going.
struct Doubler {
    line: DelayLine,
    lfo: Oscillator,
    middle: f32,
    sway: f32,
    mix: f32,
}

impl Doubler {
    fn chorus(set: Chorus) -> Self {
        let sway = samples(set.ms) / 2.0;
        // 12 ms before the sway: enough to hear two voices.
        let middle = samples(12.0) + sway;
        Self::new(set.hz, middle, sway, set.mix)
    }

    /// Only the copy: what is left is its pitch going up and down.
    fn vibrato(set: Wobble) -> Self {
        let sway = samples(set.depth) / 2.0;
        Self::new(set.hz, sway + 1.0, sway, 1.0)
    }

    fn new(hz: f32, middle: f32, sway: f32, mix: f32) -> Self {
        Self {
            line: DelayLine::new((middle + sway) as usize + 2),
            lfo: Oscillator::new(hz),
            middle,
            sway,
            mix,
        }
    }

    fn next(&mut self, x: f32) -> f32 {
        self.line.push(x);
        let copy = self.line.read(self.middle + self.lfo.next() * self.sway);
        x + (copy - x) * self.mix
    }
}

struct EchoLine {
    line: DelayLine,
    set: Echo,
}

impl EchoLine {
    fn new(set: Echo) -> Self {
        Self {
            line: DelayLine::new(samples(set.ms) as usize + 1),
            set,
        }
    }

    fn next(&mut self, x: f32) -> f32 {
        // One sample less: the line holds what came before this one.
        let past = self.line.read(samples(self.set.ms) - 1.0);
        self.line.push(x + past * self.set.feedback);
        x + past * self.set.mix
    }
}

/// Schroeder's reverb with Freeverb's delays: eight combs side by side,
/// each losing its highs as it rings, then four all-passes.
struct Hall {
    combs: Vec<(DelayLine, f32, f32)>,
    passes: Vec<(DelayLine, f32)>,
    /// The combs would pile up the lows.
    high_pass: Biquad,
    feedback: f32,
    mix: f32,
}

impl Hall {
    /// For 44.1 kHz, as published.
    const COMBS: [f32; 8] = [
        1116.0, 1188.0, 1277.0, 1356.0, 1422.0, 1491.0, 1557.0, 1617.0,
    ];
    const PASSES: [f32; 4] = [556.0, 441.0, 341.0, 225.0];
    const DAMP: f32 = 0.35;

    fn new(set: Reverb) -> Self {
        let length = |at_44k: f32| (at_44k * RATE_F / 44_100.0).round();
        Self {
            combs: Self::COMBS
                .iter()
                .map(|&n| (DelayLine::new(length(n) as usize), length(n) - 1.0, 0.0))
                .collect(),
            passes: Self::PASSES
                .iter()
                .map(|&n| (DelayLine::new(length(n) as usize), length(n) - 1.0))
                .collect(),
            high_pass: Biquad::high_pass(150.0),
            feedback: 0.7 + 0.28 * set.room.clamp(0.0, 1.0),
            mix: set.mix,
        }
    }

    fn next(&mut self, x: f32) -> f32 {
        let sent = self.high_pass.next(x) * 0.06;
        let mut wet = 0.0;
        for (line, delay, low) in &mut self.combs {
            let past = line.read(*delay);
            *low = settle(past + (*low - past) * Self::DAMP);
            line.push(sent + *low * self.feedback);
            wet += past;
        }
        for (line, delay) in &mut self.passes {
            let past = line.read(*delay);
            line.push(wet + past * 0.5);
            wet = past - wet * 0.5;
        }
        x * (1.0 - self.mix) + wet * self.mix * 2.0
    }
}

/// Loud peaks bend instead of breaking: the same up to 0.7, never over 1.
fn limit(x: f32) -> f32 {
    const KNEE: f32 = 0.7;
    let over = x.abs() - KNEE;
    if over <= 0.0 {
        x
    } else {
        (KNEE + (1.0 - KNEE) * (over / (1.0 - KNEE)).tanh()).copysign(x)
    }
}

// -------------------------------------------------------------- chain ----

/// One voice at work: the recipe with everything it remembers.
struct Chain {
    gate: Gate,
    shifter: Option<Shifter>,
    drive: f32,
    /// Below any voice: what the distortion adds there is only rumble.
    rumble: Biquad,
    crush: Option<Crusher>,
    ring: Option<(Oscillator, f32)>,
    band: Option<[Biquad; 4]>,
    tremolo: Option<(Oscillator, f32)>,
    vibrato: Option<Doubler>,
    chorus: Option<Doubler>,
    echo: Option<EchoLine>,
    reverb: Option<Hall>,
    gain: f32,
}

impl Chain {
    fn new(recipe: Recipe) -> Self {
        Self {
            gate: Gate::new(),
            shifter: Shifter::new(recipe.pitch, recipe.throat),
            drive: recipe.drive,
            rumble: Biquad::high_pass(45.0),
            crush: recipe.crush.map(Crusher::new),
            ring: recipe.ring.map(|r| (Oscillator::new(r.hz), r.mix)),
            band: recipe.band.map(|(from, to)| {
                [
                    Biquad::high_pass(from),
                    Biquad::high_pass(from),
                    Biquad::low_pass(to),
                    Biquad::low_pass(to),
                ]
            }),
            tremolo: recipe.tremolo.map(|t| (Oscillator::new(t.hz), t.depth)),
            vibrato: recipe.vibrato.map(Doubler::vibrato),
            chorus: recipe.chorus.map(Doubler::chorus),
            echo: recipe.echo.map(EchoLine::new),
            reverb: recipe.reverb.map(Hall::new),
            gain: recipe.gain,
        }
    }

    fn next(&mut self, x: f32) -> f32 {
        let mut x = self.gate.next(x);
        if let Some(shifter) = &mut self.shifter {
            x = shifter.next(x);
        }
        if self.drive > 1.0 {
            x = (x * self.drive).tanh();
        }
        x = self.rumble.next(x);
        if let Some(crush) = &mut self.crush {
            x = crush.next(x);
        }
        if let Some((carrier, mix)) = &mut self.ring {
            // √2: a voice times a sine is 3 dB quieter.
            let rung = x * carrier.next() * std::f32::consts::SQRT_2;
            x += (rung - x) * *mix;
        }
        if let Some(band) = &mut self.band {
            x = band.iter_mut().fold(x, |x, filter| filter.next(x));
        }
        if let Some((lfo, depth)) = &mut self.tremolo {
            x *= 1.0 - *depth * (0.5 + 0.5 * lfo.next());
        }
        if let Some(vibrato) = &mut self.vibrato {
            x = vibrato.next(x);
        }
        if let Some(chorus) = &mut self.chorus {
            x = chorus.next(x);
        }
        if let Some(echo) = &mut self.echo {
            x = echo.next(x);
        }
        if let Some(reverb) = &mut self.reverb {
            x = reverb.next(x);
        }
        limit(x * self.gain)
    }
}

fn to_float(sample: i16) -> f32 {
    f32::from(sample) / 32_768.0
}

fn to_sample(x: f32) -> i16 {
    (x * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16
}

/// A recording (48 kHz mono) as `effect` says it (`None`: as it is), with
/// what still rings after the end.
pub fn render(effect: Option<VoiceEffect>, recording: &[i16]) -> Vec<f32> {
    let voice = recording.iter().copied().map(to_float);
    let Some(effect) = effect else {
        return voice.collect();
    };
    let recipe = effect.recipe();
    let mut chain = Chain::new(recipe);
    let tail = if recipe.reverb.is_some() { 1.5 } else { 0.1 };
    let tail = (tail * RATE_F) as usize;
    let mut out: Vec<f32> = voice
        .chain(std::iter::repeat_n(0.0, tail))
        .map(|x| chain.next(x))
        .collect();
    // To silence, not cut off.
    let fade = tail.min(out.len()) / 2;
    let from = out.len() - fade;
    for (n, x) in out[from..].iter_mut().enumerate() {
        *x *= 1.0 - n as f32 / fade as f32;
    }
    out
}

// --------------------------------------------------------- microphone ----

type Recorded = Box<dyn FnOnce(Arc<[i16]>) + Send>;

struct Recording {
    skip: usize,
    samples: Vec<i16>,
    done: Recorded,
}

#[derive(Default)]
struct State {
    effect: Option<VoiceEffect>,
    chain: Option<Chain>,
    /// The voice before `chain`, until the next block fades it out
    /// (`Some(None)`: our own voice).
    leaving: Option<Option<Chain>>,
    muted: bool,
    /// The room hears nothing: a test recording is playing here.
    held: bool,
    recording: Option<Recording>,
}

impl State {
    fn idle(&self) -> bool {
        self.chain.is_none() && self.leaving.is_none() && !self.held && self.recording.is_none()
    }

    fn process(&mut self, block: &mut [i16]) -> Option<(Recorded, Vec<i16>)> {
        let mut done = None;
        let quiet = self.held || self.recording.is_some();
        if let Some(recording) = &mut self.recording {
            let skip = recording.skip.min(block.len());
            recording.skip -= skip;
            let left = RECORD_SAMPLES - recording.samples.len();
            recording
                .samples
                .extend(block[skip..].iter().copied().take(left));
            if recording.samples.len() >= RECORD_SAMPLES {
                done = self.recording.take().map(|r| (r.done, r.samples));
            }
        }
        // Muted too: what rings on after unmuting must not be something
        // said while muted.
        if quiet || self.muted {
            block.fill(0);
        }
        let leaving = self.leaving.take();
        if self.chain.is_none() && leaving.is_none() {
            return done;
        }
        let step = 1.0 / block.len().max(1) as f32;
        let mut fade = leaving.map(|chain| (chain, 0.0));
        for sample in block.iter_mut() {
            let x = to_float(*sample);
            let mut y = self.chain.as_mut().map_or(x, |chain| chain.next(x));
            if let Some((old, amount)) = &mut fade {
                let before = old.as_mut().map_or(x, |chain| chain.next(x));
                *amount += step;
                y = before + (y - before) * *amount;
            }
            *sample = to_sample(y);
        }
        done
    }
}

/// The voice changer on our microphone.
#[derive(Clone, Default)]
pub(crate) struct VoiceFx(Arc<Mutex<State>>);

impl VoiceFx {
    /// Changes everything that goes through `pad`: 48 kHz mono S16.
    pub(crate) fn attach(&self, pad: &gst::Pad) {
        let state = self.0.clone();
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            let done = info.buffer_mut().and_then(|buffer| {
                let mut state = state.lock().ok()?;
                if state.idle() {
                    return None;
                }
                let buffer = buffer.make_mut();
                // Silence may turn into the end of an echo.
                buffer.unset_flags(gst::BufferFlags::GAP);
                let mut map = buffer.map_writable().ok()?;
                let mut block: Vec<i16> = map
                    .as_chunks()
                    .0
                    .iter()
                    .map(|b| i16::from_ne_bytes(*b))
                    .collect();
                let done = state.process(&mut block);
                for (bytes, sample) in map.as_chunks_mut().0.iter_mut().zip(block) {
                    *bytes = sample.to_ne_bytes();
                }
                done
            });
            if let Some((tell, samples)) = done {
                tell(samples.into());
            }
            gst::PadProbeReturn::Ok
        });
    }

    /// Speaks with `effect` from now on; `None` is our own voice.
    pub(crate) fn set(&self, effect: Option<VoiceEffect>) {
        // Made before the lock: the microphone's thread waits for it.
        let chain = effect.map(|e| Chain::new(e.recipe()));
        if let Ok(mut state) = self.0.lock()
            && state.effect != effect
        {
            state.effect = effect;
            let old = std::mem::replace(&mut state.chain, chain);
            state.leaving = Some(old);
        }
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        if let Ok(mut state) = self.0.lock() {
            state.muted = muted;
        }
    }

    /// While `held`, the room hears nothing from us.
    pub(crate) fn hold(&self, held: bool) {
        if let Ok(mut state) = self.0.lock() {
            state.held = held;
            if !held {
                state.recording = None;
            }
        }
    }

    /// Records our own voice, before any effect and muted or not, for
    /// [`RECORD_SECONDS`]; the room hears nothing meanwhile, and after it
    /// until [`Self::hold`] says so. `done` runs on the microphone's thread.
    pub(crate) fn record(&self, done: impl FnOnce(Arc<[i16]>) + Send + 'static) {
        if let Ok(mut state) = self.0.lock() {
            state.held = true;
            state.recording = Some(Recording {
                skip: RECORD_SKIP,
                samples: Vec::with_capacity(RECORD_SAMPLES),
                done: Box::new(done),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pitch::tests::{pitch_of, vowel};

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|x| x * x).sum::<f32>() / x.len().max(1) as f32).sqrt()
    }

    fn recording(x: &[f32]) -> Vec<i16> {
        x.iter().copied().map(to_sample).collect()
    }

    #[test]
    fn ids_round_trip() {
        for effect in VoiceEffect::ALL {
            assert_eq!(VoiceEffect::from_id(effect.id()), Some(effect));
        }
        assert_eq!(VoiceEffect::from_id("nobody"), None);
    }

    #[test]
    fn voices_keep_the_loudness() {
        for hz in [105.0, 210.0] {
            let voice = vowel(hz, 1.5, 0.12);
            for effect in VoiceEffect::ALL {
                let out = render(Some(effect), &recording(&voice));
                let half = RATE as usize / 2;
                let change = 20.0 * (rms(&out[half..3 * half]) / rms(&voice)).log10();
                println!("{effect:?} at {hz} Hz: {change:+.1} dB");
                assert!(change.abs() < 4.0, "{effect:?} at {hz} Hz: {change:+.1} dB");
            }
        }
    }

    #[test]
    fn voices_have_the_pitch_they_should() {
        let voice = recording(&vowel(120.0, 1.5, 0.12));
        let pitch = |effect| {
            let out = render(Some(effect), &voice);
            pitch_of(&out[RATE as usize / 2..RATE as usize])
        };
        for (effect, hz) in [
            (VoiceEffect::Squirrel, 179.8),
            (VoiceEffect::Orc, 89.9),
            (VoiceEffect::Robot, 105.0),
        ] {
            let got = pitch(effect);
            assert!((got / hz - 1.0).abs() < 0.03, "{effect:?}: {got} Hz");
        }
    }

    #[test]
    fn nothing_breaks_at_full_volume_or_in_silence() {
        let loud: Vec<i16> = (0..RATE)
            .map(|n| if n / 200 % 2 == 0 { i16::MAX } else { i16::MIN })
            .collect();
        for effect in VoiceEffect::ALL {
            for x in render(Some(effect), &loud) {
                assert!(x.is_finite() && x.abs() <= 1.0, "{effect:?}: {x}");
            }
            let silence = render(Some(effect), &vec![0; RATE as usize]);
            assert!(silence.iter().all(|x| *x == 0.0), "{effect:?}");
        }
    }

    #[test]
    fn the_band_cuts_both_ends() {
        let through = |hz: f32| {
            let tone: Vec<i16> = (0..RATE)
                .map(|n| to_sample(0.05 * (TAU * hz * n as f32 / RATE_F).sin()))
                .collect();
            rms(&render(Some(VoiceEffect::Radio), &tone)[10_000..40_000])
        };
        assert!(through(80.0) < through(1000.0) / 20.0);
        assert!(through(9000.0) < through(1000.0) / 5.0);
    }

    #[test]
    fn no_voice_rumbles() {
        // Lopsided, as real voices are.
        let voice: Vec<f32> = vowel(110.0, 1.5, 0.15)
            .iter()
            .map(|x| x + x.abs() * 0.5)
            .collect();
        for effect in VoiceEffect::ALL {
            let out = render(Some(effect), &recording(&voice));
            let mut low = [Biquad::low_pass(25.0), Biquad::low_pass(25.0)];
            let rumble: Vec<f32> = out
                .iter()
                .map(|x| low.iter_mut().fold(*x, |x, f| f.next(x)))
                .collect();
            let share = rms(&rumble[24_000..]) / rms(&out[24_000..]);
            assert!(share < 0.02, "{effect:?}: {share}");
        }
    }

    /// In blocks of `size`, through the microphone's state.
    fn speak(state: &mut State, voice: &[i16], size: usize) -> Vec<i16> {
        let mut out = voice.to_vec();
        for block in out.chunks_mut(size) {
            state.process(block);
        }
        out
    }

    #[test]
    fn the_block_size_does_not_matter() {
        let voice = recording(&vowel(150.0, 0.5, 0.2));
        for effect in VoiceEffect::ALL {
            let with = |size| {
                let mut state = State {
                    chain: Some(Chain::new(effect.recipe())),
                    ..State::default()
                };
                speak(&mut state, &voice, size)
            };
            assert_eq!(with(480), with(1024), "{effect:?}");
        }
    }

    #[test]
    fn changing_voices_does_not_click() {
        let fx = VoiceFx::default();
        let voice = recording(&vowel(150.0, 0.6, 0.2));
        let mut out = Vec::new();
        for (n, block) in voice.chunks(480).enumerate() {
            match n {
                20 => fx.set(Some(VoiceEffect::Robot)),
                40 => fx.set(None),
                _ => {}
            }
            let mut block = block.to_vec();
            fx.0.lock().expect("state").process(&mut block);
            out.extend(block);
        }
        // Back to our own voice exactly, right after the fade.
        assert_eq!(out[..9600], voice[..9600]);
        assert_eq!(out[41 * 480..], voice[41 * 480..]);
        assert!(fx.0.lock().expect("state").idle());
        let jump = |x: &[i16]| {
            x.windows(2)
                .map(|w| (i32::from(w[1]) - i32::from(w[0])).abs())
                .max()
        };
        assert!(jump(&out[40 * 480 - 5..41 * 480 + 5]) <= jump(&out[20 * 480..40 * 480]));
    }

    #[test]
    fn what_is_said_muted_never_comes_out() {
        let voice = recording(&vowel(150.0, 0.5, 0.3));
        let mut state = State {
            chain: Some(Chain::new(VoiceEffect::Ghost.recipe())),
            muted: true,
            ..State::default()
        };
        assert!(speak(&mut state, &voice, 480).iter().all(|x| *x == 0));
        state.muted = false;
        let silence = vec![0; 48_000];
        assert!(speak(&mut state, &silence, 480).iter().all(|x| *x == 0));
    }

    #[test]
    fn a_test_records_our_own_voice_and_the_room_hears_nothing() {
        let fx = VoiceFx::default();
        fx.set(Some(VoiceEffect::Demon));
        fx.set_muted(true);
        let (tell, told) = std::sync::mpsc::channel();
        fx.record(move |samples| {
            let _ = tell.send(samples);
        });
        let total = RECORD_SKIP + RECORD_SAMPLES;
        let voice = recording(&vowel(150.0, total as f32 / RATE_F + 0.1, 0.3));
        for block in voice.chunks(480) {
            let mut block = block.to_vec();
            let done = fx.0.lock().expect("state").process(&mut block);
            assert!(block.iter().all(|x| *x == 0));
            if let Some((tell, samples)) = done {
                tell(samples.into());
            }
        }
        let recorded = told.try_recv().expect("recorded");
        assert_eq!(recorded[..], voice[RECORD_SKIP..total]);
        assert!(told.try_recv().is_err());
        // Held until told otherwise.
        assert!(fx.0.lock().expect("state").held);
        fx.hold(false);
        assert!(!fx.0.lock().expect("state").held);
    }
}

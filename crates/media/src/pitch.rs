//! Another pitch and another throat for a voice, for [`crate::voice_fx`].
//!
//! Pitch-synchronous overlap-add (PSOLA): a voice is the same short wave
//! repeated once per beat of the vocal folds. Each repetition is cut out
//! (a "grain"), and the grains are laid down closer together (higher) or
//! further apart (lower). The shape of one grain is the throat, so playing
//! it faster or slower moves the formants, whatever the pitch does. Sounds
//! without a pitch (s, f, breath) have nothing to repeat and only get the
//! throat.
//!
//! Made for one voice at a time, which is what a microphone has; in
//! exchange it needs no FFT, delays the voice by [`DELAY`] only and keeps
//! consonants sharp.

use crate::voice_fx::{Biquad, RATE};

const RATE_F: f32 = RATE as f32;

/// The lowest and the highest voices it follows.
const LOWEST_HZ: f32 = 75.0;
const HIGHEST_HZ: f32 = 450.0;
const LONGEST: usize = (RATE_F / LOWEST_HZ) as usize;
/// Half of the widest grain, as laid down.
const WIDEST: usize = LONGEST * 5 / 4;
/// Work happens this often (2.5 ms).
const HOP: usize = 120;
/// A sample comes out this long after it went in: 32 ms.
const DELAY: usize = LONGEST + WIDEST + HOP;

/// The pitch is looked for at a quarter of the rate.
const DECIMATE: usize = 4;
const SHORTEST_LAG: usize = (RATE_F / HIGHEST_HZ) as usize / DECIMATE;
const LONGEST_LAG: usize = LONGEST / DECIMATE;
/// How much of the voice is compared with itself (17 ms).
const COMPARED: usize = 200;

/// How alike two repetitions must be to call it a voice, and to stop.
const VOICED: f32 = 0.7;
const STILL_VOICED: f32 = 0.5;
/// Quieter than this (RMS, −57 dBFS) is not worth a pitch.
const AUDIBLE: f32 = 0.0014;

/// Half a grain where there is no pitch (5 ms).
const BREATH: f32 = 240.0;

/// What to do with the pitch.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pitch {
    /// Up or down, following the melody of the speech.
    Semitones(f32),
    /// The same note always.
    Fixed(f32),
}

/// The last samples by their number since the start; older than what fits
/// is forgotten.
struct Tape(Vec<f32>);

impl Tape {
    /// A power of two, and over twice what is ever looked back at.
    const LENGTH: usize = 8192;

    fn new() -> Self {
        Self(vec![0.0; Self::LENGTH])
    }

    fn at(&mut self, n: usize) -> &mut f32 {
        &mut self.0[n % Self::LENGTH]
    }

    fn get(&self, n: usize) -> f32 {
        self.0[n % Self::LENGTH]
    }

    /// Between samples (Catmull-Rom).
    fn read(&self, at: f64) -> f32 {
        if at < 1.0 {
            return 0.0;
        }
        let n = at as usize;
        let t = (at - n as f64) as f32;
        let [a, b, c, d] = [n - 1, n, n + 1, n + 2].map(|n| self.get(n));
        b + 0.5 * t * (c - a + t * (2.0 * a - 5.0 * b + 4.0 * c - d + t * (3.0 * (b - c) + d - a)))
    }
}

pub(crate) struct Shifter {
    pitch: Pitch,
    throat: f32,
    input: Tape,
    /// The input without its highs: the pitch and the beats show there.
    smooth: Tape,
    output: Tape,
    low_pass: Biquad,
    /// Samples taken so far.
    taken: usize,
    /// Samples per beat, while there is a pitch.
    period: Option<f32>,
    /// The last periods found, to outvote a stray one.
    found: [Option<f32>; 3],
    /// The beat the last grain came from.
    beat: Option<f64>,
    /// When the next grain goes down.
    next: f64,
}

impl Shifter {
    /// `None` if there is nothing to change.
    pub(crate) fn new(pitch: Pitch, throat: f32) -> Option<Self> {
        if pitch == Pitch::Semitones(0.0) && throat == 1.0 {
            return None;
        }
        Some(Self {
            pitch,
            throat: throat.clamp(0.5, 2.0),
            input: Tape::new(),
            smooth: Tape::new(),
            output: Tape::new(),
            low_pass: Biquad::low_pass(900.0),
            taken: 0,
            period: None,
            found: [None; 3],
            beat: None,
            next: 0.0,
        })
    }

    /// Takes a sample, gives the one of [`DELAY`] ago.
    pub(crate) fn next(&mut self, x: f32) -> f32 {
        let n = self.taken;
        *self.input.at(n) = x;
        *self.smooth.at(n) = self.low_pass.next(x);
        self.taken += 1;
        if self.taken.is_multiple_of(HOP) {
            if self.taken.is_multiple_of(2 * HOP) {
                self.listen();
            }
            self.lay_grains();
        }
        match n.checked_sub(DELAY) {
            Some(n) => std::mem::take(self.output.at(n)),
            None => 0.0,
        }
    }

    /// Finds the pitch of the last moments.
    fn listen(&mut self) {
        let length = COMPARED + LONGEST_LAG;
        let Some(start) = self.taken.checked_sub(length * DECIMATE) else {
            return;
        };
        let mut recent = [0.0; COMPARED + LONGEST_LAG];
        for (n, x) in recent.iter_mut().enumerate() {
            *x = self.smooth.get(start + n * DECIMATE);
        }
        let enough = if self.period.is_some() {
            STILL_VOICED
        } else {
            VOICED
        };
        self.found.rotate_left(1);
        self.found[2] = find_period(&recent, enough);
        let mut periods: Vec<f32> = self.found.iter().flatten().copied().collect();
        periods.sort_by(f32::total_cmp);
        self.period = match periods.len() {
            0 | 1 => None,
            n => Some(periods[n / 2]),
        };
    }

    /// Lays down the grains that are due and whose sound is all in.
    fn lay_grains(&mut self) {
        let Some(until) = self.taken.checked_sub(LONGEST + 2) else {
            return;
        };
        while self.next <= until as f64 {
            let now = self.next;
            let Some(period) = self.period else {
                self.beat = None;
                // Every half grain: together they add up to the same level.
                self.grain(now, now, BREATH, 1.0);
                self.next += f64::from(BREATH);
                continue;
            };
            let beat = self.beat_at(now, period);
            let spacing = match self.pitch {
                Pitch::Semitones(up) => period / (up / 12.0).exp2(),
                Pitch::Fixed(hz) => RATE_F / hz,
            };
            // More grains, or longer ones, are louder.
            let gain = (spacing * self.throat / period).sqrt();
            let half = (period / self.throat).min(WIDEST as f32);
            self.grain(now, beat, half, gain);
            self.next += f64::from(spacing);
        }
    }

    /// The last beat up to `now`, following them one by one so that every
    /// grain is cut at the same point of the wave.
    fn beat_at(&mut self, now: f64, period: f32) -> f64 {
        let step = f64::from(period);
        let mut beat = match self.beat {
            Some(beat) if now - beat < 3.0 * step => beat,
            // The first one: the strongest point of the last period.
            _ => self.strongest(now - step / 2.0, step / 2.0, 0.0),
        };
        while beat + step <= now {
            // The weight keeps it from jumping to another peak of the wave.
            beat = self.strongest(beat + step, step * 0.2, 0.6);
        }
        self.beat = Some(beat);
        beat
    }

    /// The highest point of the smooth wave within `reach` of `middle`;
    /// `pull` (0 to 1) is how much the middle is preferred.
    fn strongest(&self, middle: f64, reach: f64, pull: f32) -> f64 {
        let from = (middle - reach).max(0.0) as usize;
        let to = (middle + reach).max(0.0) as usize;
        let score = |n: usize| {
            let off = ((n as f64 - middle) / reach.max(1.0)) as f32;
            self.smooth.get(n) - pull * off * off * self.smooth.get(n).abs()
        };
        let best = (from..=to)
            .max_by(|a, b| score(*a).total_cmp(&score(*b)))
            .unwrap_or(from);
        // Between samples, where the peak really is: a beat that snaps to
        // whole samples makes the voice hoarse.
        if best <= from || best >= to {
            return best as f64;
        }
        let [before, peak, after] = [best - 1, best, best + 1].map(|n| self.smooth.get(n));
        best as f64 + f64::from(vertex(before, peak, after))
    }

    /// Adds the sound around `from` to the output around `at`.
    fn grain(&mut self, at: f64, from: f64, half: f32, gain: f32) {
        let first = (at - f64::from(half)).ceil().max(0.0) as usize;
        let last = (at + f64::from(half)).floor() as usize;
        for n in first..=last {
            let off = n as f64 - at;
            let window = 0.5 + 0.5 * (std::f32::consts::PI * off as f32 / half).cos();
            let x = self.input.read(from + off * f64::from(self.throat));
            *self.output.at(n) += x * window * gain;
        }
    }
}

/// How far the top of the parabola through three points is from the middle
/// one, −0.5 to 0.5.
fn vertex(before: f32, peak: f32, after: f32) -> f32 {
    let bend = before - 2.0 * peak + after;
    if bend.abs() < 1e-12 {
        0.0
    } else {
        (0.5 * (before - after) / bend).clamp(-0.5, 0.5)
    }
}

/// After how many samples (at the full rate) the sound repeats, if it is at
/// least `enough` alike: McLeod's normalised square difference.
fn find_period(recent: &[f32], enough: f32) -> Option<f32> {
    let power = recent.iter().map(|x| x * x).sum::<f32>() / recent.len() as f32;
    if power < AUDIBLE * AUDIBLE {
        return None;
    }
    // The newest part against itself, `lag` earlier.
    let newest = recent.get(LONGEST_LAG..)?;
    let likeness = |lag: usize| {
        let earlier = &recent[LONGEST_LAG - lag..];
        let (mut product, mut squares) = (0.0, 1e-12);
        for (a, b) in newest.iter().zip(earlier) {
            product += a * b;
            squares += a * a + b * b;
        }
        2.0 * product / squares
    };
    let first = SHORTEST_LAG - 1;
    let curve: Vec<f32> = (first..=LONGEST_LAG).map(likeness).collect();
    let peaks = || {
        curve
            .windows(3)
            .enumerate()
            .filter(|(_, w)| w[1] >= w[0] && w[1] > w[2])
    };
    let best = peaks().map(|(_, w)| w[1]).fold(0.0, f32::max);
    if best < enough {
        return None;
    }
    // The sound also repeats every two beats, every three…: the first
    // peak that is nearly as good is the beat itself.
    let (n, w) = peaks().find(|(_, w)| w[1] >= best * 0.88)?;
    let lag = (first + n + 1) as f32 + vertex(w[0], w[1], w[2]);
    Some((lag * DECIMATE as f32).min(LONGEST as f32))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::f32::consts::{PI, TAU};

    use super::*;

    /// The formants of an "a".
    const FORMANTS: [(f32, f32); 3] = [(700.0, 90.0), (1220.0, 110.0), (2600.0, 160.0)];

    /// A sung "a", `level` RMS: a pulse per beat through three resonances,
    /// with a little vibrato, like a real one.
    pub(crate) fn vowel(hz: f32, seconds: f32, level: f32) -> Vec<f32> {
        let mut phase = 0.0;
        let mut x: Vec<f32> = (0..(seconds * RATE_F) as usize)
            .map(|n| {
                let sway = 1.0 + 0.006 * (TAU * 5.0 * n as f32 / RATE_F).sin();
                phase += hz * sway / RATE_F;
                if phase >= 1.0 {
                    phase -= 1.0;
                    1.0
                } else {
                    0.0
                }
            })
            .collect();
        for (centre, width) in FORMANTS {
            let r = (-PI * width / RATE_F).exp();
            let (a1, a2) = (2.0 * r * (TAU * centre / RATE_F).cos(), -r * r);
            let (mut y1, mut y2) = (0.0, 0.0);
            for x in &mut x {
                let y = *x + a1 * y1 + a2 * y2;
                (y2, y1) = (y1, y);
                *x = y;
            }
        }
        let rms = (x.iter().map(|x| x * x).sum::<f32>() / x.len() as f32).sqrt();
        x.iter().map(|x| x * level / rms).collect()
    }

    /// The pitch of a steady sound, by plain autocorrelation at the full
    /// rate (not the code under test).
    pub(crate) fn pitch_of(x: &[f32]) -> f32 {
        let window = 9600.min(x.len() / 2);
        let alike = |lag: usize| -> f32 { (0..window).map(|n| x[n] * x[n + lag]).sum() };
        let scores: Vec<f32> = (80..900).map(alike).collect();
        let best = scores.iter().copied().fold(0.0, f32::max);
        let first = (1..scores.len() - 1)
            .find(|&n| {
                scores[n] > 0.85 * best && scores[n] >= scores[n - 1] && scores[n] >= scores[n + 1]
            })
            .expect("a pitch");
        RATE_F / (80 + first) as f32
    }

    /// How strong `hz` is in `x`.
    fn strength(x: &[f32], hz: f32) -> f32 {
        let (mut re, mut im) = (0.0, 0.0);
        for (n, x) in x.iter().enumerate() {
            let window = 0.5 - 0.5 * (TAU * n as f32 / 1920.0).cos();
            let (sin, cos) = (TAU * hz * n as f32 / RATE_F).sin_cos();
            re += x * cos * window;
            im += x * sin * window;
        }
        re.hypot(im)
    }

    /// Where the first formant is: the centre of what lies around it.
    fn formant(x: &[f32], from: f32, to: f32) -> f32 {
        let (mut sum, mut weighted) = (0.0, 0.0);
        let mut hz = from;
        while hz < to {
            let power: f32 = x
                .as_chunks::<1920>()
                .0
                .iter()
                .take(8)
                .map(|x| strength(x, hz).powi(2))
                .sum();
            sum += power;
            weighted += power * hz;
            hz += 20.0;
        }
        weighted / sum
    }

    fn shift(x: &[f32], pitch: Pitch, throat: f32) -> Vec<f32> {
        let mut shifter = Shifter::new(pitch, throat).expect("something to change");
        x.iter().map(|x| shifter.next(*x)).collect()
    }

    const SETTLED: std::ops::Range<usize> = 24_000..48_000;

    #[test]
    fn moves_the_pitch_of_low_and_high_voices() {
        for hz in [85.0, 120.0, 180.0, 260.0, 340.0] {
            let voice = vowel(hz, 1.1, 0.1);
            for semitones in [-7.0, -5.0, 3.0, 7.0] {
                let out = shift(&voice, Pitch::Semitones(semitones), 1.0);
                let want = hz * (semitones / 12.0_f32).exp2();
                let got = pitch_of(&out[SETTLED]);
                assert!(
                    (got / want - 1.0).abs() < 0.03,
                    "{hz} Hz {semitones:+}: {got} Hz, not {want}"
                );
            }
        }
    }

    #[test]
    fn a_fixed_pitch_stays_put() {
        for hz in [95.0, 140.0, 230.0] {
            let out = shift(&vowel(hz, 1.1, 0.1), Pitch::Fixed(105.0), 1.0);
            let got = pitch_of(&out[SETTLED]);
            assert!((got / 105.0 - 1.0).abs() < 0.02, "{hz} Hz became {got}");
        }
    }

    #[test]
    fn pitch_and_throat_move_apart() {
        let voice = vowel(110.0, 1.1, 0.1);
        let before = formant(&voice[SETTLED], 400.0, 950.0);
        // Higher, the same throat.
        let out = shift(&voice, Pitch::Semitones(5.0), 1.0);
        let kept = formant(&out[SETTLED], 400.0, 950.0);
        assert!((kept / before - 1.0).abs() < 0.06, "{before} → {kept}");
        // A larger throat, the same pitch.
        let out = shift(&voice, Pitch::Semitones(0.0), 0.8);
        let lower = formant(&out[SETTLED], 320.0, 760.0);
        assert!((lower / before - 0.8).abs() < 0.06, "{before} → {lower}");
        let got = pitch_of(&out[SETTLED]);
        assert!((got / 110.0 - 1.0).abs() < 0.02, "{got} Hz");
    }

    #[test]
    fn sounds_without_a_pitch_pass_as_they_are() {
        // Noise, and only the pitch to change: the same noise, later.
        let mut seed = 1u32;
        let noise: Vec<f32> = (0..RATE)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 16) as f32 / 65_536.0 * 0.2 - 0.1
            })
            .collect();
        let out = shift(&noise, Pitch::Semitones(-7.0), 1.0);
        let wrong = (20_000..40_000)
            .filter(|&n| (out[n] - noise[n - DELAY]).abs() > 0.002)
            .count();
        assert!(wrong < 1000, "{wrong} samples changed");
    }

    #[test]
    fn silence_stays_silent() {
        let out = shift(&vec![0.0; 48_000], Pitch::Semitones(7.0), 1.3);
        assert!(out.iter().all(|x| *x == 0.0));
    }
}

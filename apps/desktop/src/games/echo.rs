//! The rules of "Eco de Brasas": repeat a sequence that grows every round.
//! No drawing and no sound here: the view ([`super::echo_view`]) moves the
//! time on, sends what the player presses, and shows the state.
//!
//! Every 5 notes is a mark: the pace goes up for good, every note is worth
//! more, and a modifier is drawn (two at 30, 40, 50…), replacing the last.

use super::Rng;

/// A sector of the piece, clockwise from the top as it starts.
pub type Pad = u8;
pub const PADS: u8 = 4;

/// Notes between marks.
const MARK: usize = 5;
/// From here on, every 10 notes bring two modifiers.
const FIRST_BIG_MARK: usize = 30;
const POINTS_PER_NOTE: u32 = 10;

/// Seconds per note while the sequence is shown, and what each mark takes
/// off, down to the fastest (reached at 40 notes).
const SLOWEST: f32 = 0.70;
const FASTER: f32 = 0.05;
const FASTEST: f32 = 0.30;
/// The part of a note's time its sector is lit.
const LIT: f32 = 0.65;

const ANNOUNCE: f32 = 2.8;
const BEFORE_SHOWING: f32 = 0.6;
const TURNING: f32 = 0.7;
const CHEER: f32 = 0.8;
/// How long a sector stays lit when pressed.
const PRESSED: f32 = 0.22;
/// "Só a nova": the old notes' pulses, each and all together at most.
const PULSE: f32 = 0.18;
const PULSES: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    Decoy,
    Spin,
    SlyLook,
    LightOnly,
    Double,
    Mirror,
    Crooked,
    Asleep,
    OnlyNew,
}

impl Modifier {
    pub const ALL: [Self; 9] = [
        Self::Decoy,
        Self::Spin,
        Self::SlyLook,
        Self::LightOnly,
        Self::Double,
        Self::Mirror,
        Self::Crooked,
        Self::Asleep,
        Self::OnlyNew,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Decoy => "Isca",
            Self::Spin => "Giro",
            Self::SlyLook => "Olhar traiçoeiro",
            Self::LightOnly => "Só luz",
            Self::Double => "Dobrada",
            Self::Mirror => "Reflexo",
            Self::Crooked => "Compasso torto",
            Self::Asleep => "Vex dormindo",
            Self::OnlyNew => "Só a nova",
        }
    }

    pub fn explanation(self) -> &'static str {
        match self {
            Self::Decoy => "o que acender cinza não conta",
            Self::Spin => "a peça gira depois da demonstração",
            Self::SlyLook => "o Vex olha para o lado errado",
            Self::LightOnly => "sem som, só as luzes",
            Self::Double => "duas notas novas por rodada",
            Self::Mirror => "esquerda e direita trocam de lugar",
            Self::Crooked => "a demonstração perde o ritmo",
            Self::Asleep => "o Vex não olha para as notas",
            Self::OnlyNew => "só a nota nova acende; as antigas viram pulsos",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Ready,
    /// New modifiers, before the sequence shows.
    Announce,
    Show,
    /// The piece turns or flips, before it is the player's turn.
    Turn,
    Repeat,
    /// The sequence was right; the next round comes.
    Cheer,
    /// Left in the middle. `round_done`: go on with the next round.
    Paused {
        round_done: bool,
    },
    Over,
}

/// Something to hear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    Note(Pad),
    Mark,
    Fail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Light {
    Note(Pad),
    Decoy(Pad),
    /// "Só a nova": the nth old note.
    Pulse(usize),
}

#[derive(Debug, Clone, Copy)]
struct Step {
    light: Option<Light>,
    /// The pad Vex looks at.
    look: Option<Pad>,
    lit: f32,
    total: f32,
}

/// How the piece stands: quarter turns clockwise, and flipped left to right
/// (before turning).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Pose {
    turns: u8,
    mirrored: bool,
}

impl Pose {
    fn slot_of(self, pad: Pad) -> u8 {
        (self.flip(pad) + self.turns) % PADS
    }

    fn pad_at(self, slot: u8) -> Pad {
        self.flip((slot % PADS + PADS - self.turns) % PADS)
    }

    fn flip(self, pad: Pad) -> Pad {
        if self.mirrored {
            (PADS - pad) % PADS
        } else {
            pad
        }
    }
}

pub struct Echo {
    rng: Rng,
    phase: Phase,
    /// Seconds in this phase (while showing: in this step).
    time: f32,
    sequence: Vec<Pad>,
    /// How much of the sequence was there last round.
    old: usize,
    /// How many of its notes the player has repeated this round.
    at: usize,
    steps: Vec<Step>,
    step: usize,
    modifiers: Vec<Modifier>,
    /// The longest sequence repeated.
    done: usize,
    points: u32,
    /// Of `points`, what this round gave (taken back if it starts over).
    round_points: u32,
    pose: Pose,
    /// Where it turned from (signed quarter turns), while [`Phase::Turn`].
    turned_by: i8,
    was_mirrored: bool,
    pressed: Option<(Pad, f32)>,
    /// The note that was right, when the player missed.
    missed: Option<Pad>,
}

impl Echo {
    pub fn new(seed: u64) -> Self {
        Self {
            rng: Rng::new(seed),
            phase: Phase::Ready,
            time: 0.0,
            sequence: Vec::new(),
            old: 0,
            at: 0,
            steps: Vec::new(),
            step: 0,
            modifiers: Vec::new(),
            done: 0,
            points: 0,
            round_points: 0,
            pose: Pose::default(),
            turned_by: 0,
            was_mirrored: false,
            pressed: None,
            missed: None,
        }
    }

    // ---- what shows

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Seconds in this phase (while the sequence shows: in this note).
    pub fn phase_time(&self) -> f32 {
        self.time
    }

    pub fn notes_done(&self) -> usize {
        self.done
    }

    pub fn points(&self) -> u32 {
        self.points
    }

    /// The points no pause can take back: those of whole rounds.
    pub fn banked_points(&self) -> u32 {
        self.points - self.round_points
    }

    pub fn modifiers(&self) -> &[Modifier] {
        &self.modifiers
    }

    fn has(&self, modifier: Modifier) -> bool {
        self.modifiers.contains(&modifier)
    }

    /// Twice the multiplier: 2 is ×1, 3 is ×1.5.
    pub fn half_multiplier(&self) -> u32 {
        2 + u32::try_from(self.mark()).unwrap_or(u32::MAX - 2)
    }

    /// Notes repeated this round, and how many there are.
    pub fn progress(&self) -> (usize, usize) {
        (self.at, self.sequence.len())
    }

    /// A run was started and is not over.
    pub fn under_way(&self) -> bool {
        !matches!(self.phase, Phase::Ready | Phase::Over)
    }

    pub fn light(&self) -> Option<Light> {
        if let Some((pad, _)) = self.pressed {
            return Some(Light::Note(pad));
        }
        match self.phase {
            Phase::Show => {
                let step = self.steps.get(self.step)?;
                step.light.filter(|_| self.time < step.lit)
            }
            // Blinks the note it should have been.
            Phase::Over => self
                .missed
                .filter(|_| self.time < 2.0 && (self.time * 5.0) as u32 % 2 == 1)
                .map(Light::Note),
            _ => None,
        }
    }

    /// Where Vex looks: a slot of the piece as it stands.
    pub fn gaze(&self) -> Option<u8> {
        if let Some((pad, _)) = self.pressed {
            return (!self.asleep()).then(|| self.pose.slot_of(pad));
        }
        match self.phase {
            Phase::Show => {
                let step = self.steps.get(self.step)?;
                step.look
                    .filter(|_| self.time < step.lit)
                    .map(|p| self.pose.slot_of(p))
            }
            _ => None,
        }
    }

    pub fn asleep(&self) -> bool {
        self.has(Modifier::Asleep) && self.phase != Phase::Over
    }

    /// Quarter turns clockwise (not whole while it turns), and 1 as it
    /// starts to -1 flipped.
    pub fn pose(&self) -> (f32, f32) {
        let turns = f32::from(self.pose.turns);
        let side = |mirrored| if mirrored { -1.0 } else { 1.0 };
        let to = side(self.pose.mirrored);
        if self.phase != Phase::Turn {
            return (turns, to);
        }
        let t = (self.time / TURNING).clamp(0.0, 1.0);
        let t = t * t * (3.0 - 2.0 * t);
        let from = side(self.was_mirrored);
        (
            turns - f32::from(self.turned_by) * (1.0 - t),
            from + (to - from) * t,
        )
    }

    /// The pad now at `slot` (clockwise from the top).
    pub fn pad_at(&self, slot: u8) -> Pad {
        self.pose.pad_at(slot)
    }

    // ---- what happens

    /// A new run, whatever was going on.
    pub fn start(&mut self) -> Vec<Cue> {
        *self = Self::new(self.rng.next());
        self.next_round()
    }

    /// Leaves the run as it is, to [`Echo::resume`] later.
    pub fn pause(&mut self) {
        if self.under_way() && !matches!(self.phase, Phase::Paused { .. }) {
            let round_done = self.phase == Phase::Cheer;
            self.pressed = None;
            self.go(Phase::Paused { round_done });
        }
    }

    /// Goes on where it was paused: the round starts over, with the whole
    /// sequence shown again (nobody remembers it after a while away).
    pub fn resume(&mut self) -> Vec<Cue> {
        match self.phase {
            Phase::Paused { round_done: true } => self.next_round(),
            Phase::Paused { round_done: false } => {
                self.points -= self.round_points;
                self.round_points = 0;
                self.show(0);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub fn press(&mut self, pad: Pad) -> Vec<Cue> {
        if self.phase != Phase::Repeat {
            return Vec::new();
        }
        let Some(&right) = self.sequence.get(self.at) else {
            return Vec::new();
        };
        if pad != right {
            self.pressed = None;
            self.missed = Some(right);
            self.go(Phase::Over);
            return vec![Cue::Fail];
        }
        self.pressed = Some((pad, PRESSED));
        let points = POINTS_PER_NOTE / 2 * self.half_multiplier();
        self.points += points;
        self.round_points += points;
        self.at += 1;
        if self.at == self.sequence.len() {
            self.done = self.sequence.len();
            self.round_points = 0;
            self.go(Phase::Cheer);
        }
        self.heard(pad)
    }

    pub fn advance(&mut self, seconds: f32) -> Vec<Cue> {
        self.time += seconds;
        if let Some((pad, left)) = self.pressed {
            self.pressed = (left > seconds).then_some((pad, left - seconds));
        }
        match self.phase {
            Phase::Announce if self.time >= ANNOUNCE => {
                self.show(self.old_to_hide());
                Vec::new()
            }
            Phase::Show => self.advance_show(),
            Phase::Turn if self.time >= TURNING => {
                self.go(Phase::Repeat);
                Vec::new()
            }
            Phase::Cheer if self.time >= CHEER => self.next_round(),
            _ => Vec::new(),
        }
    }

    fn advance_show(&mut self) -> Vec<Cue> {
        let mut cues = Vec::new();
        while let Some(step) = self.steps.get(self.step) {
            if self.time < step.total {
                return cues;
            }
            self.time -= step.total;
            self.step += 1;
            if let Some(Light::Note(pad)) = self.steps.get(self.step).and_then(|s| s.light) {
                cues.extend(self.heard(pad));
            }
        }
        self.after_showing();
        cues
    }

    fn heard(&self, pad: Pad) -> Vec<Cue> {
        if self.has(Modifier::LightOnly) {
            Vec::new()
        } else {
            vec![Cue::Note(pad)]
        }
    }

    fn go(&mut self, phase: Phase) {
        self.phase = phase;
        self.time = 0.0;
    }

    fn mark(&self) -> usize {
        self.sequence.len() / MARK
    }

    fn next_round(&mut self) -> Vec<Cue> {
        let before = self.mark();
        self.old = self.sequence.len();
        let new = if self.has(Modifier::Double) { 2 } else { 1 };
        for _ in 0..new {
            let pad = self.rng.below(u32::from(PADS)) as Pad;
            self.sequence.push(pad);
        }
        self.round_points = 0;
        // Passing a mark counts too: "Dobrada" may jump over the exact one.
        if self.mark() > before {
            self.draw_modifiers();
            self.go(Phase::Announce);
            return vec![Cue::Mark];
        }
        self.show(self.old_to_hide());
        Vec::new()
    }

    fn draw_modifiers(&mut self) {
        let notes = self.mark() * MARK;
        let big = notes >= FIRST_BIG_MARK && notes.is_multiple_of(10);
        // Never one of the last mark's.
        let mut left: Vec<_> = Modifier::ALL
            .into_iter()
            .filter(|m| !self.has(*m))
            .collect();
        self.modifiers.clear();
        for _ in 0..if big { 2 } else { 1 } {
            let i = self.rng.below(left.len() as u32) as usize;
            self.modifiers.push(left.swap_remove(i));
        }
    }

    fn old_to_hide(&self) -> usize {
        if self.has(Modifier::OnlyNew) {
            self.old
        } else {
            0
        }
    }

    fn pace(&self) -> f32 {
        (SLOWEST - FASTER * self.mark() as f32).max(FASTEST)
    }

    /// Shows the sequence; the first `hidden` notes only as pulses.
    fn show(&mut self, hidden: usize) {
        self.at = 0;
        self.pressed = None;
        // With no modifier that turns it, the piece stands as it started.
        if !self.has(Modifier::Spin) {
            self.pose.turns = 0;
        }
        if !self.has(Modifier::Mirror) {
            self.pose.mirrored = false;
        }
        let pace = self.pace();
        let pulse = PULSE.min(PULSES / hidden.max(1) as f32);
        let mut steps: Vec<Step> = (1..=hidden)
            .map(|n| Step {
                light: Some(Light::Pulse(n)),
                look: None,
                lit: pulse * 0.6,
                total: pulse,
            })
            .collect();
        for &pad in &self.sequence[hidden..] {
            let look = if self.has(Modifier::Asleep) {
                None
            } else if self.has(Modifier::SlyLook) {
                let off = 1 + self.rng.below(u32::from(PADS) - 1) as Pad;
                Some((pad + off) % PADS)
            } else {
                Some(pad)
            };
            let pause = if self.has(Modifier::Crooked) {
                pace * (1.0 - LIT) * (0.4 + 3.2 * self.rng.unit())
            } else {
                pace * (1.0 - LIT)
            };
            steps.push(Step {
                light: Some(Light::Note(pad)),
                look,
                lit: pace * LIT,
                total: pace * LIT + pause,
            });
        }
        if self.has(Modifier::Decoy) {
            for _ in 0..1 + self.sequence.len() / 12 {
                let pad = self.rng.below(u32::from(PADS)) as Pad;
                // Among the notes, not among the pulses before them.
                let places = (steps.len() - hidden + 1) as u32;
                let place = hidden + self.rng.below(places) as usize;
                steps.insert(
                    place,
                    Step {
                        light: Some(Light::Decoy(pad)),
                        look: None,
                        lit: pace * LIT,
                        total: pace,
                    },
                );
            }
        }
        steps.insert(
            0,
            Step {
                light: None,
                look: None,
                lit: 0.0,
                total: BEFORE_SHOWING,
            },
        );
        self.steps = steps;
        self.step = 0;
        self.go(Phase::Show);
    }

    fn after_showing(&mut self) {
        let (spin, mirror) = (self.has(Modifier::Spin), self.has(Modifier::Mirror));
        if !spin && !mirror {
            self.go(Phase::Repeat);
            return;
        }
        self.was_mirrored = self.pose.mirrored;
        self.turned_by = 0;
        if spin {
            self.turned_by = [1, 2, -1][self.rng.below(3) as usize];
            self.pose.turns = (self.pose.turns as i8 + self.turned_by).rem_euclid(4) as u8;
        }
        if mirror {
            self.pose.mirrored = !self.pose.mirrored;
        }
        self.go(Phase::Turn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: f32 = 1.0 / 60.0;

    fn until(game: &mut Echo, phase: Phase) -> Vec<Cue> {
        let mut cues = Vec::new();
        for _ in 0..60 * 120 {
            if game.phase() == phase {
                return cues;
            }
            cues.extend(game.advance(FRAME));
        }
        panic!("never got to {phase:?}, still in {:?}", game.phase());
    }

    fn repeat_round(game: &mut Echo) {
        until(game, Phase::Repeat);
        for pad in game.sequence.clone() {
            game.press(pad);
        }
        assert_eq!(game.phase(), Phase::Cheer);
    }

    /// Plays right until the sequence is at least `notes` long and showing
    /// is about to begin.
    fn play_to(notes: usize, seed: u64) -> Echo {
        let mut game = Echo::new(seed);
        game.start();
        while game.sequence.len() < notes {
            repeat_round(&mut game);
            while game.phase() == Phase::Cheer {
                game.advance(FRAME);
            }
        }
        game
    }

    /// At a round shown with exactly these modifiers.
    fn with(modifiers: &[Modifier], notes: usize) -> Echo {
        let mut game = Echo::new(7);
        game.sequence = (0..notes).map(|i| (i % 4) as Pad).collect();
        game.old = notes - 1;
        game.modifiers = modifiers.to_vec();
        let hidden = game.old_to_hide();
        game.show(hidden);
        game
    }

    #[test]
    fn grows_by_one_and_scores() {
        let mut game = Echo::new(1);
        game.start();
        assert_eq!(game.sequence.len(), 1);
        repeat_round(&mut game);
        assert_eq!((game.notes_done(), game.points()), (1, 10));
        repeat_round(&mut game);
        assert_eq!((game.notes_done(), game.points()), (2, 30));
    }

    #[test]
    fn shows_the_sequence_it_asks_for() {
        let mut game = play_to(4, 3);
        let cues = until(&mut game, Phase::Repeat);
        let wanted: Vec<_> = game.sequence.iter().map(|p| Cue::Note(*p)).collect();
        assert_eq!(cues, wanted);
    }

    #[test]
    fn a_wrong_note_ends_the_run() {
        let mut game = play_to(3, 5);
        until(&mut game, Phase::Repeat);
        let wrong = (game.sequence[0] + 1) % PADS;
        assert_eq!(game.press(wrong), [Cue::Fail]);
        assert_eq!(game.phase(), Phase::Over);
        assert_eq!(game.notes_done(), 2);
        assert!(game.press(wrong).is_empty());
    }

    #[test]
    fn presses_count_only_on_the_players_turn() {
        let mut game = play_to(3, 5);
        assert!(game.press(0).is_empty());
        assert_eq!(game.phase(), Phase::Show);
    }

    #[test]
    fn marks_bring_modifiers_and_speed() {
        for seed in 0..40 {
            let mut game = Echo::new(seed);
            game.start();
            assert!(game.modifiers().is_empty());
            let mut last = Vec::new();
            let mut mark = 0;
            while game.sequence.len() < 62 {
                repeat_round(&mut game);
                while game.phase() == Phase::Cheer {
                    game.advance(FRAME);
                }
                if game.mark() > mark {
                    assert_eq!(game.phase(), Phase::Announce);
                    mark = game.mark();
                    let notes = mark * 5;
                    let expected = if [30, 40, 50, 60].contains(&notes) {
                        2
                    } else {
                        1
                    };
                    assert_eq!(game.modifiers().len(), expected, "at {notes}");
                    assert!(!game.modifiers().iter().any(|m| last.contains(m)));
                    last = game.modifiers().to_vec();
                } else {
                    assert_eq!(game.modifiers(), last);
                }
            }
        }
        let pace = |notes| with(&[], notes).pace();
        assert_eq!(pace(4), 0.70);
        assert!((pace(5) - 0.65).abs() < 1e-5);
        assert!((pace(40) - 0.30).abs() < 1e-5);
        assert_eq!(pace(80), 0.30);
        assert_eq!(with(&[], 4).half_multiplier(), 2);
        assert_eq!(with(&[], 5).half_multiplier(), 3);
    }

    #[test]
    fn double_may_jump_over_a_mark() {
        let mut game = with(&[Modifier::Double], 9);
        repeat_round(&mut game);
        until(&mut game, Phase::Announce);
        assert_eq!(game.sequence.len(), 11);
        assert!(!game.has(Modifier::Double));
    }

    #[test]
    fn decoys_do_not_count() {
        let mut game = with(&[Modifier::Decoy], 6);
        let decoys = |g: &Echo| {
            let decoy = |s: &&Step| matches!(s.light, Some(Light::Decoy(_)));
            g.steps.iter().filter(decoy).count()
        };
        assert_eq!(decoys(&game), 1);
        assert_eq!(decoys(&with(&[Modifier::Decoy], 24)), 3);
        repeat_round(&mut game);
    }

    #[test]
    fn slots_follow_the_piece() {
        for turns in 0..4 {
            for mirrored in [false, true] {
                let pose = Pose { turns, mirrored };
                for pad in 0..PADS {
                    assert_eq!(pose.pad_at(pose.slot_of(pad)), pad);
                }
            }
        }
        // A quarter turn clockwise takes the top to the right.
        let turned = Pose {
            turns: 1,
            mirrored: false,
        };
        assert_eq!(turned.slot_of(0), 1);
        // A flip swaps the sides and keeps top and bottom.
        let flipped = Pose {
            turns: 0,
            mirrored: true,
        };
        assert_eq!([0, 1, 2, 3].map(|p| flipped.slot_of(p)), [0, 3, 2, 1]);
    }

    #[test]
    fn turns_after_showing_and_comes_back_without_the_modifier() {
        let mut game = with(&[Modifier::Spin, Modifier::Mirror], 6);
        until(&mut game, Phase::Turn);
        assert_ne!(game.pose.turns, 0);
        assert!(game.pose.mirrored);
        // It starts from how it stood, the short way round.
        let (turns, side) = game.pose();
        assert!((turns - turns.round()).abs() < 0.1 && side > 0.9);
        until(&mut game, Phase::Repeat);
        game.modifiers.clear();
        game.show(0);
        assert_eq!(game.pose, Pose::default());
    }

    #[test]
    fn sly_look_is_never_right_and_sleep_never_looks() {
        let wrong = with(&[Modifier::SlyLook], 20);
        for step in &wrong.steps {
            if let Some(Light::Note(pad)) = step.light {
                assert!(step.look.is_some_and(|look| look != pad));
            }
        }
        let asleep = with(&[Modifier::Asleep, Modifier::SlyLook], 20);
        assert!(asleep.steps.iter().all(|s| s.look.is_none()));
    }

    #[test]
    fn light_only_is_silent() {
        let mut game = with(&[Modifier::LightOnly], 6);
        assert!(until(&mut game, Phase::Repeat).is_empty());
        let right = game.sequence[0];
        assert!(game.press(right).is_empty());
        assert_eq!(game.at, 1);
    }

    #[test]
    fn only_new_hides_the_old_notes() {
        let mut game = with(&[Modifier::OnlyNew], 6);
        let lights: Vec<_> = game.steps.iter().filter_map(|s| s.light).collect();
        let mut wanted: Vec<_> = (1..=5).map(Light::Pulse).collect();
        wanted.push(Light::Note(game.sequence[5]));
        assert_eq!(lights, wanted);
        repeat_round(&mut game);
    }

    #[test]
    fn a_pause_starts_the_round_over() {
        let mut game = with(&[Modifier::OnlyNew], 6);
        until(&mut game, Phase::Repeat);
        let right = game.sequence[0];
        game.press(right);
        let points = game.points();
        assert!(points > 0);
        game.pause();
        assert!(game.under_way());
        assert!(game.advance(60.0).is_empty());
        game.resume();
        assert_eq!((game.points(), game.at), (0, 0));
        // All of it again, even with "Só a nova".
        let pulse = |s: &Step| matches!(s.light, Some(Light::Pulse(_)));
        assert!(!game.steps.iter().any(pulse));
        repeat_round(&mut game);
    }

    #[test]
    fn a_pause_after_a_round_keeps_it() {
        let mut game = play_to(3, 9);
        repeat_round(&mut game);
        let points = game.points();
        game.pause();
        game.resume();
        assert_eq!((game.sequence.len(), game.points()), (4, points));
    }

    #[test]
    fn nothing_to_pause_before_or_after_a_run() {
        let mut game = Echo::new(1);
        game.pause();
        assert_eq!(game.phase(), Phase::Ready);
        game.start();
        until(&mut game, Phase::Repeat);
        let wrong = (game.sequence[0] + 1) % PADS;
        game.press(wrong);
        game.pause();
        assert_eq!(game.phase(), Phase::Over);
    }
}

//! The rules of "Hyperflare", without any drawing: Vex flies a ship with
//! inertia through waves of asteroids that split when shot. Three lives, no
//! upgrades; each wave is a little harder, and the high ones bring metal,
//! comets and rocks that burst. See "Jogos rápidos" in `docs/contexto.md`.

use super::Rng;

/// The field, in its own units; what leaves on one side comes in on the
/// other. The same at any size on screen, so records compare.
pub const WIDTH: f32 = 480.0;
pub const HEIGHT: f32 = 300.0;

pub const LIVES: u32 = 3;
/// The waves that bring each kind for the first time.
const METAL_FROM: u32 = 4;
const COMET_FROM: u32 = 6;
const BOMB_FROM: u32 = 8;
const MOST_COMETS: usize = 3;

const STEP: f32 = 1.0 / 120.0;
/// Ship: radians/s, units/s², units/s, and how fast it coasts to a stop.
const TURN: f32 = 3.7;
const THRUST: f32 = 170.0;
const TOP_SPEED: f32 = 210.0;
const DRAG: f32 = 0.45;
pub const SHIP_R: f32 = 7.0;
const NOSE: f32 = 14.0;

const SHOT_SPEED: f32 = 320.0;
const SHOT_LIFE: f32 = 0.85;
const MOST_SHOTS: usize = 5;
/// Between shots, tapping and holding the key.
const TAP: f32 = 0.12;
const HOLD: f32 = 0.26;

const SHARDS: u8 = 7;
const SHARD_SPEED: f32 = 105.0;
const SHARD_LIFE: f32 = 1.0;
const SHARD_R: f32 = 3.0;

/// Seconds: with the wave clear, away after a hit (and at most, waiting for
/// room), protected when back, and each number of the countdown.
const CALM: f32 = 1.3;
const AWAY: f32 = 1.4;
const AWAY_MOST: f32 = 4.0;
const SHIELD: f32 = 2.2;
const COUNT: f32 = 0.7;
/// Free around the ship when it comes back, and when a wave arrives.
const ROOM: f32 = 70.0;
const FAR: f32 = 120.0;

pub type Point = (f32, f32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Rock,
    /// Takes two shots.
    Metal,
    /// Goes after the ship.
    Comet,
    /// Bursts into shards.
    Bomb,
}

impl Kind {
    pub fn news(self) -> &'static str {
        match self {
            Self::Rock => "",
            Self::Metal => "Asteroide de metal: aguenta dois tiros",
            Self::Comet => "Cometa: persegue a nave",
            Self::Bomb => "Asteroide instável: explode em fragmentos, atire de longe",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    Large,
    Medium,
    Small,
}

#[derive(Debug, Clone)]
pub struct Rock {
    pub kind: Kind,
    pub size: Size,
    pub at: Point,
    pub speed: Point,
    pub angle: f32,
    spin: f32,
    /// Its shape and colour.
    pub seed: u32,
    /// Shots it still takes.
    pub hits: u8,
}

impl Rock {
    pub fn radius(&self) -> f32 {
        match (self.kind, self.size) {
            (Kind::Comet, _) => 9.0,
            (Kind::Bomb, _) => 18.0,
            (_, Size::Large) => 27.0,
            (_, Size::Medium) => 16.0,
            (_, Size::Small) => 9.0,
        }
    }

    fn points(&self) -> u32 {
        match (self.kind, self.size) {
            (Kind::Comet, _) => 120,
            (Kind::Bomb, _) => 60,
            (Kind::Metal, _) => 40,
            (_, Size::Large) => 20,
            (_, Size::Medium) => 40,
            (_, Size::Small) => 80,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Ship {
    pub at: Point,
    pub speed: Point,
    /// Radians, clockwise from up.
    pub angle: f32,
    /// Seconds it still cannot be hit.
    pub shield: f32,
    pub thrusting: bool,
}

impl Ship {
    fn new(shield: f32) -> Self {
        Self {
            at: (WIDTH / 2.0, HEIGHT / 2.0),
            speed: (0.0, 0.0),
            angle: 0.0,
            shield,
            thrusting: false,
        }
    }

    fn ahead(&self) -> Point {
        (self.angle.sin(), -self.angle.cos())
    }
}

/// A shot, a shard or a spark: something small with little time left.
#[derive(Debug, Clone)]
pub struct Mote {
    pub at: Point,
    pub speed: Point,
    pub left: f32,
    /// The rock a spark came from.
    pub from: Option<(Kind, u32)>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Controls {
    pub left: bool,
    pub right: bool,
    pub thrust: bool,
    pub fire: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    Ready,
    /// Back from a pause: 3, 2, 1.
    Countdown,
    Flying,
    Paused,
    Over,
}

/// What to play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    Shot,
    Thrust,
    Split(Size),
    Clang,
    Burst,
    Hit,
    Wave,
    Count,
}

pub struct Flare {
    rng: Rng,
    phase: Phase,
    time: f32,
    wave: u32,
    wave_time: f32,
    points: u32,
    lives: u32,
    pub controls: Controls,
    /// The fire key went down since the last shot.
    trigger: bool,
    since_shot: f32,
    since_puff: f32,
    calm: f32,
    away: f32,
    ship: Option<Ship>,
    rocks: Vec<Rock>,
    shots: Vec<Mote>,
    shards: Vec<Mote>,
    sparks: Vec<Mote>,
}

impl Flare {
    pub fn new(seed: u64) -> Self {
        let mut game = Self {
            rng: Rng::new(seed),
            phase: Phase::Ready,
            time: 0.0,
            wave: 1,
            wave_time: 0.0,
            points: 0,
            lives: LIVES,
            controls: Controls::default(),
            trigger: false,
            since_shot: HOLD,
            since_puff: HOLD,
            calm: 0.0,
            away: 0.0,
            ship: Some(Ship::new(0.0)),
            rocks: Vec::new(),
            shots: Vec::new(),
            shards: Vec::new(),
            sparks: Vec::new(),
        };
        // Something to look at before the first run: rocks all over.
        game.bring_wave();
        for rock in &mut game.rocks {
            rock.at = wrap(add(rock.at, rock.speed, 5.0));
        }
        game
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Seconds in this phase.
    pub fn phase_time(&self) -> f32 {
        self.time
    }

    pub fn wave(&self) -> u32 {
        self.wave
    }

    /// Seconds since this wave came.
    pub fn wave_time(&self) -> f32 {
        self.wave_time
    }

    pub fn points(&self) -> u32 {
        self.points
    }

    pub fn lives(&self) -> u32 {
        self.lives
    }

    pub fn ship(&self) -> Option<&Ship> {
        self.ship.as_ref()
    }

    pub fn rocks(&self) -> &[Rock] {
        &self.rocks
    }

    pub fn shots(&self) -> &[Mote] {
        &self.shots
    }

    pub fn shards(&self) -> &[Mote] {
        &self.shards
    }

    pub fn sparks(&self) -> &[Mote] {
        &self.sparks
    }

    /// 3, 2 or 1, while coming back from a pause.
    pub fn count(&self) -> Option<u32> {
        (self.phase == Phase::Countdown).then(|| 3 - ((self.time / COUNT) as u32).min(2))
    }

    /// The kind this wave brought for the first time.
    pub fn novelty(&self) -> Option<Kind> {
        match self.wave {
            METAL_FROM => Some(Kind::Metal),
            COMET_FROM => Some(Kind::Comet),
            BOMB_FROM => Some(Kind::Bomb),
            _ => None,
        }
    }

    /// Started and not over, even if paused.
    pub fn under_way(&self) -> bool {
        !matches!(self.phase, Phase::Ready | Phase::Over)
    }

    pub fn start(&mut self) -> Vec<Cue> {
        *self = Self::new(self.rng.next());
        self.enter(Phase::Flying);
        self.ship = Some(Ship::new(SHIELD));
        self.rocks.clear();
        self.bring_wave();
        vec![Cue::Wave]
    }

    pub fn pause(&mut self) {
        if self.under_way() {
            self.enter(Phase::Paused);
            self.controls = Controls::default();
            self.trigger = false;
        }
    }

    pub fn resume(&mut self) -> Vec<Cue> {
        if self.phase != Phase::Paused {
            return Vec::new();
        }
        self.enter(Phase::Countdown);
        vec![Cue::Count]
    }

    /// The fire key went down: shoots even if it comes up right away.
    pub fn pull_trigger(&mut self) {
        self.trigger = self.phase == Phase::Flying;
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.time = 0.0;
    }

    pub fn advance(&mut self, seconds: f32) -> Vec<Cue> {
        let mut cues = Vec::new();
        let mut left = seconds;
        while left > 0.0 {
            let dt = left.min(STEP);
            left -= dt;
            match self.phase {
                Phase::Ready | Phase::Paused => break,
                Phase::Countdown => {
                    let before = self.count();
                    self.time += dt;
                    if self.time >= 3.0 * COUNT {
                        self.enter(Phase::Flying);
                    } else if self.count() != before {
                        cues.push(Cue::Count);
                    }
                }
                Phase::Flying | Phase::Over => {
                    self.time += dt;
                    self.step(dt, &mut cues);
                }
            }
        }
        cues
    }

    fn step(&mut self, dt: f32, cues: &mut Vec<Cue>) {
        self.wave_time += dt;
        self.fly(dt, cues);
        self.drift(dt);
        self.shoot_down(cues);
        self.crash(cues);
        if self.phase != Phase::Flying {
            return;
        }
        if self.ship.is_none() {
            self.come_back(dt);
        }
        if self.rocks.is_empty() && self.ship.is_some() {
            self.calm += dt;
            if self.calm >= CALM {
                self.wave += 1;
                self.bring_wave();
                cues.push(Cue::Wave);
            }
        }
    }

    fn fly(&mut self, dt: f32, cues: &mut Vec<Cue>) {
        self.since_shot += dt;
        self.since_puff += dt;
        let Some(ship) = &mut self.ship else {
            self.trigger = false;
            return;
        };
        let held = self.controls;
        let turn = f32::from(i8::from(held.right) - i8::from(held.left));
        ship.angle = (ship.angle + turn * TURN * dt).rem_euclid(std::f32::consts::TAU);
        ship.shield = (ship.shield - dt).max(0.0);
        ship.thrusting = held.thrust;
        let ahead = ship.ahead();
        if held.thrust {
            ship.speed = add(ship.speed, ahead, THRUST * dt);
            if self.since_puff >= PUFF {
                self.since_puff = 0.0;
                cues.push(Cue::Thrust);
            }
        }
        let keep = (-DRAG * dt).exp();
        let speed = length(ship.speed);
        let limit = if speed > TOP_SPEED {
            TOP_SPEED / speed
        } else {
            1.0
        };
        ship.speed = (ship.speed.0 * keep * limit, ship.speed.1 * keep * limit);
        ship.at = wrap(add(ship.at, ship.speed, dt));

        let wait = if self.trigger { TAP } else { HOLD };
        if (self.trigger || held.fire) && self.since_shot >= wait {
            self.trigger = false;
            if self.shots.len() < MOST_SHOTS {
                self.since_shot = 0.0;
                self.shots.push(Mote {
                    at: wrap(add(ship.at, ahead, NOSE)),
                    speed: add(ship.speed, ahead, SHOT_SPEED),
                    left: SHOT_LIFE,
                    from: None,
                });
                cues.push(Cue::Shot);
            }
        }
    }

    fn drift(&mut self, dt: f32) {
        let target = self.ship.as_ref().map(|s| s.at);
        for rock in &mut self.rocks {
            if let (Kind::Comet, Some(target)) = (rock.kind, target) {
                // Turns towards the ship, but not on the spot: it can be
                // dodged.
                let to = delta(rock.at, target);
                let heading = rock.speed.1.atan2(rock.speed.0);
                let off = angle_between(heading, to.1.atan2(to.0));
                let (sin, cos) = (heading + off.clamp(-1.3 * dt, 1.3 * dt)).sin_cos();
                let speed = length(rock.speed);
                rock.speed = (cos * speed, sin * speed);
            }
            rock.at = wrap(add(rock.at, rock.speed, dt));
            rock.angle += rock.spin * dt;
        }
        for motes in [&mut self.shots, &mut self.shards, &mut self.sparks] {
            for mote in motes.iter_mut() {
                mote.at = wrap(add(mote.at, mote.speed, dt));
                mote.left -= dt;
            }
            motes.retain(|m| m.left > 0.0);
        }
    }

    fn shoot_down(&mut self, cues: &mut Vec<Cue>) {
        let mut i = 0;
        while i < self.shots.len() {
            let at = self.shots[i].at;
            let hit = self
                .rocks
                .iter()
                .position(|r| length(delta(at, r.at)) < r.radius() + 1.5);
            let Some(hit) = hit else {
                i += 1;
                continue;
            };
            self.shots.swap_remove(i);
            if self.rocks[hit].hits > 1 {
                self.rocks[hit].hits -= 1;
                let (kind, seed) = (self.rocks[hit].kind, self.rocks[hit].seed);
                self.scatter(at, (kind, seed), 4);
                cues.push(Cue::Clang);
            } else {
                self.points += self.rocks[hit].points();
                self.break_up(hit, cues);
            }
        }
    }

    fn crash(&mut self, cues: &mut Vec<Cue>) {
        let Some(ship) = self.ship.as_ref().filter(|s| s.shield <= 0.0) else {
            return;
        };
        let at = ship.at;
        let near = |other: Point, r: f32| length(delta(at, other)) < r + SHIP_R;
        // A rock's corners are not all as far out as its radius.
        let rock = self
            .rocks
            .iter()
            .position(|r| near(r.at, r.radius() * 0.88));
        if rock.is_none() && !self.shards.iter().any(|s| near(s.at, SHARD_R)) {
            return;
        }
        if let Some(rock) = rock {
            self.break_up(rock, cues);
        }
        self.ship = None;
        self.away = 0.0;
        self.lives -= 1;
        self.scatter(at, (Kind::Bomb, 0), 14);
        cues.push(Cue::Hit);
        if self.lives == 0 {
            self.controls = Controls::default();
            // What was still in the air does not score any more.
            self.shots.clear();
            self.enter(Phase::Over);
        }
    }

    /// Back in the middle, once there is room for it.
    fn come_back(&mut self, dt: f32) {
        self.away += dt;
        let middle = (WIDTH / 2.0, HEIGHT / 2.0);
        let free = self
            .rocks
            .iter()
            .all(|r| length(delta(middle, r.at)) > r.radius() + ROOM);
        if self.away >= AWAY && (free || self.away >= AWAY_MOST) {
            self.ship = Some(Ship::new(SHIELD));
        }
    }

    fn break_up(&mut self, index: usize, cues: &mut Vec<Cue>) {
        let rock = self.rocks.swap_remove(index);
        self.scatter(rock.at, (rock.kind, rock.seed), 7);
        if rock.kind == Kind::Bomb {
            let first = self.rng.unit();
            for i in 0..SHARDS {
                let turn = (f32::from(i) + first) / f32::from(SHARDS);
                let (sin, cos) = (turn * std::f32::consts::TAU).sin_cos();
                self.shards.push(Mote {
                    at: rock.at,
                    speed: (cos * SHARD_SPEED, sin * SHARD_SPEED),
                    left: SHARD_LIFE,
                    from: Some((Kind::Bomb, 0)),
                });
            }
            cues.push(Cue::Burst);
            return;
        }
        cues.push(Cue::Split(rock.size));
        let smaller = match (rock.kind, rock.size) {
            (Kind::Comet, _) | (_, Size::Small) => return,
            (_, Size::Large) => Size::Medium,
            (_, Size::Medium) => Size::Small,
        };
        let heading = rock.speed.1.atan2(rock.speed.0);
        for side in [-1.0, 1.0] {
            let turn = side * (0.35 + 0.7 * self.rng.unit());
            let (sin, cos) = (heading + turn).sin_cos();
            let at = wrap(add(rock.at, (cos, sin), rock.radius() * 0.45));
            let part = self.rock(Kind::Rock, smaller, at, heading + turn);
            self.rocks.push(part);
        }
    }

    fn scatter(&mut self, at: Point, from: (Kind, u32), count: u8) {
        for _ in 0..count {
            let (sin, cos) = (self.rng.unit() * std::f32::consts::TAU).sin_cos();
            let speed = 25.0 + 70.0 * self.rng.unit();
            self.sparks.push(Mote {
                at,
                speed: (cos * speed, sin * speed),
                left: 0.3 + 0.4 * self.rng.unit(),
                from: Some(from),
            });
        }
    }

    /// How much faster than in the first wave things move.
    fn haste(&self) -> f32 {
        (1.0 + 0.045 * (self.wave - 1) as f32).min(1.8)
    }

    fn rock(&mut self, kind: Kind, size: Size, at: Point, heading: f32) -> Rock {
        let (slow, fast) = match (kind, size) {
            (Kind::Comet, _) => (52.0, 60.0),
            (_, Size::Large) => (18.0, 32.0),
            (_, Size::Medium) => (30.0, 50.0),
            (_, Size::Small) => (42.0, 70.0),
        };
        let speed = (slow + (fast - slow) * self.rng.unit()) * self.haste();
        let (sin, cos) = heading.sin_cos();
        Rock {
            kind,
            size,
            at,
            speed: (cos * speed, sin * speed),
            angle: self.rng.unit() * std::f32::consts::TAU,
            spin: (self.rng.unit() - 0.5) * 1.8,
            seed: self.rng.below(u32::MAX),
            hits: if kind == Kind::Metal { 2 } else { 1 },
        }
    }

    /// What comes in this wave; the rest of the count is plain rocks.
    fn specials(&mut self) -> Vec<Kind> {
        let wave = self.wave;
        if wave < METAL_FROM {
            return Vec::new();
        }
        let known: Vec<_> = [
            (METAL_FROM, Kind::Metal),
            (COMET_FROM, Kind::Comet),
            (BOMB_FROM, Kind::Bomb),
        ]
        .into_iter()
        .filter(|(from, _)| wave >= *from)
        .map(|(_, kind)| kind)
        .collect();
        let count = (1 + (wave - METAL_FROM) / 2).min(5) as usize;
        let mut specials: Vec<_> = self.novelty().into_iter().collect();
        while specials.len() < count {
            let kind = known[self.rng.below(known.len() as u32) as usize];
            let comets = specials.iter().filter(|k| **k == Kind::Comet).count();
            let full = kind == Kind::Comet && comets >= MOST_COMETS;
            specials.push(if full { Kind::Metal } else { kind });
        }
        specials
    }

    fn bring_wave(&mut self) {
        self.calm = 0.0;
        self.wave_time = 0.0;
        let mut kinds = self.specials();
        let count = (3 + self.wave / 2).min(7) as usize;
        kinds.resize(count.max(kinds.len()), Kind::Rock);
        let ship = self
            .ship
            .as_ref()
            .map_or((WIDTH / 2.0, HEIGHT / 2.0), |s| s.at);
        for kind in kinds {
            // From an edge, the best of a few places: away from the ship.
            let mut best = (0.0, 0.0);
            for _ in 0..12 {
                let at = if self.rng.below(2) == 0 {
                    (0.0, self.rng.unit() * HEIGHT)
                } else {
                    (self.rng.unit() * WIDTH, 0.0)
                };
                if length(delta(ship, at)) > length(delta(ship, best)) {
                    best = at;
                }
                if length(delta(ship, best)) > FAR {
                    break;
                }
            }
            let heading = self.rng.unit() * std::f32::consts::TAU;
            let rock = self.rock(kind, Size::Large, best, heading);
            self.rocks.push(rock);
        }
    }
}

/// Between two puffs of the engine's sound, which overlap.
pub const PUFF: f32 = 0.12;

fn add(a: Point, b: Point, times: f32) -> Point {
    (a.0 + b.0 * times, a.1 + b.1 * times)
}

fn length(a: Point) -> f32 {
    a.0.hypot(a.1)
}

fn wrap(at: Point) -> Point {
    (at.0.rem_euclid(WIDTH), at.1.rem_euclid(HEIGHT))
}

/// From `a` to `b` the short way, across an edge if need be.
fn delta(a: Point, b: Point) -> Point {
    let short = |d: f32, all: f32| d - all * (d / all).round();
    (short(b.0 - a.0, WIDTH), short(b.1 - a.1, HEIGHT))
}

/// The turn from `a` to `b`, -π to π.
fn angle_between(a: f32, b: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (b - a + PI).rem_euclid(TAU) - PI
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flying(seed: u64) -> Flare {
        let mut game = Flare::new(seed);
        game.start();
        game
    }

    /// Only `rocks`, out of the ship's way, with the ship protected.
    fn with(kind: Kind, size: Size) -> Flare {
        let mut game = flying(1);
        game.rocks.clear();
        let mut rock = game.rock(kind, size, (60.0, 60.0), 0.0);
        rock.speed = (0.0, 0.0);
        game.rocks.push(rock);
        game
    }

    /// A shot that is about to hit the first rock.
    fn hit(game: &mut Flare) -> Vec<Cue> {
        game.shots.push(Mote {
            at: game.rocks[0].at,
            speed: (0.0, 0.0),
            left: 1.0,
            from: None,
        });
        game.advance(STEP)
    }

    #[test]
    fn rocks_split_twice() {
        let mut game = with(Kind::Rock, Size::Large);
        let mut sizes = Vec::new();
        for _ in 0..7 {
            sizes.push(game.rocks[0].size);
            // The parts drift apart, so only one is hit at a time.
            game.rocks.iter_mut().for_each(|r| r.speed = (0.0, 0.0));
            let first = game.rocks[0].clone();
            let more = game.rocks.len();
            hit(&mut game);
            assert!(game.shots.is_empty());
            let parts = if first.size == Size::Small { 0 } else { 2 };
            assert_eq!(game.rocks.len(), more - 1 + parts);
        }
        assert!(game.rocks.is_empty());
        assert_eq!(game.points(), 20 + 2 * 40 + 4 * 80);
        assert_eq!(sizes.iter().filter(|s| **s == Size::Small).count(), 4);
    }

    #[test]
    fn metal_takes_two_shots() {
        let mut game = with(Kind::Metal, Size::Large);
        assert_eq!(hit(&mut game), [Cue::Clang]);
        assert_eq!((game.rocks.len(), game.points()), (1, 0));
        assert_eq!(hit(&mut game), [Cue::Split(Size::Large)]);
        assert_eq!(game.rocks.len(), 2);
        assert!(game.rocks.iter().all(|r| r.kind == Kind::Rock));
    }

    #[test]
    fn a_burst_hurts_but_does_not_hold_the_wave() {
        let mut game = with(Kind::Bomb, Size::Large);
        assert_eq!(hit(&mut game), [Cue::Burst]);
        assert!(game.rocks.is_empty());
        assert_eq!(game.shards.len(), usize::from(SHARDS));
        let ship = game.ship.as_mut().expect("ship");
        ship.shield = 0.0;
        ship.at = (60.0 + 20.0, 60.0);
        let mut other = game.shards[0].clone();
        other.at = (80.0, 60.0);
        game.shards = vec![other];
        assert!(game.advance(STEP).contains(&Cue::Hit));
        assert_eq!(game.lives(), LIVES - 1);
    }

    #[test]
    fn comets_come_after_the_ship_across_the_edge() {
        let mut game = with(Kind::Comet, Size::Large);
        game.rocks[0].at = (10.0, 150.0);
        game.rocks[0].speed = (0.0, 55.0);
        let ship = game.ship.as_mut().expect("ship");
        ship.at = (WIDTH - 60.0, 150.0);
        ship.shield = 60.0;
        let before = length(delta(game.rocks[0].at, (WIDTH - 60.0, 150.0)));
        let mut nearest = before;
        for _ in 0..40 {
            game.advance(0.1);
            nearest = nearest.min(length(delta(game.rocks[0].at, (WIDTH - 60.0, 150.0))));
        }
        assert!(nearest < 20.0, "{before} → {nearest}");
        // It goes on at the same speed.
        assert!((length(game.rocks[0].speed) - 55.0).abs() < 0.5);
    }

    #[test]
    fn waves_follow_each_other() {
        let mut game = flying(3);
        for wave in 1..=30 {
            assert_eq!(game.wave(), wave);
            let kinds: Vec<_> = game.rocks.iter().map(|r| r.kind).collect();
            assert!((3..=7).contains(&kinds.len()));
            let comets = kinds.iter().filter(|k| **k == Kind::Comet).count();
            assert!(comets <= MOST_COMETS);
            for (from, kind) in [
                (METAL_FROM, Kind::Metal),
                (COMET_FROM, Kind::Comet),
                (BOMB_FROM, Kind::Bomb),
            ] {
                if wave < from {
                    assert!(!kinds.contains(&kind));
                } else if wave == from {
                    assert!(kinds.contains(&kind));
                    assert_eq!(game.novelty(), Some(kind));
                }
            }
            // Nothing arrives on top of the ship.
            let ship = game.ship().expect("ship").at;
            for rock in game.rocks() {
                assert!(length(delta(ship, rock.at)) > 80.0);
            }
            game.rocks.clear();
            let cues = game.advance(CALM + 2.0 * STEP);
            assert!(cues.contains(&Cue::Wave));
        }
    }

    #[test]
    fn three_lives() {
        let mut game = with(Kind::Rock, Size::Large);
        for left in [2, 1, 0] {
            let at = {
                let ship = game.ship.as_mut().expect("ship");
                ship.shield = 0.0;
                ship.at
            };
            let mut rock = game.rock(Kind::Rock, Size::Small, at, 0.0);
            rock.speed = (0.0, 0.0);
            game.rocks.push(rock);
            game.pull_trigger();
            let cues = game.advance(STEP);
            assert!(cues.contains(&Cue::Hit));
            assert_eq!(game.lives(), left);
            assert!(game.ship().is_none());
            if left > 0 {
                let mut waited = 0.0;
                while game.ship().is_none() && waited < AWAY_MOST + 0.1 {
                    game.advance(0.05);
                    waited += 0.05;
                }
                assert!(waited > AWAY - 0.1);
                // Back, and safe for a moment.
                assert!(game.ship().is_some_and(|s| s.shield > 2.0));
            }
        }
        assert_eq!(game.phase(), Phase::Over);
        assert!(!game.under_way() && game.shots().is_empty());
        // The rocks go on drifting, and nothing else happens.
        game.advance(10.0);
        assert!(game.ship().is_none());
        game.start();
        assert_eq!((game.lives(), game.points(), game.wave()), (LIVES, 0, 1));
    }

    #[test]
    fn freezes_and_counts_down() {
        let mut game = flying(5);
        game.controls.thrust = true;
        game.advance(0.5);
        let at = game.ship().expect("ship").at;
        game.pause();
        assert_eq!(game.controls, Controls::default());
        assert!(game.under_way() && game.advance(5.0).is_empty());
        assert_eq!(game.resume(), [Cue::Count]);
        assert_eq!(game.count(), Some(3));
        game.advance(COUNT + 0.01);
        assert_eq!(game.count(), Some(2));
        // Paused again in the middle of the count: it starts over.
        game.pause();
        game.resume();
        assert_eq!(game.count(), Some(3));
        assert_eq!(game.ship().expect("ship").at, at);
        game.advance(3.0 * COUNT + 0.02);
        assert_eq!((game.phase(), game.count()), (Phase::Flying, None));
        assert_ne!(game.ship().expect("ship").at, at);
    }

    #[test]
    fn shoots_on_a_tap_and_while_held() {
        let mut game = with(Kind::Rock, Size::Large);
        game.pull_trigger();
        assert_eq!(game.advance(0.05), [Cue::Shot]);
        assert!(game.advance(0.5).is_empty());
        game.controls.fire = true;
        let shots = game.advance(1.0);
        assert!((3..=4).contains(&shots.len()), "{shots:?}");
        assert!(game.shots().len() <= MOST_SHOTS);
    }

    #[test]
    fn keeps_its_speed_within_bounds() {
        let mut game = with(Kind::Rock, Size::Large);
        game.ship.as_mut().expect("ship").shield = 60.0;
        game.controls.thrust = true;
        game.advance(6.0);
        let fast = length(game.ship().expect("ship").speed);
        assert!((TOP_SPEED * 0.9..=TOP_SPEED + 2.0).contains(&fast));
        // Inertia: it coasts.
        game.controls.thrust = false;
        game.advance(1.0);
        let coasting = length(game.ship().expect("ship").speed);
        assert!((0.5 * fast..0.8 * fast).contains(&coasting));
    }

    /// A pilot that never moves: turns to the nearest threat and shoots.
    /// Decides only every `reaction` seconds, so it overshoots like people do.
    fn sitting_pilot(seed: u64, reaction: f32) -> u32 {
        let mut game = flying(seed);
        let (mut time, mut decided) = (0.0f32, f32::MIN);
        while game.phase() != Phase::Over && time < 1200.0 {
            if time - decided >= reaction {
                decided = time;
                game.controls = Controls::default();
                if let Some(ship) = game.ship() {
                    let target = game.rocks().iter().min_by(|a, b| {
                        let far = |r: &Rock| length(delta(ship.at, r.at)) - r.radius();
                        far(a).total_cmp(&far(b))
                    });
                    if let Some(rock) = target {
                        let to = delta(ship.at, rock.at);
                        let lead = add(to, rock.speed, length(to) / SHOT_SPEED);
                        let off = angle_between(ship.angle, lead.0.atan2(-lead.1));
                        let enough = (TURN * reaction / 2.0).max(0.04);
                        game.controls.right = off > enough;
                        game.controls.left = off < -enough;
                        game.controls.fire = off.abs() < enough + 0.1;
                    }
                }
            }
            game.advance(1.0 / 60.0);
            time += 1.0 / 60.0;
        }
        game.wave()
    }

    /// The first waves are for everybody, the legend's is not given away.
    #[test]
    fn gets_harder() {
        let middle = |reaction| {
            let mut waves: Vec<_> = (0..30).map(|s| sitting_pilot(s, reaction)).collect();
            waves.sort_unstable();
            waves[15]
        };
        let (slow, quick) = (middle(0.3), middle(0.1));
        assert!((3..10).contains(&slow), "{slow}");
        assert!((10..20).contains(&quick), "{quick}");
    }
}

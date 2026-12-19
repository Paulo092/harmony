//! What is kept of the quick games, only on this computer: each game's
//! record and badges, in `$XDG_DATA_HOME/harmony/games.ini`.

use std::cell::RefCell;
use std::path::PathBuf;

use gtk::glib;

use super::badge::Badge;
use super::view::News;
use super::{GAMES, Game};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Record {
    pub points: u32,
    /// The longest sequence repeated, or the highest wave reached (maybe
    /// not in the same run as the points).
    pub reach: u32,
    /// In the order of [`Game::badges`].
    pub badges: [bool; 3],
}

impl Record {
    /// Takes in a run with `points` and `reach` so far; `over`: it ended.
    /// The badges it earned.
    fn take(&mut self, game: Game, points: u32, reach: u32, over: bool) -> Vec<Badge> {
        self.points = self.points.max(points);
        self.reach = self.reach.max(reach);
        let (mark, legend) = game.marks();
        let earned = [over, reach >= mark, reach >= legend];
        let mut badges = Vec::new();
        for (i, badge) in game.badges().into_iter().enumerate() {
            if earned[i] && !self.badges[i] {
                self.badges[i] = true;
                badges.push(badge);
            }
        }
        badges
    }
}

thread_local! {
    static RECORDS: RefCell<[Option<Record>; GAMES]> = const { RefCell::new([None; GAMES]) };
}

pub fn of(game: Game) -> Record {
    RECORDS.with_borrow_mut(|records| *records[game as usize].get_or_insert_with(|| load(game)))
}

/// Keeps what a run reached so far. `to_beat`: the record when it started,
/// because a run that was paused already left its points here.
pub fn keep(game: Game, (points, reach): (u32, u32), to_beat: u32, over: bool) -> News {
    let before = of(game);
    let mut record = before;
    let badges = record.take(game, points, reach, over);
    if record != before {
        RECORDS.with_borrow_mut(|records| records[game as usize] = Some(record));
        if let Err(err) = save(game, &record) {
            tracing::warn!("cannot keep the games' records: {err}");
        }
    }
    News {
        // The first run is no record: anything would be.
        record: to_beat > 0 && points > to_beat,
        badges,
    }
}

fn file() -> Option<PathBuf> {
    let dir = glib::user_data_dir();
    (!dir.as_os_str().is_empty()).then(|| dir.join("harmony").join("games.ini"))
}

fn load(game: Game) -> Record {
    let keys = glib::KeyFile::new();
    let loaded =
        file().is_some_and(|file| keys.load_from_file(file, glib::KeyFileFlags::NONE).is_ok());
    if loaded {
        read(game, &keys)
    } else {
        Record::default()
    }
}

fn read(game: Game, keys: &glib::KeyFile) -> Record {
    let number = |key| {
        let number = keys.uint64(game.id(), key).unwrap_or(0);
        u32::try_from(number).unwrap_or(u32::MAX)
    };
    Record {
        points: number("points"),
        reach: number(game.reach_key()),
        badges: game
            .badges()
            .map(|b| keys.boolean(game.id(), b.id()).unwrap_or(false)),
    }
}

fn write(game: Game, record: &Record, keys: &glib::KeyFile) {
    keys.set_uint64(game.id(), "points", record.points.into());
    keys.set_uint64(game.id(), game.reach_key(), record.reach.into());
    for (badge, has) in game.badges().iter().zip(record.badges) {
        keys.set_boolean(game.id(), badge.id(), has);
    }
}

fn save(game: Game, record: &Record) -> Result<(), String> {
    let Some(path) = file() else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let keys = glib::KeyFile::new();
    // Keep whatever else is in the file (the other games).
    let _ = keys.load_from_file(&path, glib::KeyFileFlags::KEEP_COMMENTS);
    write(game, record, &keys);
    keys.save_to_file(&path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badges_come_once() {
        let mut record = Record::default();
        let mut take = |points, notes, over| record.take(Game::Echo, points, notes, over);
        assert_eq!(take(10, 1, false), []);
        assert_eq!(take(30, 2, true), [Badge::FirstEcho]);
        assert_eq!(take(20, 2, true), []);
        let both = [Badge::EmberMemory, Badge::EternalEcho];
        assert_eq!(take(9000, 50, false), both);
        assert_eq!(take(9000, 50, true), []);
    }

    #[test]
    fn each_game_has_its_marks() {
        let mut record = Record::default();
        let mut take = |wave, over| record.take(Game::Flare, 100, wave, over);
        assert_eq!(take(9, true), [Badge::FirstFlight]);
        assert_eq!(take(10, false), [Badge::CleanBelt]);
        assert_eq!(take(19, true), []);
        assert_eq!(take(20, false), [Badge::Supernova]);
    }

    #[test]
    fn keeps_the_best_of_each() {
        let mut record = Record::default();
        record.take(Game::Echo, 110, 4, true);
        // Even from different runs.
        record.take(Game::Echo, 5, 9, true);
        assert_eq!((record.points, record.reach), (110, 9));
    }

    #[test]
    fn survives_the_disk() {
        let echo = Record {
            points: 1340,
            reach: 34,
            badges: [true, true, false],
        };
        let flare = Record {
            points: 4380,
            reach: 12,
            badges: [true, false, false],
        };
        let keys = glib::KeyFile::new();
        write(Game::Echo, &echo, &keys);
        write(Game::Flare, &flare, &keys);
        assert_eq!(read(Game::Echo, &keys), echo);
        assert_eq!(read(Game::Flare, &keys), flare);
        // The key it had when this was the only game.
        assert_eq!(keys.uint64("eco-de-brasas", "notes"), Ok(34));
        assert_eq!(read(Game::Echo, &glib::KeyFile::new()), Record::default());
    }
}

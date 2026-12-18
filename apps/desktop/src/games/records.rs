//! What is kept of the quick games, only on this computer: each game's
//! record and badges, in `$XDG_DATA_HOME/harmony/games.ini`.

use std::cell::RefCell;
use std::path::PathBuf;

use gtk::glib;

use super::badge::Badge;

const ECHO: &str = "eco-de-brasas";
/// Sequence lengths that earn "Memória em Brasa" and "Eco Eterno".
const MARK_NOTES: u32 = 30;
const LEGEND_NOTES: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Record {
    pub points: u32,
    /// The longest sequence repeated (maybe not in the same run).
    pub notes: u32,
    /// In [`Badge::ALL`]'s order.
    pub badges: [bool; 3],
}

/// What a run changed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct News {
    /// More points than ever (not on the first run: anything would be).
    pub record: bool,
    pub badges: Vec<Badge>,
}

impl Record {
    /// Takes in a run with `points` and `notes` so far; `over`: it ended.
    fn take(&mut self, points: u32, notes: u32, over: bool) -> News {
        let record = points > self.points && self.points > 0;
        self.points = self.points.max(points);
        self.notes = self.notes.max(notes);
        let mut badges = Vec::new();
        for (badge, has) in Badge::ALL.into_iter().zip(&mut self.badges) {
            let earned = match badge {
                Badge::FirstEcho => over,
                Badge::EmberMemory => notes >= MARK_NOTES,
                Badge::EternalEcho => notes >= LEGEND_NOTES,
            };
            if earned && !*has {
                *has = true;
                badges.push(badge);
            }
        }
        News { record, badges }
    }
}

thread_local! {
    static RECORD: RefCell<Option<Record>> = const { RefCell::new(None) };
}

pub fn echo() -> Record {
    RECORD.with_borrow_mut(|record| *record.get_or_insert_with(load))
}

/// Keeps what a run of "Eco de Brasas" reached so far.
pub fn keep_echo(points: u32, notes: usize, over: bool) -> News {
    let before = echo();
    let mut record = before;
    let news = record.take(points, u32::try_from(notes).unwrap_or(u32::MAX), over);
    if record != before {
        RECORD.set(Some(record));
        if let Err(err) = save(&record) {
            tracing::warn!("cannot keep the games' records: {err}");
        }
    }
    news
}

fn file() -> Option<PathBuf> {
    let dir = glib::user_data_dir();
    (!dir.as_os_str().is_empty()).then(|| dir.join("harmony").join("games.ini"))
}

fn load() -> Record {
    let keys = glib::KeyFile::new();
    let loaded =
        file().is_some_and(|file| keys.load_from_file(file, glib::KeyFileFlags::NONE).is_ok());
    if loaded {
        read(&keys)
    } else {
        Record::default()
    }
}

fn read(keys: &glib::KeyFile) -> Record {
    let number = |key| {
        let number = keys.uint64(ECHO, key).unwrap_or(0);
        u32::try_from(number).unwrap_or(u32::MAX)
    };
    Record {
        points: number("points"),
        notes: number("notes"),
        badges: Badge::ALL.map(|b| keys.boolean(ECHO, b.id()).unwrap_or(false)),
    }
}

fn write(record: &Record, keys: &glib::KeyFile) {
    keys.set_uint64(ECHO, "points", record.points.into());
    keys.set_uint64(ECHO, "notes", record.notes.into());
    for (badge, has) in Badge::ALL.iter().zip(record.badges) {
        keys.set_boolean(ECHO, badge.id(), has);
    }
}

fn save(record: &Record) -> Result<(), String> {
    let Some(path) = file() else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let keys = glib::KeyFile::new();
    // Keep whatever else is in the file (a newer version's games).
    let _ = keys.load_from_file(&path, glib::KeyFileFlags::KEEP_COMMENTS);
    write(record, &keys);
    keys.save_to_file(&path).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn badges_come_once() {
        let mut record = Record::default();
        assert_eq!(record.take(10, 1, false), News::default());
        let news = record.take(30, 2, true);
        assert_eq!(news.badges, [Badge::FirstEcho]);
        assert!(news.record);
        assert_eq!(record.take(20, 2, true), News::default());
        let news = record.take(9000, 50, false);
        assert_eq!(news.badges, [Badge::EmberMemory, Badge::EternalEcho]);
        assert_eq!(record.take(9000, 50, true), News::default());
    }

    #[test]
    fn the_first_run_is_no_record() {
        let mut record = Record::default();
        assert!(!record.take(100, 4, true).record);
        assert!(!record.take(100, 4, true).record);
        assert!(record.take(110, 4, true).record);
        // The best of each, even from different runs.
        record.take(5, 9, true);
        assert_eq!((record.points, record.notes), (110, 9));
    }

    #[test]
    fn survives_the_disk() {
        let record = Record {
            points: 1340,
            notes: 34,
            badges: [true, true, false],
        };
        let keys = glib::KeyFile::new();
        write(&record, &keys);
        assert_eq!(read(&keys), record);
        assert_eq!(read(&glib::KeyFile::new()), Record::default());
    }
}

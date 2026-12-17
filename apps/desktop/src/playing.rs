//! The game we are playing, told to the room ("Jogando X"): a process
//! started by Steam carries `SteamAppId=<id>` in its environment; the
//! game's name is in Steam's `appmanifest_<id>.acf` and its cover in
//! Steam's picture cache. Only our own processes can be read, and only
//! the name, the Steam id and the cover leave this computer. Off in the
//! settings ("Mostrar o jogo que estou jogando").

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gtk::glib;
use harmony_media::game::Playing;
use harmony_media::session::SessionControl;
use harmony_protocol::{MAX_GAME_COVER_BYTES, check_game_cover};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

/// How often the processes are looked at.
const CHECK_EVERY: Duration = Duration::from_secs(15);

/// Steam's own tools, which run with an app id but are no game.
const NOT_GAMES: &[&str] = &[
    "Proton",
    "Steam Linux Runtime",
    "Steamworks Common Redistributables",
    "Steamworks Shared",
];

/// Tells the room what we play, as it changes, until `controls` closes.
/// `show` is the setting: off, nothing is looked at and the room hears we
/// play nothing.
pub async fn follow(controls: UnboundedSender<SessionControl>, mut show: watch::Receiver<bool>) {
    let mut told: Option<u32> = None;
    loop {
        let found = if *show.borrow_and_update() {
            tokio::task::spawn_blocking(detect).await.ok().flatten()
        } else {
            None
        };
        let id = found.as_ref().and_then(|p| p.steam_app_id);
        if id != told {
            tracing::info!(game = ?found.as_ref().map(|p| &p.name), "playing");
            if controls
                .send(SessionControl::SetPlaying(found.map(Box::new)))
                .is_err()
            {
                return;
            }
            told = id;
        }
        tokio::select! {
            () = tokio::time::sleep(CHECK_EVERY) => {}
            changed = show.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
        if controls.is_closed() {
            return;
        }
    }
}

/// The Steam game running now, if any.
pub fn detect() -> Option<Playing> {
    let roots = steam_roots();
    if roots.is_empty() {
        return None;
    }
    let mut seen = HashSet::new();
    for (id, pid) in running_app_ids() {
        if !seen.insert(id) {
            continue;
        }
        let Some(name) = game_name(&roots, id) else {
            continue;
        };
        if NOT_GAMES.iter().any(|tool| name.starts_with(tool)) {
            continue;
        }
        return Some(Playing {
            name,
            steam_app_id: Some(id),
            cover: cover(&roots, id),
            started: running_for(pid).and_then(|time| Instant::now().checked_sub(time)),
        });
    }
    None
}

/// The `SteamAppId` of our processes (other users' cannot be read), with
/// the process, in process order.
fn running_app_ids() -> Vec<(u32, u32)> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let own = std::process::id();
    let mut pids: Vec<u32> = dir
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .filter(|pid| *pid != own)
        .collect();
    pids.sort_unstable();
    pids.into_iter()
        .filter_map(|pid| {
            let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
            Some((app_id_in(&environ)?, pid))
        })
        .collect()
}

/// How long process `pid` has been running.
fn running_for(pid: u32) -> Option<Duration> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    // SAFETY: sysconf only reads a constant of the system.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    started_ago(&stat, &uptime, u64::try_from(ticks).ok()?)
}

/// From the texts of `/proc/<pid>/stat` and `/proc/uptime`: how long ago
/// the process started (field 22 of its stat, in clock ticks since boot).
fn started_ago(stat: &str, uptime: &str, ticks_per_sec: u64) -> Option<Duration> {
    if ticks_per_sec == 0 {
        return None;
    }
    // The name (field 2) is in parentheses and may hold spaces and ')'.
    let fields = &stat[stat.rfind(')')? + 1..];
    let start: u64 = fields.split_whitespace().nth(22 - 3)?.parse().ok()?;
    let since_boot = Duration::from_millis(start.checked_mul(1000)? / ticks_per_sec);
    let up: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    Duration::try_from_secs_f64(up)
        .ok()?
        .checked_sub(since_boot)
}

/// `SteamAppId=<id>` in a process's environment (NUL-separated), if not 0
/// (Steam gives 0 to games added by hand).
fn app_id_in(environ: &[u8]) -> Option<u32> {
    environ
        .split(|b| *b == 0)
        .find_map(|var| var.strip_prefix(b"SteamAppId="))
        .and_then(|id| std::str::from_utf8(id).ok()?.parse().ok())
        .filter(|id| *id > 0)
}

/// Where Steam keeps its files: the native install, the Flatpak and the
/// Snap, each once.
fn steam_roots() -> Vec<PathBuf> {
    let home = glib::home_dir();
    let candidates = [
        glib::user_data_dir().join("Steam"),
        home.join(".steam/steam"),
        home.join(".steam/root"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        home.join("snap/steam/common/.local/share/Steam"),
    ];
    let mut roots: Vec<PathBuf> = Vec::new();
    for path in candidates {
        if let Ok(real) = path.canonicalize()
            && real.join("steamapps").is_dir()
            && !roots.contains(&real)
        {
            roots.push(real);
        }
    }
    roots
}

/// The game's name, from its manifest in any of Steam's libraries.
fn game_name(roots: &[PathBuf], id: u32) -> Option<String> {
    let manifest = format!("appmanifest_{id}.acf");
    roots
        .iter()
        .flat_map(|root| libraries(root))
        .find_map(|library| {
            let text = std::fs::read_to_string(library.join("steamapps").join(&manifest)).ok()?;
            vdf_value(&text, "name").filter(|n| !n.trim().is_empty())
        })
}

/// The libraries of a Steam install: itself and the folders in its
/// `libraryfolders.vdf`.
fn libraries(root: &Path) -> Vec<PathBuf> {
    let mut found = vec![root.to_path_buf()];
    if let Ok(text) = std::fs::read_to_string(root.join("steamapps/libraryfolders.vdf")) {
        for path in vdf_values(&text, "path") {
            let path = PathBuf::from(path);
            if !found.contains(&path) {
                found.push(path);
            }
        }
    }
    found
}

/// The first `"key"  "value"` of a Valve key-value file.
fn vdf_value(text: &str, key: &str) -> Option<String> {
    vdf_values(text, key).into_iter().next()
}

/// Every `"key"  "value"` line with this key (case ignored).
fn vdf_values(text: &str, key: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let mut strings = quoted(line.trim());
            let found = strings.next()?;
            if !found.eq_ignore_ascii_case(key) {
                return None;
            }
            strings.next()
        })
        .collect()
}

/// The quoted strings of a line, with `\"` and `\\` undone.
fn quoted(line: &str) -> impl Iterator<Item = String> + '_ {
    let mut chars = line.chars();
    std::iter::from_fn(move || {
        chars.by_ref().find(|c| *c == '"')?;
        let mut out = String::new();
        loop {
            match chars.next()? {
                '"' => return Some(out),
                '\\' => out.push(chars.next()?),
                c => out.push(c),
            }
        }
    })
}

/// The game's wide picture from Steam's cache (`header.jpg`), if it is a
/// picture small enough to send.
fn cover(roots: &[PathBuf], id: u32) -> Option<glib::Bytes> {
    roots.iter().find_map(|root| {
        let cache = root.join("appcache/librarycache");
        [
            cache.join(id.to_string()).join("header.jpg"),
            cache.join(format!("{id}_header.jpg")),
        ]
        .into_iter()
        .find_map(|path| {
            let meta = std::fs::metadata(&path).ok()?;
            if meta.len() > MAX_GAME_COVER_BYTES {
                return None;
            }
            let data = std::fs::read(&path).ok()?;
            check_game_cover(&data).ok()?;
            Some(glib::Bytes::from_owned(data))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_app_id() {
        assert_eq!(app_id_in(b"HOME=/h\0SteamAppId=620\0X=1\0"), Some(620));
        assert_eq!(app_id_in(b"SteamAppId=0\0"), None);
        assert_eq!(app_id_in(b"SteamGameId=620\0"), None);
        assert_eq!(app_id_in(b"NotSteamAppId=620\0"), None);
    }

    #[test]
    fn reads_when_a_process_started() {
        let before: Vec<&str> = vec!["0"; 22 - 3];
        let stat = format!("4321 (we) ird) {} 4200 7 8\n", before.join(" "));
        assert_eq!(
            started_ago(&stat, "100.50 380.20\n", 100),
            Some(Duration::from_millis(58_500))
        );
        assert_eq!(started_ago(&stat, "10.00 1.00", 100), None);
        assert_eq!(started_ago(&stat, "100.50 1.00", 0), None);
        assert_eq!(started_ago("4321 (x) S 1", "100.50 1.00", 100), None);
        let own = running_for(std::process::id()).expect("our own start");
        assert!(own < Duration::from_secs(3600), "{own:?}");
    }

    #[test]
    fn reads_valve_key_values() {
        let manifest =
            "\"AppState\"\n{\n\t\"appid\"\t\t\"620\"\n\t\"name\"\t\t\"Portal \\\"2\\\"\"\n}\n";
        assert_eq!(vdf_value(manifest, "name").as_deref(), Some("Portal \"2\""));
        assert_eq!(vdf_value(manifest, "appid").as_deref(), Some("620"));
        assert_eq!(vdf_value(manifest, "nope"), None);
        let folders = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"/a\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"/mnt/b\"\n\t}\n}\n";
        assert_eq!(vdf_values(folders, "path"), ["/a", "/mnt/b"]);
    }

    /// Prints the game running now (`cargo test -p harmony-desktop
    /// -- --ignored --nocapture detects`): start one in Steam first.
    #[test]
    #[ignore = "needs a Steam game running"]
    fn detects_the_running_game() {
        let found = detect().expect("a game running");
        eprintln!(
            "{} ({:?}), cover: {:?} bytes, played for {:?}",
            found.name,
            found.steam_app_id,
            found.cover.as_ref().map(|c| c.len()),
            found.started.map(|s| s.elapsed())
        );
    }
}

//! Running from an AppImage: nothing is installed, so on each start the app
//! makes sure the menu entry and the `harmony://` link handler point at the
//! AppImage file (`$APPIMAGE`, set by the AppImage runtime). Moving the file
//! is fixed on the next start. Does nothing outside an AppImage, where the
//! `.deb`/Arch package installs these files.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::APP_ICON as ICON;

const DESKTOP_ID: &str = "io.github.harmony.Harmony.desktop";
const DESKTOP_FILE: &str = include_str!("../data/io.github.harmony.Harmony.desktop");
const ICON_NAME: &str = "io.github.harmony.Harmony.svg";

pub fn integrate() {
    let Some(appimage) = std::env::var_os("APPIMAGE").map(PathBuf::from) else {
        return;
    };
    let Some(data_home) = data_home() else {
        return;
    };
    if let Err(err) = install(&appimage, &data_home) {
        tracing::warn!("could not add Harmony to the app menu: {err}");
    }
}

fn install(appimage: &Path, data_home: &Path) -> std::io::Result<()> {
    let applications = data_home.join("applications");
    let desktop_path = applications.join(DESKTOP_ID);
    let icon_dir = data_home.join("icons/hicolor/scalable/apps");
    let icon_path = icon_dir.join(ICON_NAME);
    let desktop = desktop_entry(&appimage.to_string_lossy(), &icon_path.to_string_lossy());

    let up_to_date = std::fs::read_to_string(&desktop_path).is_ok_and(|d| d == desktop)
        && std::fs::read(&icon_path).is_ok_and(|i| i == ICON);
    if up_to_date {
        return Ok(());
    }
    std::fs::create_dir_all(&applications)?;
    std::fs::create_dir_all(&icon_dir)?;
    std::fs::write(&icon_path, ICON)?;
    std::fs::write(&desktop_path, desktop)?;
    tracing::info!(path = %desktop_path.display(), "added Harmony to the app menu");

    // Best effort: the menu also picks the file up by itself, and these
    // tools may be missing.
    run(
        "update-desktop-database",
        &[&applications.to_string_lossy()],
    );
    run(
        "xdg-mime",
        &["default", DESKTOP_ID, "x-scheme-handler/harmony"],
    );
    Ok(())
}

/// The packaged `.desktop` entry, launching the AppImage instead, with the
/// icon by its path: a name goes through the icon theme, and a stale
/// `icon-theme.cache` in the user's icons (some apps leave one) hides an
/// icon added after it, so GNOME showed a generic one.
fn desktop_entry(appimage: &str, icon: &str) -> String {
    DESKTOP_FILE
        .lines()
        .map(|line| {
            if line.starts_with("Exec=") {
                format!("Exec={} %u", exec_quote(appimage))
            } else if line.starts_with("Icon=") {
                format!("Icon={icon}")
            } else {
                line.to_owned()
            }
        })
        .chain(std::iter::once("X-AppImage-Integrate=false".to_owned()))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// Quotes a path for an `Exec` key (Desktop Entry spec: quoting rules, then
/// string escaping, so a backslash ends up doubled twice).
fn exec_quote(path: &str) -> String {
    let mut quoted = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => {
                quoted.push_str("\\\\");
                quoted.push(c);
            }
            '\\' => quoted.push_str("\\\\\\\\"),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

fn data_home() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
}

fn run(program: &str, args: &[&str]) {
    let result = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Err(err) = result {
        tracing::debug!(program, "not run: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_launches_the_appimage() {
        let entry = desktop_entry(
            "/home/ana/Downloads/Harmony 1.AppImage",
            "/home/ana/.local/share/icons/hicolor/scalable/apps/io.github.harmony.Harmony.svg",
        );
        assert!(entry.contains("Exec=\"/home/ana/Downloads/Harmony 1.AppImage\" %u\n"));
        assert!(entry.contains("MimeType=x-scheme-handler/harmony;"));
        assert_eq!(entry.matches("Exec=").count(), 1);
        assert!(entry.contains(
            "Icon=/home/ana/.local/share/icons/hicolor/scalable/apps/io.github.harmony.Harmony.svg\n"
        ));
        assert_eq!(entry.matches("Icon=").count(), 1);
        assert!(entry.contains("StartupWMClass=io.github.harmony.Harmony\n"));
    }

    #[test]
    fn quotes_reserved_characters() {
        assert_eq!(exec_quote("/a/b"), "\"/a/b\"");
        assert_eq!(exec_quote("/a/$x\"y"), "\"/a/\\\\$x\\\\\"y\"");
        assert_eq!(exec_quote("/a/100%"), "\"/a/100%%\"");
    }
}

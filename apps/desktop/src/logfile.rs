//! The app's log, on the terminal (as always) and in a file kept small:
//! `$XDG_STATE_HOME/harmony/harmony.log` (`~/.local/state` by default). At
//! [`MAX_BYTES`] it becomes `harmony.log.1`, replacing the one before, so
//! the two never take more than twice that. Only the owner can read them
//! (names and room links show up in the log). In developer mode, the
//! "Registro" button shows them ([`dialog`]).

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use adw::prelude::*;
use gtk::glib;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

use crate::widgets::{paragraph, text_button};
use crate::window::{row, set_margins};

/// Size of each file; with the previous one, at most twice this on disk.
const MAX_BYTES: u64 = 2 * 1024 * 1024;
/// How much of the end the dialog shows: a text view with megabytes of
/// text gets slow.
const SHOWN_BYTES: u64 = 512 * 1024;

/// Logs to the terminal and, when the folder can be made, to the file.
pub(crate) fn init() {
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let file = path().and_then(|path| match SizedFile::open(path) {
        Ok(file) => Some(file),
        Err(err) => {
            eprintln!("Harmony: no log file ({err})");
            None
        }
    });
    let file_layer = file.map(|file| {
        tracing_subscriber::fmt::layer()
            .with_timer(LocalTime)
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .with_filter(filter())
    });
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_timer(LocalTime)
                .with_filter(filter()),
        )
        .with(file_layer)
        .init();
    tracing::info!(version = env!("CARGO_PKG_VERSION"), "Harmony started");
}

/// Times in the computer's own time zone, as the person reading the log
/// lives them.
struct LocalTime;

impl tracing_subscriber::fmt::time::FormatTime for LocalTime {
    fn format_time(&self, w: &mut tracing_subscriber::fmt::format::Writer<'_>) -> std::fmt::Result {
        let now = glib::DateTime::now_local()
            .and_then(|now| now.format("%Y-%m-%d %H:%M:%S.%f %z"))
            .map_err(|_| std::fmt::Error)?;
        // Milliseconds are enough: "…:SS.mmm +hhmm".
        let text = now.as_str();
        match (text.get(..23), text.rfind(' ')) {
            (Some(head), Some(zone)) => write!(w, "{head}{}", &text[zone..]),
            _ => write!(w, "{text}"),
        }
    }
}

/// The current log file.
pub(crate) fn path() -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))?;
    Some(dir.join("harmony").join("harmony.log"))
}

fn previous(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// Appends to the log file, moving it to `.1` when it would pass
/// [`MAX_BYTES`].
struct SizedFile {
    path: PathBuf,
    file: File,
    written: u64,
    limit: u64,
}

impl SizedFile {
    fn open(path: PathBuf) -> io::Result<Self> {
        Self::with_limit(path, MAX_BYTES)
    }

    fn with_limit(path: PathBuf, limit: u64) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let file = open_append(&path)?;
        let written = file.metadata()?.len();
        Ok(Self {
            path,
            file,
            written,
            limit,
        })
    }

    fn rotate(&mut self) -> io::Result<()> {
        std::fs::rename(&self.path, previous(&self.path))?;
        self.file = open_append(&self.path)?;
        self.written = 0;
        Ok(())
    }
}

fn open_append(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

impl Write for SizedFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written > 0 && self.written + buf.len() as u64 > self.limit {
            // Keep logging into the full file rather than lose the line.
            if let Err(err) = self.rotate() {
                eprintln!("Harmony: cannot rotate the log ({err})");
            }
        }
        let n = self.file.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// The end of the log (the previous file, then the current one), from the
/// start of a line.
fn tail(path: &Path, max: u64) -> io::Result<String> {
    let mut bytes = Vec::new();
    // Whether the text starts in the middle of a line.
    let mut cut = false;
    for file in [previous(path), path.to_owned()] {
        match File::open(&file) {
            Ok(mut file) => {
                let len = file.metadata()?.len();
                let skip = len.saturating_sub(max);
                if bytes.is_empty() && skip > 0 {
                    cut = true;
                }
                file.seek(SeekFrom::Start(skip))?;
                file.read_to_end(&mut bytes)?;
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    let start = bytes
        .len()
        .saturating_sub(usize::try_from(max).unwrap_or(usize::MAX));
    let mut text = &bytes[start..];
    if (cut || start > 0)
        && let Some(newline) = text.iter().position(|&b| b == b'\n')
    {
        text = &text[newline + 1..];
    }
    Ok(String::from_utf8_lossy(text).into_owned())
}

// ------------------------------------------------------------- dialog ----

/// "Registro": the end of the log, to read, copy or find on disk.
pub(crate) fn dialog(window: &adw::ApplicationWindow) {
    let view = gtk::TextView::builder()
        .editable(false)
        .cursor_visible(false)
        .monospace(true)
        .wrap_mode(gtk::WrapMode::WordChar)
        .build();
    set_margins(&view, 8, 8);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&view)
        .min_content_height(420)
        .vexpand(true)
        .build();
    let path = path();
    let load = {
        let view = view.clone();
        let path = path.clone();
        move || {
            let text = match &path {
                Some(path) => tail(path, SHOWN_BYTES)
                    .unwrap_or_else(|err| format!("Não deu para ler o registro: {err}")),
                None => "Sem pasta para o registro.".to_owned(),
            };
            let buffer = view.buffer();
            buffer.set_text(&text);
            // To the newest lines, once the view has its size.
            let view = view.clone();
            glib::idle_add_local_once(move || {
                let buffer = view.buffer();
                let mark = buffer.create_mark(None, &buffer.end_iter(), false);
                view.scroll_to_mark(&mark, 0.0, false, 0.0, 1.0);
                buffer.delete_mark(&mark);
            });
        }
    };
    load();

    let refresh = text_button("Atualizar", false);
    refresh.connect_clicked({
        let load = load.clone();
        move |_| load()
    });
    let copy = text_button("Copiar", true);
    copy.connect_clicked({
        let view = view.clone();
        move |button| {
            let buffer = view.buffer();
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            button.clipboard().set_text(&text);
            button.set_label("Copiado");
        }
    });
    let folder = text_button("Abrir pasta", false);
    folder.set_sensitive(path.is_some());
    folder.connect_clicked({
        let dir = path.as_ref().and_then(|p| p.parent()).map(Path::to_owned);
        move |_| {
            if let Some(dir) = &dir {
                let uri = gtk::gio::File::for_path(dir).uri();
                if let Err(err) = gtk::gio::AppInfo::launch_default_for_uri(
                    &uri,
                    None::<&gtk::gio::AppLaunchContext>,
                ) {
                    tracing::warn!("cannot open the log folder: {err}");
                }
            }
        }
    });
    let buttons = row(8);
    buttons.set_halign(gtk::Align::End);
    buttons.append(&refresh);
    buttons.append(&folder);
    buttons.append(&copy);

    let where_ = path.as_ref().map_or_else(String::new, |p| {
        format!(
            "{}\nGuarda no máximo {} MB, em dois arquivos; os mais antigos vão sendo apagados.",
            p.display(),
            2 * MAX_BYTES / (1024 * 1024)
        )
    });
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .build();
    content.append(&scroller);
    content.append(&paragraph(&where_, &["harmony-muted", "harmony-small"]));
    content.append(&buttons);
    set_margins(&content, 12, 16);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&content));
    adw::Dialog::builder()
        .title("Registro do app")
        .content_width(820)
        .content_height(620)
        .child(&toolbar)
        .build()
        .present(Some(window));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("harmony-log-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("harmony.log")
    }

    #[test]
    fn never_keeps_more_than_two_files_of_the_limit() {
        let path = scratch("rotate");
        let mut log = SizedFile::with_limit(path.clone(), 100).unwrap();
        for i in 0..50 {
            log.write_all(format!("line {i:02} ..........\n").as_bytes())
                .unwrap();
        }
        let current = std::fs::metadata(&path).unwrap().len();
        let before = std::fs::metadata(previous(&path)).unwrap().len();
        assert!(current <= 100 && before <= 100, "{current} {before}");
        let text = tail(&path, 1000).unwrap();
        assert!(text.ends_with("line 49 ..........\n"));
        assert!(text.starts_with("line "));
        let dir = path.parent().unwrap();
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 2);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_tail_starts_on_a_whole_line() {
        let path = scratch("tail");
        let mut log = SizedFile::with_limit(path.clone(), 10_000).unwrap();
        log.write_all(b"first line\nsecond line\nthird line\n")
            .unwrap();
        assert_eq!(tail(&path, 15).unwrap(), "third line\n");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn only_the_owner_reads_it() {
        use std::os::unix::fs::PermissionsExt;
        let path = scratch("mode");
        let mut log = SizedFile::with_limit(path.clone(), 100).unwrap();
        log.write_all(b"x\n").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}

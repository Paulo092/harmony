//! Desktop notifications for what happens in the room while the window is
//! not the one in use: messages, replies and reactions to us, people coming
//! in, transmissions. Clicking one brings the window back; looking at the
//! window takes them all away.
//!
//! Straight to the desktop's notification service
//! (`org.freedesktop.Notifications`, in GNOME, KDE and the others) instead
//! of `GApplication`'s: that one finds the app to open by its name on the
//! bus, and ours takes none (several windows may run at once).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use gtk::prelude::*;
use gtk::{gio, glib};
use harmony_protocol::PeerId;

use crate::{APP_ID, settings};

const SERVICE: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
/// The action of a click on the notification itself.
const CLICK: &str = "default";
/// Messages of one person shown together, the latest ones.
const LINES: usize = 3;

/// Which news become notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Level {
    #[default]
    All,
    /// Only replies and reactions to our messages.
    ToUs,
    Off,
}

impl Level {
    pub const ALL: [Self; 3] = [Self::All, Self::ToUs, Self::Off];

    pub fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::ToUs => "to-us",
            Self::Off => "off",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.id() == id)
    }

    /// In the settings menu (pt-BR).
    pub fn title(self) -> &'static str {
        match self {
            Self::All => "Tudo",
            Self::ToUs => "Só respostas a mim",
            Self::Off => "Nada",
        }
    }

    fn lets(self, topic: Topic) -> bool {
        match self {
            Self::All => true,
            Self::ToUs => matches!(topic, Topic::Reply | Topic::Reaction),
            Self::Off => false,
        }
    }
}

/// What a notification is about. There is at most one of each per person: a
/// newer one takes its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Topic {
    Message,
    /// A message that answers one of ours.
    Reply,
    Reaction,
    /// Came in, started a transmission, the room is ready…
    Room,
}

/// Who (`None`: the room itself) and what about.
type Key = (Option<PeerId>, Topic);

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Content {
    title: String,
    /// The latest [`LINES`].
    lines: Vec<String>,
    count: usize,
}

impl Content {
    /// Takes in the next news of the same person and topic: messages add
    /// up, anything else is replaced.
    fn add(&mut self, topic: Topic, title: &str, line: &str) {
        if !matches!(topic, Topic::Message | Topic::Reply) {
            *self = Self::default();
        }
        title.clone_into(&mut self.title);
        self.count += 1;
        if !line.is_empty() {
            self.lines.push(line.to_owned());
            // "Nova mensagem" once is enough.
            self.lines.dedup();
        }
        if self.lines.len() > LINES {
            self.lines.remove(0);
        }
    }

    fn summary(&self) -> String {
        match self.count {
            0 | 1 => self.title.clone(),
            n => format!("{} · {n} mensagens", self.title),
        }
    }
}

struct Note {
    /// Tells this note from a later one with the same key.
    serial: u64,
    content: Content,
    /// The service's id once shown (0: not yet).
    id: u32,
    sending: bool,
    /// Changed while it was being sent.
    stale: bool,
}

struct Bus {
    connection: gio::DBusConnection,
    /// The body is read as markup.
    markup: bool,
    _signals: Vec<gio::SignalSubscription>,
}

/// What a click does besides bringing the window back.
type Clicked = Box<dyn Fn(Topic)>;

pub(crate) struct Notifier {
    window: glib::WeakRef<gtk::Window>,
    bus: RefCell<Option<Rc<Bus>>>,
    notes: RefCell<HashMap<Key, Note>>,
    serial: Cell<u64>,
    /// Comes just before a click: lets the window take the focus (Wayland).
    token: RefCell<Option<(u32, String)>>,
    clicked: Clicked,
    active: RefCell<Option<glib::SignalHandlerId>>,
}

impl Notifier {
    pub fn new(window: &impl IsA<gtk::Window>, clicked: impl Fn(Topic) + 'static) -> Rc<Self> {
        let window = window.as_ref();
        let notifier = Rc::new(Self {
            window: window.downgrade(),
            bus: RefCell::default(),
            notes: RefCell::default(),
            serial: Cell::new(0),
            token: RefCell::default(),
            clicked: Box::new(clicked),
            active: RefCell::default(),
        });
        let weak = Rc::downgrade(&notifier);
        let handler = window.connect_is_active_notify(move |window| {
            if window.is_active()
                && let Some(notifier) = weak.upgrade()
            {
                notifier.clear();
            }
        });
        *notifier.active.borrow_mut() = Some(handler);
        notifier
    }

    /// Shows the news, unless the window is in use or the settings leave
    /// this topic out. `line` may be empty.
    pub fn tell(self: &Rc<Self>, who: Option<PeerId>, topic: Topic, title: &str, line: &str) {
        if self.window.upgrade().is_none_or(|w| w.is_active())
            || !settings::sound().notify.lets(topic)
        {
            return;
        }
        let key = (who, topic);
        let send = {
            let mut notes = self.notes.borrow_mut();
            let note = notes.entry(key).or_insert_with(|| {
                self.serial.set(self.serial.get() + 1);
                Note {
                    serial: self.serial.get(),
                    content: Content::default(),
                    id: 0,
                    sending: false,
                    stale: false,
                }
            });
            note.content.add(topic, title, line);
            note.stale = note.sending;
            !std::mem::replace(&mut note.sending, true)
        };
        if send {
            let weak = Rc::downgrade(self);
            glib::spawn_future_local(send_note(weak, key));
        }
    }

    /// Takes every notification of ours away.
    pub fn clear(&self) {
        let notes = std::mem::take(&mut *self.notes.borrow_mut());
        // One still being sent goes as soon as its id is known.
        for note in notes.into_values().filter(|note| note.id != 0) {
            self.close(note.id);
        }
    }

    /// The session is over, and maybe the app.
    pub fn finish(&self) {
        self.clear();
        if let (Some(window), Some(handler)) = (self.window.upgrade(), self.active.take()) {
            window.disconnect(handler);
        }
        if let Some(bus) = self.bus.take() {
            let _ = bus.connection.flush_sync(gio::Cancellable::NONE);
        }
    }

    fn close(&self, id: u32) {
        if let Some(bus) = self.bus.borrow().as_ref() {
            close_on(&bus.connection, id);
        }
    }

    fn signal(&self, name: &str, parameters: &glib::Variant) {
        match name {
            "ActivationToken" => {
                if let Some((id, token)) = parameters.get::<(u32, String)>() {
                    *self.token.borrow_mut() = Some((id, token));
                }
            }
            "ActionInvoked" => {
                if let Some((id, _)) = parameters.get::<(u32, String)>() {
                    self.invoked(id);
                }
            }
            "NotificationClosed" => {
                if let Some((id, _)) = parameters.get::<(u32, u32)>() {
                    self.notes.borrow_mut().retain(|_, note| {
                        if note.id == id {
                            note.id = 0;
                        }
                        note.id != 0 || note.sending
                    });
                }
            }
            _ => {}
        }
    }

    fn invoked(&self, id: u32) {
        // Every app hears about every click: is it on one of ours?
        let topic = self
            .notes
            .borrow()
            .iter()
            .find(|(_, note)| note.id == id)
            .map(|((_, topic), _)| *topic);
        let (Some(topic), Some(window)) = (topic, self.window.upgrade()) else {
            return;
        };
        if let Some((_, token)) = self.token.take().filter(|(of, _)| *of == id) {
            window.set_startup_id(&token);
        }
        window.present();
        (self.clicked)(topic);
    }

    /// The service, found the first time there is something to show.
    async fn bus(self: &Rc<Self>) -> Result<Rc<Bus>, glib::Error> {
        if let Some(bus) = self.bus.borrow().as_ref() {
            return Ok(bus.clone());
        }
        let connection = gio::bus_get_future(gio::BusType::Session).await?;
        let capabilities = call(&connection, "GetCapabilities", None).await?;
        let markup = capabilities
            .get::<(Vec<String>,)>()
            .is_some_and(|(all,)| all.iter().any(|c| c == "body-markup"));
        // Two may have come here at once; the first one stays.
        if let Some(bus) = self.bus.borrow().as_ref() {
            return Ok(bus.clone());
        }
        let signals = ["ActivationToken", "ActionInvoked", "NotificationClosed"]
            .map(|name| {
                let weak = Rc::downgrade(self);
                connection.subscribe_to_signal(
                    Some(SERVICE),
                    Some(SERVICE),
                    Some(name),
                    Some(PATH),
                    None,
                    gio::DBusSignalFlags::NONE,
                    move |signal| {
                        if let Some(notifier) = weak.upgrade() {
                            notifier.signal(signal.signal_name, signal.parameters);
                        }
                    },
                )
            })
            .into();
        let bus = Rc::new(Bus {
            connection,
            markup,
            _signals: signals,
        });
        *self.bus.borrow_mut() = Some(bus.clone());
        Ok(bus)
    }
}

/// Shows the note of `key`, again while it changes meanwhile: the service's
/// answer brings the id that the next change replaces.
async fn send_note(weak: Weak<Notifier>, key: Key) {
    loop {
        let Some(notifier) = weak.upgrade() else {
            return;
        };
        let bus = match notifier.bus().await {
            Ok(bus) => bus,
            Err(err) => {
                tracing::warn!("no desktop notifications: {err}");
                notifier.notes.borrow_mut().remove(&key);
                return;
            }
        };
        let (serial, parameters) = {
            let mut notes = notifier.notes.borrow_mut();
            let Some(note) = notes.get_mut(&key) else {
                return;
            };
            note.stale = false;
            (note.serial, parameters(note, bus.markup))
        };
        // The window may go meanwhile.
        drop(notifier);
        let shown = call(&bus.connection, "Notify", Some(&parameters)).await;
        let id = match shown {
            Ok(reply) => reply.get::<(u32,)>().map_or(0, |(id,)| id),
            Err(err) => {
                tracing::warn!("notification not shown: {err}");
                0
            }
        };
        let notifier = weak.upgrade();
        let mut notes = notifier.as_ref().map(|n| n.notes.borrow_mut());
        let note = notes
            .as_mut()
            .and_then(|notes| notes.get_mut(&key))
            .filter(|note| note.serial == serial);
        match note {
            // Taken away before it was shown.
            None => {
                if id != 0 {
                    close_on(&bus.connection, id);
                }
                return;
            }
            Some(note) => {
                note.id = id;
                if !note.stale {
                    note.sending = false;
                    return;
                }
            }
        }
    }
}

/// `Notify`'s parameters (Desktop Notifications Specification).
fn parameters(note: &Note, markup: bool) -> glib::Variant {
    let body = note.content.lines.join("\n");
    let body = if markup {
        glib::markup_escape_text(&body).to_string()
    } else {
        body
    };
    let hints = glib::VariantDict::new(None);
    hints.insert_value("desktop-entry", &APP_ID.to_variant());
    hints.insert_value("category", &"im.received".to_variant());
    // The app plays its own.
    hints.insert_value("suppress-sound", &true.to_variant());
    glib::Variant::tuple_from_iter([
        "Harmony".to_variant(),
        note.id.to_variant(),
        APP_ID.to_variant(),
        note.content.summary().to_variant(),
        body.to_variant(),
        [CLICK, "Abrir"].as_slice().to_variant(),
        hints.end(),
        // As long as the desktop wants.
        (-1i32).to_variant(),
    ])
}

fn close_on(connection: &gio::DBusConnection, id: u32) {
    connection.call(
        Some(SERVICE),
        PATH,
        SERVICE,
        "CloseNotification",
        Some(&(id,).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
        |result| {
            // Already gone is fine.
            if let Err(err) = result {
                tracing::debug!("notification not closed: {err}");
            }
        },
    );
}

async fn call(
    connection: &gio::DBusConnection,
    method: &str,
    parameters: Option<&glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    connection
        .call_future(
            Some(SERVICE),
            PATH,
            SERVICE,
            method,
            parameters,
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_choose_the_topics() {
        for level in Level::ALL {
            assert_eq!(Level::from_id(level.id()), Some(level));
        }
        assert_eq!(Level::from_id("?"), None);
        assert!(Level::All.lets(Topic::Room));
        assert!(Level::ToUs.lets(Topic::Reply) && Level::ToUs.lets(Topic::Reaction));
        assert!(!Level::ToUs.lets(Topic::Message) && !Level::ToUs.lets(Topic::Room));
        assert!(!Level::Off.lets(Topic::Reply));
    }

    #[test]
    fn messages_add_up_and_the_rest_is_replaced() {
        let mut messages = Content::default();
        messages.add(Topic::Message, "Bia", "um");
        assert_eq!(messages.summary(), "Bia");
        for line in ["dois", "três", "quatro"] {
            messages.add(Topic::Message, "Bia", line);
        }
        assert_eq!(messages.summary(), "Bia · 4 mensagens");
        assert_eq!(messages.lines, ["dois", "três", "quatro"]);

        let mut hidden = Content::default();
        hidden.add(Topic::Message, "Bia", "Nova mensagem");
        hidden.add(Topic::Message, "Bia", "Nova mensagem");
        assert_eq!(hidden.summary(), "Bia · 2 mensagens");
        assert_eq!(hidden.lines, ["Nova mensagem"]);

        let mut room = Content::default();
        room.add(Topic::Room, "Bia entrou na sala", "");
        room.add(Topic::Room, "Bia começou a transmitir", "");
        assert_eq!(room.summary(), "Bia começou a transmitir");
        assert!(room.lines.is_empty());
    }

    #[test]
    fn parameters_have_the_type_of_the_specification() {
        let mut content = Content::default();
        content.add(Topic::Message, "Bia", "a < b & <b>c</b>");
        let note = Note {
            serial: 1,
            content,
            id: 7,
            sending: true,
            stale: false,
        };
        let sent = parameters(&note, true);
        assert_eq!(sent.type_().as_str(), "(susssasa{sv}i)");
        assert_eq!(
            sent.child_value(4).str(),
            Some("a &lt; b &amp; &lt;b&gt;c&lt;/b&gt;")
        );
        assert_eq!(
            parameters(&note, false).child_value(4).str(),
            Some("a < b & <b>c</b>")
        );
    }
}

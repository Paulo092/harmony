//! Our profile (picture, banner, colour, a few words), kept in
//! `$XDG_CONFIG_HOME/harmony/profile/` and sent to the room by the session
//! (`harmony_media::profile`), and the dialog that edits it.
//!
//! Still pictures are cut to shape and made small here (the avatar square,
//! 512 px; the banner 5:2, 1200 px wide); an animated GIF goes as it is, so
//! it must already fit (`harmony_protocol::check_profile_image`).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::gdk_pixbuf::{InterpType, Pixbuf};
use gtk::{gio, glib};
use harmony_media::profile::Profile;
use harmony_protocol::{
    Card, Holo, ImageFormat, MAX_ANIMATION_FRAMES, MAX_BIO_CHARS, MAX_CARD_NUMBER,
    ProfileImageError, ProfilePart, check_profile_image, clean_bio, gif_frames, image_info,
    valid_card_id,
};

use crate::card::HoloCard;
use crate::faces::{self, Who};
use crate::widgets::{DEFAULT_ACCENT, from_rgba, label, parse_color, rgba};

const GROUP: &str = "profile";
/// Changes are kept and sent this long after the last one (typing).
const COMMIT_DELAY: Duration = Duration::from_millis(600);
/// Largest file read when choosing a picture.
const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;

type Watcher = Box<dyn Fn(&Profile) -> bool>;

thread_local! {
    static PROFILE: RefCell<Option<Profile>> = const { RefCell::new(None) };
    static WATCHERS: RefCell<Vec<Watcher>> = const { RefCell::new(Vec::new()) };
    static COMMIT: RefCell<Option<glib::SourceId>> = const { RefCell::new(None) };
}

/// Our profile (read from disk the first time).
pub(crate) fn current() -> Profile {
    let (profile, first) = PROFILE.with_borrow_mut(|p| match p {
        Some(profile) => (profile.clone(), false),
        None => {
            let profile = load();
            *p = Some(profile.clone());
            (profile, true)
        }
    });
    if first {
        faces::follow_settings();
        faces::set_profile(Who::Me, &profile);
    }
    profile
}

/// Shows `new` here at once; keeps it and tells the watchers (the room)
/// a moment after the last change.
fn set(new: Profile) {
    if current() == new {
        return;
    }
    faces::set_profile(Who::Me, &new);
    PROFILE.with_borrow_mut(|p| *p = Some(new));
    COMMIT.with_borrow_mut(|pending| {
        if let Some(id) = pending.take() {
            id.remove();
        }
        *pending = Some(glib::timeout_add_local_once(COMMIT_DELAY, || {
            COMMIT.with_borrow_mut(|pending| pending.take());
            commit();
        }));
    });
}

fn commit() {
    let profile = current();
    if let Err(err) = save(&profile) {
        tracing::warn!("cannot keep the profile: {err}");
    }
    let watchers = WATCHERS.with_borrow_mut(std::mem::take);
    let kept: Vec<Watcher> = watchers.into_iter().filter(|w| w(&profile)).collect();
    WATCHERS.with_borrow_mut(|w| {
        let added = std::mem::take(w);
        *w = kept;
        w.extend(added);
    });
}

/// Calls `watcher` with every change, kept, until it returns `false`.
pub(crate) fn watch(watcher: impl Fn(&Profile) -> bool + 'static) {
    WATCHERS.with_borrow_mut(|w| w.push(Box::new(watcher)));
}

// ---------------------------------------------------------------- disk ----

fn dir() -> Option<PathBuf> {
    let dir = glib::user_config_dir();
    (!dir.as_os_str().is_empty()).then(|| dir.join("harmony").join("profile"))
}

fn file_name(part: ProfilePart) -> &'static str {
    match part {
        ProfilePart::Avatar => "avatar",
        ProfilePart::Banner => "banner",
    }
}

/// A new card id: 128 random bits as lowercase hex.
fn new_card_id() -> String {
    glib::uuid_string_random().replace('-', "")
}

/// Our card as saved; a new id the first time.
fn load_card(keys: &glib::KeyFile) -> Card {
    Card {
        id: keys
            .string(GROUP, "card-id")
            .ok()
            .map(|id| id.to_string())
            .filter(|id| valid_card_id(id))
            .unwrap_or_else(new_card_id),
        number: keys
            .integer(GROUP, "card-number")
            .ok()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| *n <= MAX_CARD_NUMBER),
        holo: keys
            .string(GROUP, "card-holo")
            .map(|h| Holo::from_name(&h))
            .unwrap_or_default(),
        keep: keys.boolean(GROUP, "card-keep").unwrap_or(true),
    }
}

fn load() -> Profile {
    let mut profile = Profile {
        card: Some(load_card(&glib::KeyFile::new())),
        ..Profile::default()
    };
    let Some(dir) = dir() else {
        return profile;
    };
    let keys = glib::KeyFile::new();
    let loaded = keys
        .load_from_file(dir.join("profile.ini"), glib::KeyFileFlags::NONE)
        .is_ok();
    let card = load_card(&keys);
    let new_id =
        keys.string(GROUP, "card-id").map(|id| id.to_string()).ok() != Some(card.id.clone());
    profile.card = Some(card);
    if loaded {
        profile.bio = keys
            .string(GROUP, "bio")
            .map(|b| clean_bio(&b))
            .unwrap_or_default();
        profile.color = keys
            .string(GROUP, "color")
            .ok()
            .and_then(|c| parse_color(&c));
    }
    let read = |part: ProfilePart| {
        let data = std::fs::read(dir.join(file_name(part))).ok()?;
        match check_profile_image(part, &data) {
            Ok(_) => Some(glib::Bytes::from_owned(data)),
            Err(err) => {
                tracing::warn!(?part, "saved profile picture ignored: {err}");
                None
            }
        }
    };
    profile.avatar = read(ProfilePart::Avatar);
    profile.banner = read(ProfilePart::Banner);
    // The id is made once: kept at once, so it stays the same.
    if new_id && let Err(err) = save(&profile) {
        tracing::warn!("cannot keep the card's id: {err}");
    }
    profile
}

fn save(profile: &Profile) -> Result<(), String> {
    let Some(dir) = dir() else {
        return Ok(());
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let keys = glib::KeyFile::new();
    keys.set_string(GROUP, "bio", &profile.bio);
    if let Some(color) = profile.color {
        keys.set_string(GROUP, "color", &format!("#{color:06x}"));
    }
    if let Some(card) = &profile.card {
        keys.set_string(GROUP, "card-id", &card.id);
        if let Some(number) = card.number {
            keys.set_integer(GROUP, "card-number", i32::from(number));
        }
        keys.set_string(GROUP, "card-holo", card.holo.as_str());
        keys.set_boolean(GROUP, "card-keep", card.keep);
    }
    keys.save_to_file(dir.join("profile.ini"))
        .map_err(|e| e.to_string())?;
    for (part, data) in [
        (ProfilePart::Avatar, &profile.avatar),
        (ProfilePart::Banner, &profile.banner),
    ] {
        let path = dir.join(file_name(part));
        match data {
            Some(data) => glib::file_set_contents(&path, data).map_err(|e| e.to_string())?,
            None => match std::fs::remove_file(&path) {
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                    return Err(err.to_string());
                }
                _ => {}
            },
        }
    }
    Ok(())
}

// ------------------------------------------------------------ pictures ----

/// The size a still picture is made: square avatar, 5:2 banner.
fn target(part: ProfilePart) -> (i32, i32) {
    match part {
        ProfilePart::Avatar => (512, 512),
        ProfilePart::Banner => (1200, 480),
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{} MB", bytes / (1024 * 1024))
}

/// A picture the user chose, made fit for `part` (see the module docs);
/// the error is for the user (pt-BR).
fn prepare(part: ProfilePart, bytes: &[u8]) -> Result<Vec<u8>, String> {
    const NOT_A_PICTURE: &str = "Escolha uma imagem PNG, JPEG, GIF ou WebP.";
    let info = image_info(bytes)
        .filter(|i| i.fits())
        .ok_or(NOT_A_PICTURE)?;
    if info.format == ImageFormat::Gif && gif_frames(bytes).unwrap_or(0) > 1 {
        let (w, h) = part.max_size();
        return match check_profile_image(part, bytes) {
            Ok(_) => Ok(bytes.to_vec()),
            Err(ProfileImageError::TooLarge(max)) => Err(format!(
                "GIF animado grande demais: aqui vai até {}.",
                megabytes(max)
            )),
            Err(ProfileImageError::TooBig(..)) => Err(format!(
                "GIF animado grande demais: aqui vai até {w}×{h} pixels."
            )),
            Err(ProfileImageError::TooLong) => Err(format!(
                "GIF animado com quadros demais: aqui vai até {MAX_ANIMATION_FRAMES}."
            )),
            Err(ProfileImageError::NotAPicture) => Err("Este GIF está com defeito.".into()),
        };
    }
    let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(bytes));
    let pixbuf =
        Pixbuf::from_stream(&stream, None::<&gio::Cancellable>).map_err(|_| NOT_A_PICTURE)?;
    let pixbuf = pixbuf.apply_embedded_orientation().unwrap_or(pixbuf);
    let (tw, th) = target(part);
    let (w, h) = (pixbuf.width(), pixbuf.height());
    // The middle of the picture, in the target's shape.
    let (cw, ch) = if w * th > h * tw {
        ((h * tw / th).max(1), h)
    } else {
        (w, (w * th / tw).max(1))
    };
    let cropped = pixbuf.new_subpixbuf((w - cw) / 2, (h - ch) / 2, cw, ch);
    // Never made larger.
    let mut scaled = if cw > tw {
        cropped
            .scale_simple(tw, th, InterpType::Hyper)
            .ok_or(NOT_A_PICTURE)?
    } else {
        cropped
    };
    let max = usize::try_from(part.max_bytes()).unwrap_or(usize::MAX);
    let too_big = || {
        format!(
            "Não deu para deixar a imagem com menos de {}.",
            megabytes(part.max_bytes())
        )
    };
    let encoded = if scaled.has_alpha() {
        // PNG keeps the transparency; smaller until it fits.
        let mut png = Vec::new();
        for _ in 0..4 {
            png = scaled.save_to_bufferv("png", &[]).map_err(|_| too_big())?;
            if png.len() <= max {
                break;
            }
            scaled = scaled
                .scale_simple(
                    scaled.width() * 3 / 4,
                    scaled.height() * 3 / 4,
                    InterpType::Hyper,
                )
                .ok_or_else(too_big)?;
        }
        png
    } else {
        let mut jpeg = Vec::new();
        for quality in ["90", "80", "65"] {
            jpeg = scaled
                .save_to_bufferv("jpeg", &[("quality", quality)])
                .map_err(|_| too_big())?;
            if jpeg.len() <= max {
                break;
            }
        }
        jpeg
    };
    check_profile_image(part, &encoded).map_err(|_| too_big())?;
    Ok(encoded)
}

// -------------------------------------------------------------- editor ----

/// Asks for a picture file and puts it in our profile as `part`.
fn choose_picture(window: &adw::Dialog, part: ProfilePart, toasts: &adw::ToastOverlay) {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Imagens"));
    for mime in ["image/png", "image/jpeg", "image/gif", "image/webp"] {
        filter.add_mime_type(mime);
    }
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title(match part {
            ProfilePart::Avatar => "Escolher a foto",
            ProfilePart::Banner => "Escolher o fundo",
        })
        .modal(true)
        .filters(&filters)
        .default_filter(&filter)
        .build();
    let parent = window.root().and_downcast::<gtk::Window>();
    let toasts = toasts.clone();
    glib::spawn_future_local(async move {
        let Ok(file) = dialog.open_future(parent.as_ref()).await else {
            return;
        };
        let size = file
            .query_info_future(
                gio::FILE_ATTRIBUTE_STANDARD_SIZE,
                gio::FileQueryInfoFlags::NONE,
                glib::Priority::DEFAULT,
            )
            .await
            .map(|info| u64::try_from(info.size()).unwrap_or(0))
            .unwrap_or(0);
        if size > MAX_SOURCE_BYTES {
            toasts.add_toast(adw::Toast::new("Imagem grande demais."));
            return;
        }
        let bytes = match file.load_bytes_future().await {
            Ok((bytes, _)) => bytes,
            Err(err) => {
                tracing::warn!("cannot read the picture: {err}");
                toasts.add_toast(adw::Toast::new("Não deu para abrir a imagem."));
                return;
            }
        };
        let prepared = gio::spawn_blocking(move || prepare(part, &bytes)).await;
        match prepared {
            Ok(Ok(data)) => {
                let mut profile = current();
                let data = Some(glib::Bytes::from_owned(data));
                match part {
                    ProfilePart::Avatar => profile.avatar = data,
                    ProfilePart::Banner => profile.banner = data,
                }
                set(profile);
            }
            Ok(Err(reason)) => {
                toasts.add_toast(adw::Toast::builder().title(reason).timeout(6).build());
            }
            Err(_) => tracing::warn!("picture preparation panicked"),
        }
    });
}

fn picture_row(
    dialog: &adw::Dialog,
    toasts: &adw::ToastOverlay,
    part: ProfilePart,
    title: &str,
    subtitle: &str,
) -> (adw::ActionRow, gtk::Button) {
    let choose = gtk::Button::builder()
        .label("Escolher…")
        .valign(gtk::Align::Center)
        .build();
    let remove = gtk::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text("Tirar")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    choose.connect_clicked({
        let dialog = dialog.clone();
        let toasts = toasts.clone();
        move |_| choose_picture(&dialog, part, &toasts)
    });
    remove.connect_clicked(move |_| {
        let mut profile = current();
        match part {
            ProfilePart::Avatar => profile.avatar = None,
            ProfilePart::Banner => profile.banner = None,
        }
        set(profile);
    });
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .build();
    row.add_suffix(&choose);
    row.add_suffix(&remove);
    (row, remove)
}

/// Our card's number, pattern and permission, applied to `current()`.
fn change_card(change: impl FnOnce(&mut Card)) {
    let mut profile = current();
    if let Some(card) = profile.card.as_mut() {
        change(card);
        set(profile);
    }
}

/// The "Cartão" group of the editor.
fn card_settings(profile: &Profile) -> adw::PreferencesGroup {
    let card = profile.card.clone();
    let number = card.as_ref().and_then(|c| c.number);
    let spin = adw::SpinRow::with_range(0.0, f64::from(MAX_CARD_NUMBER), 1.0);
    spin.set_title("Número");
    spin.set_value(f64::from(number.unwrap_or(0)));
    let with_number = adw::ExpanderRow::builder()
        .title("Número no cartão")
        .subtitle("De 0 a 999, como um número de camisa")
        .show_enable_switch(true)
        .enable_expansion(number.is_some())
        .build();
    with_number.add_row(&spin);
    let apply_number = {
        let (spin, with_number) = (spin.clone(), with_number.clone());
        move || {
            let number = with_number
                .enables_expansion()
                .then(|| u16::try_from(spin.value() as i64).unwrap_or(0));
            change_card(|card| card.number = number);
        }
    };
    spin.connect_value_notify({
        let apply = apply_number.clone();
        move |_| apply()
    });
    with_number.connect_enable_expansion_notify(move |_| apply_number());

    let names: Vec<&str> = Holo::ALL
        .iter()
        .map(|h| crate::card::holo_name(*h))
        .collect();
    let holo = adw::ComboRow::builder()
        .title("Holográfico")
        .subtitle("O brilho que aparece quando inclinam o cartão")
        .model(&gtk::StringList::new(&names))
        .build();
    let chosen = card.as_ref().map(|c| c.holo).unwrap_or_default();
    if let Some(i) = Holo::ALL.iter().position(|h| *h == chosen) {
        holo.set_selected(u32::try_from(i).unwrap_or(0));
    }
    holo.connect_selected_notify(|row| {
        if let Some(holo) = Holo::ALL.get(row.selected() as usize) {
            change_card(|card| card.holo = *holo);
        }
    });

    let keep = adw::SwitchRow::builder()
        .title("Deixar que guardem meu cartão")
        .subtitle(
            "Quem estiver numa sala com você guarda seu cartão na coleção. \
             Desligado, o app dos outros não guarda e apaga o que tinha \
             (é um pedido: um app modificado poderia ignorar).",
        )
        .active(card.as_ref().is_none_or(|c| c.keep))
        .build();
    keep.connect_active_notify(|row| {
        let keep = row.is_active();
        change_card(|card| card.keep = keep);
    });

    let group = adw::PreferencesGroup::builder()
        .title("Cartão")
        .description("Passe o mouse sobre o cartão para ver o brilho. Na sala, quem abre o seu perfil vê o botão “Ver cartão”.")
        .build();
    group.add(&with_number);
    group.add(&holo);
    group.add(&keep);
    group
}

/// The dialog that edits our profile; changes apply as they are made.
pub(crate) fn editor(parent: &impl IsA<gtk::Widget>) {
    let profile = current();
    let dialog = adw::Dialog::builder()
        .title("Seu perfil")
        .content_width(460)
        .content_height(720)
        .build();
    let toasts = adw::ToastOverlay::new();

    let preview = gtk::Box::builder()
        .halign(gtk::Align::Center)
        .css_classes(["harmony-profile-preview"])
        .build();
    preview.append(&faces::card(Who::Me, false));
    let card_preview = HoloCard::new(faces::look(Who::Me).unwrap_or_default(), 0.85);
    card_preview.set_halign(gtk::Align::Center);

    let (avatar_row, avatar_remove) = picture_row(
        &dialog,
        &toasts,
        ProfilePart::Avatar,
        "Foto",
        &format!(
            "PNG, JPEG ou WebP; GIF animado até {}",
            megabytes(ProfilePart::Avatar.max_bytes())
        ),
    );
    let (banner_row, banner_remove) = picture_row(
        &dialog,
        &toasts,
        ProfilePart::Banner,
        "Fundo",
        &format!(
            "Imagem larga; GIF animado até {}",
            megabytes(ProfilePart::Banner.max_bytes())
        ),
    );
    let pictures = adw::PreferencesGroup::builder().title("Imagens").build();
    pictures.add(&avatar_row);
    pictures.add(&banner_row);

    let color_button = gtk::ColorDialogButton::builder()
        .dialog(&gtk::ColorDialog::builder().with_alpha(false).build())
        .rgba(&rgba(profile.color.unwrap_or(DEFAULT_ACCENT)))
        .valign(gtk::Align::Center)
        .build();
    let no_color = gtk::Button::builder()
        .icon_name("edit-clear-symbolic")
        .tooltip_text("Sem cor")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    color_button.connect_rgba_notify(|button| {
        let mut profile = current();
        profile.color = Some(from_rgba(&button.rgba()));
        set(profile);
    });
    no_color.connect_clicked(|_| {
        let mut profile = current();
        profile.color = None;
        set(profile);
    });
    let color_row = adw::ActionRow::builder()
        .title("Sua cor")
        .subtitle("No cartão, no seu nome no chat e no contorno quando você fala")
        .build();
    color_row.add_suffix(&color_button);
    color_row.add_suffix(&no_color);
    let colors = adw::PreferencesGroup::builder().title("Cor").build();
    colors.add(&color_row);

    let card_group = card_settings(&profile);

    let bio = gtk::TextView::builder()
        .wrap_mode(gtk::WrapMode::WordChar)
        .accepts_tab(false)
        .height_request(84)
        .css_classes(["harmony-bio-field"])
        .build();
    bio.buffer().set_text(&profile.bio);
    let count = label("", &["harmony-muted", "harmony-small"]);
    count.set_halign(gtk::Align::End);
    let show_count = {
        let count = count.clone();
        move |n: usize| count.set_label(&format!("{n}/{MAX_BIO_CHARS}"))
    };
    show_count(profile.bio.chars().count());
    bio.buffer().connect_changed(move |buffer| {
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
        let chars = text.chars().count();
        if chars > MAX_BIO_CHARS {
            // Cut what goes past the limit (typed or pasted).
            let mut end = buffer.start_iter();
            end.forward_chars(i32::try_from(MAX_BIO_CHARS).unwrap_or(i32::MAX));
            let mut last = buffer.end_iter();
            buffer.delete(&mut end, &mut last);
            return;
        }
        show_count(chars);
        let mut profile = current();
        profile.bio = clean_bio(&text);
        set(profile);
    });
    let bio_box = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .css_classes(["harmony-bio-box"])
        .build();
    bio_box.append(&bio);
    bio_box.append(&count);
    let about = adw::PreferencesGroup::builder()
        .title("Sobre você")
        .description("O nome você muda na tela inicial.")
        .build();
    about.add(&bio_box);

    // Two tabs: the profile, as everyone sees it in the room, and the
    // card, shown large from it.
    let page = adw::PreferencesPage::new();
    let top = adw::PreferencesGroup::new();
    top.add(&preview);
    page.add(&top);
    page.add(&pictures);
    page.add(&colors);
    page.add(&about);
    let card_page = adw::PreferencesPage::new();
    let card_top = adw::PreferencesGroup::new();
    card_top.add(&card_preview);
    card_page.add(&card_top);
    card_page.add(&card_group);
    let stack = adw::ViewStack::new();
    stack.add_titled_with_icon(&page, Some("profile"), "Perfil", "avatar-default-symbolic");
    stack.add_titled_with_icon(&card_page, Some("card"), "Cartão", "starred-symbolic");
    toasts.set_child(Some(&stack));
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(
        &adw::ViewSwitcher::builder()
            .stack(&stack)
            .policy(adw::ViewSwitcherPolicy::Wide)
            .build(),
    ));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&header);
    view.set_content(Some(&toasts));
    dialog.set_child(Some(&view));

    // The preview and the buttons follow the changes (and the pictures as
    // they are decoded) while the dialog is open.
    let shown = Rc::new(Cell::new(None));
    let refresh = {
        let preview = preview.clone();
        let dialog = dialog.downgrade();
        move || {
            if dialog.upgrade().is_none() {
                return false;
            }
            let generation = faces::generation(Who::Me);
            if shown.replace(Some(generation)) == Some(generation) {
                return true;
            }
            let now = current();
            avatar_remove.set_sensitive(now.avatar.is_some());
            banner_remove.set_sensitive(now.banner.is_some());
            no_color.set_sensitive(now.color.is_some());
            while let Some(child) = preview.first_child() {
                preview.remove(&child);
            }
            preview.append(&faces::card(Who::Me, false));
            if let Some(look) = faces::look(Who::Me) {
                card_preview.set_look(look);
            }
            true
        }
    };
    // Pictures are decoded in the background: look again a moment later.
    let tick = glib::timeout_add_local(Duration::from_millis(250), {
        let refresh = refresh.clone();
        move || glib::ControlFlow::from(refresh())
    });
    let tick = RefCell::new(Some(tick));
    dialog.connect_closed(move |_| {
        if let Some(tick) = tick.borrow_mut().take() {
            tick.remove();
        }
        // Kept and sent now, not a moment later.
        let pending = COMMIT.with_borrow_mut(Option::take);
        if let Some(id) = pending {
            id.remove();
            commit();
        }
    });
    refresh();
    dialog.present(Some(parent));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(w: i32, h: i32, alpha: bool) -> Vec<u8> {
        let pixbuf = Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, alpha, 8, w, h).unwrap();
        pixbuf.fill(0x3366_99ff);
        pixbuf.save_to_bufferv("png", &[]).unwrap()
    }

    #[test]
    fn still_pictures_are_cut_to_shape() {
        let avatar = prepare(ProfilePart::Avatar, &picture(1600, 900, false)).unwrap();
        let info = image_info(&avatar).unwrap();
        assert_eq!(
            (info.format, info.width, info.height),
            (ImageFormat::Jpeg, 512, 512)
        );
        let banner = prepare(ProfilePart::Banner, &picture(800, 800, true)).unwrap();
        let info = image_info(&banner).unwrap();
        // Not made larger: 800 wide, 5:2.
        assert_eq!(
            (info.format, info.width, info.height),
            (ImageFormat::Png, 800, 320)
        );
    }

    #[test]
    fn refuses_what_is_not_a_picture() {
        assert!(prepare(ProfilePart::Avatar, b"%PDF-1.7").is_err());
    }
}

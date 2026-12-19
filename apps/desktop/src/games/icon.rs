//! Each game's picture in the list.

use std::cell::Cell;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{glib, graphene};

use super::Game;
use super::badge::{plain_ship, sectors};

mod imp {
    use super::*;

    pub struct GameIcon {
        pub game: Cell<Game>,
        pub size: Cell<i32>,
    }

    impl Default for GameIcon {
        fn default() -> Self {
            Self {
                game: Cell::new(Game::Echo),
                size: Cell::new(56),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for GameIcon {
        const NAME: &'static str = "HarmonyGameIcon";
        type Type = super::GameIcon;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for GameIcon {}

    impl WidgetImpl for GameIcon {
        fn measure(&self, _: gtk::Orientation, _for_size: i32) -> (i32, i32, i32, i32) {
            (self.size.get(), self.size.get(), -1, -1)
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let side = self.obj().width().min(self.obj().height()) as f32;
            snapshot.save();
            match self.game.get() {
                Game::Echo => {
                    // The badges' piece: 110 wide, around (120, 120).
                    snapshot.scale(side / 116.0, side / 116.0);
                    snapshot.translate(&graphene::Point::new(-62.0, -62.0));
                    sectors(snapshot, 4, 0x14213d, 0xffe066);
                }
                Game::Flare => {
                    snapshot.scale(side / 80.0, side / 80.0);
                    snapshot.translate(&graphene::Point::new(40.0, 34.0));
                    plain_ship(snapshot, 0xff7a1a);
                }
            }
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct GameIcon(ObjectSubclass<imp::GameIcon>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl GameIcon {
    pub fn new(game: Game, size: i32) -> Self {
        // Only for the eye: the game's name is right beside it.
        let icon: Self = glib::Object::builder()
            .property("accessible-role", gtk::AccessibleRole::Presentation)
            .build();
        icon.imp().game.set(game);
        icon.imp().size.set(size);
        icon.set_valign(gtk::Align::Center);
        icon
    }
}

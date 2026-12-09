//! Interface sounds, built into the binary (`data/sounds/`). The folder also
//! holds sounds for features that do not exist yet (mentions, join
//! requests, saved clips, transmission sound on/off); they get a variant
//! here when those arrive.

/// Something worth hearing in the room.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Sound {
    /// We are in the room.
    YouJoined,
    /// Back in the room after the connection dropped.
    Reconnected,
    /// Our connection to the room dropped; reconnecting.
    ConnectionLost,
    PeerJoined,
    PeerLeft,
    Message,
    MicOn,
    MicOff,
    ShareStarted,
    ShareEnded,
}

impl Sound {
    fn wav(self) -> &'static [u8] {
        match self {
            Self::YouJoined => include_bytes!("../data/sounds/you_joined.wav"),
            Self::Reconnected => include_bytes!("../data/sounds/reconnected.wav"),
            Self::ConnectionLost => include_bytes!("../data/sounds/connection_lost.wav"),
            Self::PeerJoined => include_bytes!("../data/sounds/peer_joined.wav"),
            Self::PeerLeft => include_bytes!("../data/sounds/peer_left.wav"),
            Self::Message => include_bytes!("../data/sounds/message.wav"),
            Self::MicOn => include_bytes!("../data/sounds/mic_on.wav"),
            Self::MicOff => include_bytes!("../data/sounds/mic_off.wav"),
            Self::ShareStarted => include_bytes!("../data/sounds/share_started.wav"),
            Self::ShareEnded => include_bytes!("../data/sounds/share_ended.wav"),
        }
    }
}

/// Plays `sound`; a failure (no `wavparse`, no PipeWire) only logs.
pub(crate) fn play(sound: Sound) {
    if let Err(err) = harmony_media::sound::play(sound.wav()) {
        tracing::warn!(?sound, "cannot play an interface sound: {err}");
    }
}

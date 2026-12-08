//! Screen capture sources: the xdg-desktop-portal ScreenCast (Wayland, and X11
//! when available) and a plain X11 fallback.
//!
//! This crate only obtains the capture handles; `harmony-media` turns them
//! into GStreamer sources (`pipewiresrc fd=… path=…` or `ximagesrc`).

use std::env;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};

use ashpd::desktop::screencast::{
    CursorMode, Screencast, SelectSourcesOptions, SourceType, StartCastOptions,
};
use ashpd::desktop::{PersistMode, Session};

#[derive(Debug, thiserror::Error)]
pub enum CaptureError {
    #[error("ScreenCast portal failed: {0}")]
    Portal(#[from] ashpd::Error),
    #[error("the portal returned no streams")]
    NoStreams,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    Wayland,
    X11,
    Unknown,
}

impl SessionKind {
    /// Reads `XDG_SESSION_TYPE`.
    pub fn detect() -> Self {
        match env::var("XDG_SESSION_TYPE").as_deref() {
            Ok("wayland") => Self::Wayland,
            Ok("x11") => Self::X11,
            _ => Self::Unknown,
        }
    }
}

/// A running ScreenCast portal session. Dropping it ends the capture.
pub struct PortalCapture {
    fd: OwnedFd,
    node_id: u32,
    size: Option<(i32, i32)>,
    restore_token: Option<String>,
    _session: Session<Screencast>,
    _proxy: Screencast,
}

impl PortalCapture {
    /// Asks the user to pick a monitor or window (cursor embedded in the
    /// frames). A `restore_token` from a previous session skips the dialog
    /// when the portal still honours it.
    pub async fn start(restore_token: Option<&str>) -> Result<Self, CaptureError> {
        let proxy = Screencast::new().await?;
        let session = proxy.create_session(Default::default()).await?;
        proxy
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(CursorMode::Embedded)
                    .set_sources(SourceType::Monitor | SourceType::Window)
                    .set_multiple(false)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(restore_token),
            )
            .await?
            .response()?;
        let streams = proxy
            .start(&session, None, StartCastOptions::default())
            .await?
            .response()?;
        let stream = streams.streams().first().ok_or(CaptureError::NoStreams)?;
        let node_id = stream.pipe_wire_node_id();
        let size = stream.size();
        let restore_token = streams.restore_token().map(String::from);
        let fd = proxy
            .open_pipe_wire_remote(&session, Default::default())
            .await?;
        tracing::info!(node_id, ?size, "portal screencast started");
        Ok(Self {
            fd,
            node_id,
            size,
            restore_token,
            _session: session,
            _proxy: proxy,
        })
    }

    /// PipeWire remote fd for `pipewiresrc fd=`. Valid while `self` lives.
    pub fn fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Node id for `pipewiresrc path=`.
    pub fn node_id(&self) -> u32 {
        self.node_id
    }

    pub fn size(&self) -> Option<(i32, i32)> {
        self.size
    }

    /// Token to store and pass to the next [`PortalCapture::start`].
    pub fn restore_token(&self) -> Option<&str> {
        self.restore_token.as_deref()
    }
}

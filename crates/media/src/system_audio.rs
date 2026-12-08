//! System audio for the host: the `audio-patchbay` virtual source when
//! PipeWire allows it, else the default sink's monitor (which also carries
//! Harmony's own sound, so the user is warned).

use harmony_audio_patchbay::{NODE_NAME, Patchbay, Rules};

use crate::sender::AudioSource;

/// Keep it alive for the whole transmission: dropping it removes the
/// virtual source and its links.
pub struct SystemAudio {
    pub source: AudioSource,
    patchbay: Option<Patchbay>,
}

impl SystemAudio {
    /// Blocks up to a few seconds while PipeWire creates the virtual source;
    /// call it off the async runtime's worker threads (`spawn_blocking`).
    pub fn capture(rules: Rules) -> Self {
        match Patchbay::share(rules) {
            Ok(patchbay) => Self {
                source: AudioSource::Node {
                    target: NODE_NAME.into(),
                },
                patchbay: Some(patchbay),
            },
            Err(err) => {
                tracing::warn!(
                    "audio patchbay unavailable ({err}); capturing everything on the speakers, \
                     Harmony's own sound included"
                );
                Self {
                    source: AudioSource::SinkMonitor,
                    patchbay: None,
                }
            }
        }
    }

    /// Whether only the chosen apps (and never Harmony) are captured.
    pub fn is_filtered(&self) -> bool {
        self.patchbay.is_some()
    }

    /// Changes which apps are captured, mid-transmission.
    pub fn set_rules(&self, rules: Rules) {
        if let Some(patchbay) = &self.patchbay {
            patchbay.set_rules(rules);
        }
    }
}

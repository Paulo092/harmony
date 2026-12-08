//! Which playback streams go into the transmission, modelled on venmic's
//! `/link` endpoint:
//!
//! ```json
//! { "include": [{ "application.process.binary": "firefox" }],
//!   "exclude": [{ "application.process.id": "1234" }] }
//! ```
//!
//! A rule matches a node when every one of its properties is equal. With no
//! `include` rules every stream matches ("todo o sistema"). TelaP2P's own
//! streams are always excluded, whatever the rules say.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Property set by TelaP2P on every stream it plays (transmission audio,
/// voices). Streams carrying it never go back into a transmission, even
/// from another TelaP2P process on the same machine.
pub const OWN_STREAM_KEY: &str = "telap2p.stream";

pub type Rule = BTreeMap<String, String>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    #[serde(default)]
    pub include: Vec<Rule>,
    #[serde(default)]
    pub exclude: Vec<Rule>,
}

impl Rules {
    /// Every app except TelaP2P.
    pub fn everything() -> Self {
        Self::default()
    }

    /// Only the given apps; none at all when `apps` is empty.
    pub fn only(apps: &[AppKey]) -> Self {
        if apps.is_empty() {
            return Self::nothing();
        }
        Self {
            include: apps.iter().map(AppKey::rule).collect(),
            exclude: Vec::new(),
        }
    }

    /// No app: the transmission carries silence (audio muted, track kept).
    pub fn nothing() -> Self {
        Self {
            include: Vec::new(),
            // A rule with no properties matches every stream.
            exclude: vec![Rule::new()],
        }
    }

    /// Whether a playback stream with these properties goes into the
    /// transmission.
    pub fn accepts<'a>(&self, props: impl Fn(&str) -> Option<&'a str>) -> bool {
        if is_own(&props) {
            return false;
        }
        let matches = |rule: &Rule| rule.iter().all(|(k, v)| props(k) == Some(v.as_str()));
        if self.exclude.iter().any(matches) {
            return false;
        }
        self.include.is_empty() || self.include.iter().any(matches)
    }
}

fn is_own<'a>(props: &impl Fn(&str) -> Option<&'a str>) -> bool {
    props(OWN_STREAM_KEY).is_some()
        || props("application.process.id") == Some(std::process::id().to_string().as_str())
}

/// How an app is recognised: by its Flatpak id, its binary or, failing both,
/// the name it gives PipeWire.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AppKey {
    Flatpak(String),
    Binary(String),
    Name(String),
}

impl AppKey {
    pub fn from_props<'a>(props: impl Fn(&str) -> Option<&'a str>) -> Option<Self> {
        let get = |k| props(k).map(str::trim).filter(|v| !v.is_empty());
        get("pipewire.access.portal.app_id")
            .map(|v| Self::Flatpak(v.to_owned()))
            .or_else(|| get("application.process.binary").map(|v| Self::Binary(v.to_owned())))
            .or_else(|| get("application.name").map(|v| Self::Name(v.to_owned())))
    }

    pub fn rule(&self) -> Rule {
        let (key, value) = match self {
            Self::Flatpak(id) => ("pipewire.access.portal.app_id", id),
            Self::Binary(bin) => ("application.process.binary", bin),
            Self::Name(name) => ("application.name", name),
        };
        Rule::from([(key.to_owned(), value.clone())])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<&'a str> {
        move |key| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
    }

    #[test]
    fn everything_but_telap2p() {
        let rules = Rules::everything();
        assert!(rules.accepts(props(&[("application.process.binary", "firefox")])));
        let own_pid = std::process::id().to_string();
        assert!(!rules.accepts(props(&[("application.process.id", &own_pid)])));
        assert!(!rules.accepts(props(&[
            ("application.process.binary", "telap2p"),
            (OWN_STREAM_KEY, "transmission"),
        ])));
    }

    #[test]
    fn include_and_exclude() {
        let firefox = AppKey::Binary("firefox".into());
        let rules = Rules::only(std::slice::from_ref(&firefox));
        assert!(rules.accepts(props(&[("application.process.binary", "firefox")])));
        assert!(!rules.accepts(props(&[("application.process.binary", "spotify")])));

        let mut rules = Rules::everything();
        rules.exclude.push(AppKey::Binary("discord".into()).rule());
        assert!(!rules.accepts(props(&[("application.process.binary", "discord")])));
        assert!(rules.accepts(props(&[("application.process.binary", "mpv")])));
        // Own streams stay out even when explicitly included.
        let rules = Rules::only(&[AppKey::Binary("telap2p".into())]);
        assert!(!rules.accepts(props(&[
            ("application.process.binary", "telap2p"),
            (OWN_STREAM_KEY, "voice"),
        ])));
    }

    #[test]
    fn nothing_and_empty_only_accept_no_stream() {
        let firefox = props(&[("application.process.binary", "firefox")]);
        assert!(!Rules::nothing().accepts(&firefox));
        assert!(!Rules::only(&[]).accepts(&firefox));
    }

    #[test]
    fn app_keys_prefer_flatpak_then_binary() {
        let key = AppKey::from_props(props(&[
            ("pipewire.access.portal.app_id", "org.mozilla.firefox"),
            ("application.process.binary", "firefox-bin"),
        ]));
        assert_eq!(key, Some(AppKey::Flatpak("org.mozilla.firefox".into())));
        let key = AppKey::from_props(props(&[("application.name", "Spotify")]));
        assert_eq!(key, Some(AppKey::Name("Spotify".into())));
        assert_eq!(AppKey::from_props(props(&[])), None);
    }

    #[test]
    fn venmic_json_shape() {
        let rules: Rules = serde_json::from_str(
            r#"{"include":[{"application.process.binary":"firefox"}],"exclude":[]}"#,
        )
        .expect("valid rules");
        assert_eq!(rules, Rules::only(&[AppKey::Binary("firefox".into())]));
    }
}

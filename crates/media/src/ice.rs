//! Converts signaling `iceServers` (WebRTC URL syntax) into `webrtcbin` URIs.

use gst::prelude::*;
use gstreamer as gst;
use harmony_protocol::IceServer;

/// `webrtcbin` takes `stun://host:port` and
/// `turn://user:pass@host:port?transport=udp`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WebrtcIce {
    pub stun: Option<String>,
    pub turn: Vec<String>,
}

impl WebrtcIce {
    pub fn from_servers(servers: &[IceServer]) -> Self {
        let mut ice = Self::default();
        for server in servers {
            for url in &server.urls {
                if let Some(rest) = url.strip_prefix("stun:") {
                    // webrtcbin accepts a single STUN server.
                    ice.stun.get_or_insert_with(|| format!("stun://{rest}"));
                } else if let Some((scheme, rest)) = url
                    .strip_prefix("turn:")
                    .map(|r| ("turn", r))
                    .or_else(|| url.strip_prefix("turns:").map(|r| ("turns", r)))
                {
                    let user = encode(server.username.as_deref().unwrap_or_default());
                    let pass = encode(server.credential.as_deref().unwrap_or_default());
                    ice.turn.push(format!("{scheme}://{user}:{pass}@{rest}"));
                } else {
                    tracing::warn!(url, "ignoring unsupported ICE server URL");
                }
            }
        }
        ice
    }

    pub fn apply(&self, webrtcbin: &gst::Element) {
        if let Some(stun) = &self.stun {
            webrtcbin.set_property("stun-server", stun);
        }
        for turn in &self.turn {
            if !webrtcbin.emit_by_name::<bool>("add-turn-server", &[turn]) {
                tracing::warn!("webrtcbin rejected a TURN server");
            }
        }
    }
}

/// Percent-encodes URI userinfo. TURN REST usernames contain `:` and
/// base64 credentials contain `/`, `+` and `=`.
fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(b).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_stun_and_turn() {
        let ice = WebrtcIce::from_servers(&[
            IceServer {
                urls: vec!["stun:stun.example.org:3478".into()],
                username: None,
                credential: None,
            },
            IceServer {
                urls: vec![
                    "turn:turn.example.org:3478?transport=udp".into(),
                    "turns:turn.example.org:5349".into(),
                ],
                username: Some("1700003600:harmony".into()),
                credential: Some("c0VSmmYsnFEZPrSQ2ZKoOOKn/PY=".into()),
            },
        ]);
        assert_eq!(ice.stun.as_deref(), Some("stun://stun.example.org:3478"));
        assert_eq!(
            ice.turn,
            vec![
                "turn://1700003600%3Aharmony:c0VSmmYsnFEZPrSQ2ZKoOOKn%2FPY%3D@turn.example.org:3478?transport=udp",
                "turns://1700003600%3Aharmony:c0VSmmYsnFEZPrSQ2ZKoOOKn%2FPY%3D@turn.example.org:5349",
            ]
        );
    }
}

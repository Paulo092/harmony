//! What the patchbay knows about the PipeWire graph, and the links it wants.
//! Pure data, so the linking decisions are testable without PipeWire.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::rules::{AppKey, OWN_STREAM_KEY, Rules};

/// `media.class` of an app's playback stream. Sound-card monitors and
/// devices have other classes, so they are never linked (`ignore_devices`).
pub(crate) const PLAYBACK_STREAM: &str = "Stream/Output/Audio";

#[derive(Debug, Clone, Default)]
pub(crate) struct Props(HashMap<String, String>);

impl Props {
    pub(crate) fn from_pairs<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        Self(
            pairs
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
        )
    }

    pub(crate) fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    In,
    Out,
}

#[derive(Debug, Clone)]
pub(crate) struct Port {
    pub node: u32,
    pub direction: Direction,
    /// `audio.channel`: FL, FR, MONO, …
    pub channel: Option<String>,
}

impl Port {
    pub(crate) fn from_props(props: &Props) -> Option<Self> {
        Some(Self {
            node: props.get("node.id")?.parse().ok()?,
            direction: match props.get("port.direction")? {
                "in" => Direction::In,
                "out" => Direction::Out,
                _ => return None,
            },
            channel: props.get("audio.channel").map(str::to_owned),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct LinkSpec {
    pub out_node: u32,
    pub out_port: u32,
    pub in_node: u32,
    pub in_port: u32,
}

/// An app currently playing audio, for the "Apps específicos" list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioApp {
    pub key: AppKey,
    /// `application.name`, else the binary.
    pub name: String,
    /// `application.icon_name`, when the app sets one.
    pub icon: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Graph {
    pub nodes: BTreeMap<u32, Props>,
    pub ports: BTreeMap<u32, Port>,
    /// Playback streams whose full properties have not arrived yet. The
    /// registry only announces a few keys; the ones that keep TelaP2P out
    /// (`application.process.id`, `telap2p.stream`) come with the node
    /// info, so these are not linked or listed until then.
    pub pending: BTreeSet<u32>,
    /// The virtual `telap2p-share` node, once PipeWire has announced it.
    pub share_node: Option<u32>,
}

impl Graph {
    pub(crate) fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.pending.remove(&id);
        self.ports.remove(&id);
        if self.share_node == Some(id) {
            self.share_node = None;
        }
    }

    fn share_input(&self, channel: &str) -> Option<u32> {
        let share = self.share_node?;
        self.ports.iter().find_map(|(id, port)| {
            (port.node == share
                && port.direction == Direction::In
                && port.channel.as_deref() == Some(channel))
            .then_some(*id)
        })
    }

    /// The virtual node exists with both input ports.
    pub(crate) fn share_ready(&self) -> bool {
        self.share_input("FL").is_some() && self.share_input("FR").is_some()
    }

    /// Links from every accepted playback stream into the virtual node:
    /// FL→FL, FR→FR, mono to both; other channels (surround) are left out.
    pub(crate) fn desired_links(&self, rules: &Rules) -> BTreeSet<LinkSpec> {
        let (Some(share), Some(in_fl), Some(in_fr)) = (
            self.share_node,
            self.share_input("FL"),
            self.share_input("FR"),
        ) else {
            return BTreeSet::new();
        };
        let mut links = BTreeSet::new();
        for (port_id, port) in &self.ports {
            if port.direction != Direction::Out || port.node == share {
                continue;
            }
            let Some(node) = self.nodes.get(&port.node) else {
                continue;
            };
            if self.pending.contains(&port.node) {
                continue;
            }
            if node.get("media.class") != Some(PLAYBACK_STREAM) || !rules.accepts(|k| node.get(k)) {
                continue;
            }
            let targets: &[u32] = match port.channel.as_deref() {
                Some("FL") => &[in_fl],
                Some("FR") => &[in_fr],
                Some("MONO") => &[in_fl, in_fr],
                _ => &[],
            };
            for &in_port in targets {
                links.insert(LinkSpec {
                    out_node: port.node,
                    out_port: *port_id,
                    in_node: share,
                    in_port,
                });
            }
        }
        links
    }

    /// Apps with a playback stream right now (TelaP2P itself excluded),
    /// sorted by name.
    pub(crate) fn apps(&self) -> Vec<AudioApp> {
        let mut apps: BTreeMap<AppKey, AudioApp> = BTreeMap::new();
        for (id, node) in &self.nodes {
            if self.pending.contains(id)
                || node.get("media.class") != Some(PLAYBACK_STREAM)
                || node.get(OWN_STREAM_KEY).is_some()
                || node.get("application.process.id")
                    == Some(std::process::id().to_string().as_str())
            {
                continue;
            }
            let Some(key) = AppKey::from_props(|k| node.get(k)) else {
                continue;
            };
            let name = node
                .get("application.name")
                .or(node.get("application.process.binary"))
                .unwrap_or("?")
                .to_owned();
            let icon = node.get("application.icon_name").map(str::to_owned);
            apps.entry(key.clone())
                .or_insert(AudioApp { key, name, icon });
        }
        let mut apps: Vec<_> = apps.into_values().collect();
        apps.sort_by_key(|a| a.name.to_lowercase());
        apps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHARE: u32 = 50;

    fn graph() -> Graph {
        let mut g = Graph {
            share_node: Some(SHARE),
            ..Graph::default()
        };
        let port = |node, dir, ch: &str| Port {
            node,
            direction: dir,
            channel: Some(ch.into()),
        };
        // Virtual node: inputs 51/52, outputs (capture) 53/54.
        g.nodes.insert(
            SHARE,
            Props::from_pairs([("media.class", "Audio/Source/Virtual")]),
        );
        g.ports.insert(51, port(SHARE, Direction::In, "FL"));
        g.ports.insert(52, port(SHARE, Direction::In, "FR"));
        g.ports.insert(53, port(SHARE, Direction::Out, "FL"));
        g.ports.insert(54, port(SHARE, Direction::Out, "FR"));
        // Firefox, stereo.
        g.nodes.insert(
            10,
            Props::from_pairs([
                ("media.class", PLAYBACK_STREAM),
                ("application.process.binary", "firefox"),
                ("application.name", "Firefox"),
            ]),
        );
        g.ports.insert(11, port(10, Direction::Out, "FL"));
        g.ports.insert(12, port(10, Direction::Out, "FR"));
        // A mono game.
        g.nodes.insert(
            20,
            Props::from_pairs([
                ("media.class", PLAYBACK_STREAM),
                ("application.process.binary", "game"),
            ]),
        );
        g.ports.insert(21, port(20, Direction::Out, "MONO"));
        // A sound card (never linked).
        g.nodes.insert(
            30,
            Props::from_pairs([("media.class", "Audio/Sink"), ("node.name", "alsa_output")]),
        );
        g.ports.insert(31, port(30, Direction::Out, "FL"));
        // TelaP2P's own playback from another process.
        g.nodes.insert(
            40,
            Props::from_pairs([
                ("media.class", PLAYBACK_STREAM),
                ("application.process.binary", "telap2p"),
                (OWN_STREAM_KEY, "transmission"),
            ]),
        );
        g.ports.insert(41, port(40, Direction::Out, "FL"));
        g
    }

    fn pairs(links: &BTreeSet<LinkSpec>) -> Vec<(u32, u32)> {
        links.iter().map(|l| (l.out_port, l.in_port)).collect()
    }

    #[test]
    fn links_everything_but_devices_and_own_streams() {
        let links = graph().desired_links(&Rules::everything());
        assert_eq!(pairs(&links), vec![(11, 51), (12, 52), (21, 51), (21, 52)]);
        assert!(links.iter().all(|l| l.in_node == SHARE));
    }

    #[test]
    fn links_only_included_apps() {
        let rules = Rules::only(&[AppKey::Binary("game".into())]);
        assert_eq!(
            pairs(&graph().desired_links(&rules)),
            vec![(21, 51), (21, 52)]
        );
    }

    #[test]
    fn nothing_until_the_virtual_node_is_ready() {
        let mut g = graph();
        g.remove(52);
        assert!(!g.share_ready());
        assert!(g.desired_links(&Rules::everything()).is_empty());
        g.remove(SHARE);
        assert_eq!(g.share_node, None);
    }

    #[test]
    fn waits_for_full_properties() {
        let mut g = graph();
        g.pending.insert(10);
        let links = g.desired_links(&Rules::everything());
        assert_eq!(pairs(&links), vec![(21, 51), (21, 52)]);
        assert_eq!(g.apps().len(), 1);
    }

    #[test]
    fn lists_apps_without_telap2p() {
        let names: Vec<_> = graph().apps().into_iter().map(|a| a.name).collect();
        assert_eq!(names, vec!["Firefox", "game"]);
    }
}

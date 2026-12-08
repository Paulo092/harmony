//! System audio for a transmission without leaking Harmony's own sound (the
//! venmic approach): a virtual PipeWire source, `harmony-share`, into which
//! the chosen apps' playback streams are linked. The send pipeline reads it
//! with `pipewiresrc target-object=harmony-share`.
//!
//! Links are extra: the apps keep playing on the speakers. Streams that
//! appear later (next track, new tab, device switch) are linked as soon as
//! PipeWire announces them. Dropping the [`Patchbay`] removes the links and
//! the node.

mod graph;
mod rules;

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use pipewire as pw;
use pw::properties::properties;
use pw::proxy::ProxyT;
use pw::types::ObjectType;

pub use crate::graph::{AudioApp, AudioInput};
use crate::graph::{Graph, LinkSpec, PLAYBACK_STREAM, Port, Props};
pub use crate::rules::{AppKey, OWN_STREAM_KEY, Rule, Rules};

/// Name of the virtual source (`pipewiresrc target-object=…`).
pub const NODE_NAME: &str = "harmony-share";

const READY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum PatchbayError {
    #[error("PipeWire: {0}")]
    PipeWire(#[from] pw::Error),
    #[error("could not start the PipeWire thread: {0}")]
    Thread(#[from] std::io::Error),
    #[error("the virtual source `{NODE_NAME}` did not appear in PipeWire")]
    Timeout,
}

enum Command {
    SetRules(Rules),
    Quit,
}

type AppsCallback = Box<dyn Fn(Vec<AudioApp>) + Send>;
type InputsCallback = Box<dyn Fn(Vec<AudioInput>) + Send>;

/// Runs on its own thread (PipeWire objects are not `Send`).
pub struct Patchbay {
    commands: pw::channel::Sender<Command>,
    thread: Option<JoinHandle<()>>,
}

impl Patchbay {
    /// Creates `harmony-share` and links the streams `rules` accept. Returns
    /// once the node is ready for `pipewiresrc`.
    pub fn share(rules: Rules) -> Result<Self, PatchbayError> {
        Self::spawn(Some(rules), None, None)
    }

    /// Only reports which apps are playing audio (for the app list); creates
    /// nothing.
    pub fn watch_apps(
        on_change: impl Fn(Vec<AudioApp>) + Send + 'static,
    ) -> Result<Self, PatchbayError> {
        Self::spawn(None, Some(Box::new(on_change)), None)
    }

    /// Only reports the microphones (capture sources) available, for the
    /// voice chat's choice; creates nothing.
    pub fn watch_inputs(
        on_change: impl Fn(Vec<AudioInput>) + Send + 'static,
    ) -> Result<Self, PatchbayError> {
        Self::spawn(None, None, Some(Box::new(on_change)))
    }

    /// Relinks according to new rules (no effect in [`Self::watch_apps`] mode).
    pub fn set_rules(&self, rules: Rules) {
        let _ = self.commands.send(Command::SetRules(rules));
    }

    fn spawn(
        share: Option<Rules>,
        on_apps: Option<AppsCallback>,
        on_inputs: Option<InputsCallback>,
    ) -> Result<Self, PatchbayError> {
        let (commands, commands_rx) = pw::channel::channel();
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("harmony-patchbay".into())
            .spawn(move || {
                let watchers = Watchers { on_apps, on_inputs };
                if let Err(err) = run(share, watchers, commands_rx, ready_tx.clone()) {
                    tracing::error!("patchbay: {err}");
                    let _ = ready_tx.send(Err(err));
                }
            })?;
        let mut patchbay = Self {
            commands,
            thread: Some(thread),
        };
        match ready_rx.recv_timeout(READY_TIMEOUT) {
            Ok(Ok(())) => Ok(patchbay),
            Ok(Err(err)) => {
                patchbay.shutdown();
                Err(err)
            }
            Err(_) => {
                patchbay.shutdown();
                Err(PatchbayError::Timeout)
            }
        }
    }

    fn shutdown(&mut self) {
        let _ = self.commands.send(Command::Quit);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Patchbay {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// What the caller wants to hear about.
struct Watchers {
    on_apps: Option<AppsCallback>,
    on_inputs: Option<InputsCallback>,
}

/// State owned by the PipeWire thread.
struct Ctx {
    core: pw::core::CoreRc,
    graph: RefCell<Graph>,
    /// `None` in watch mode.
    rules: RefCell<Option<Rules>>,
    links: RefCell<BTreeMap<LinkSpec, pw::link::Link>>,
    ready: mpsc::Sender<Result<(), PatchbayError>>,
    ready_sent: RefCell<bool>,
    watchers: Watchers,
    apps: RefCell<Vec<AudioApp>>,
    inputs: RefCell<Vec<AudioInput>>,
    /// Playback streams bound to read their full properties.
    streams: RefCell<HashMap<u32, (pw::node::Node, pw::node::NodeListener)>>,
}

impl Ctx {
    /// Brings the links in line with the graph and the rules, and reports
    /// readiness and app-list changes.
    fn reconcile(&self) {
        let graph = self.graph.borrow();
        if let Some(rules) = self.rules.borrow().as_ref() {
            let wanted = graph.desired_links(rules);
            tracing::trace!(
                share = ?graph.share_node,
                ready = graph.share_ready(),
                pending = graph.pending.len(),
                wanted = wanted.len(),
                "reconcile"
            );
            let mut links = self.links.borrow_mut();
            let stale: Vec<LinkSpec> = links
                .keys()
                .filter(|s| !wanted.contains(s))
                .copied()
                .collect();
            for spec in stale {
                if let Some(link) = links.remove(&spec) {
                    // Fails harmlessly when PipeWire already removed it with
                    // its stream.
                    let _ = self.core.destroy_object(link);
                }
            }
            for spec in wanted {
                if links.contains_key(&spec) {
                    continue;
                }
                match self.create_link(spec) {
                    Ok(link) => {
                        links.insert(spec, link);
                    }
                    Err(err) => tracing::warn!(?spec, "could not link: {err}"),
                }
            }
            if !*self.ready_sent.borrow() && graph.share_ready() {
                *self.ready_sent.borrow_mut() = true;
                let _ = self.ready.send(Ok(()));
            }
        }
        if let Some(on_apps) = &self.watchers.on_apps {
            let apps = graph.apps();
            if *self.apps.borrow() != apps {
                on_apps(apps.clone());
                *self.apps.borrow_mut() = apps;
            }
        }
        if let Some(on_inputs) = &self.watchers.on_inputs {
            let inputs = graph.inputs();
            if *self.inputs.borrow() != inputs {
                on_inputs(inputs.clone());
                *self.inputs.borrow_mut() = inputs;
            }
        }
    }

    fn create_link(&self, spec: LinkSpec) -> Result<pw::link::Link, pw::Error> {
        self.core.create_object::<pw::link::Link>(
            "link-factory",
            &properties! {
                "link.output.node" => spec.out_node.to_string(),
                "link.output.port" => spec.out_port.to_string(),
                "link.input.node" => spec.in_node.to_string(),
                "link.input.port" => spec.in_port.to_string(),
                "object.linger" => "false",
            },
        )
    }
}

fn run(
    share: Option<Rules>,
    watchers: Watchers,
    commands: pw::channel::Receiver<Command>,
    ready: mpsc::Sender<Result<(), PatchbayError>>,
) -> Result<(), PatchbayError> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    let core = context.connect_rc(None)?;
    let registry = core.get_registry_rc()?;
    let sharing = share.is_some();

    let ctx = Rc::new(Ctx {
        core: core.clone(),
        graph: RefCell::default(),
        rules: RefCell::new(share),
        links: RefCell::default(),
        ready: ready.clone(),
        ready_sent: RefCell::new(false),
        watchers,
        apps: RefCell::default(),
        inputs: RefCell::default(),
        streams: RefCell::default(),
    });

    // The virtual source. Not lingering: PipeWire removes it (and our links)
    // when this client disconnects, even after a crash.
    let share_node = if sharing {
        let node: pw::node::Node = core.create_object(
            "adapter",
            &properties! {
                "factory.name" => "support.null-audio-sink",
                "node.name" => NODE_NAME,
                "node.description" => "Harmony: áudio da transmissão",
                "media.class" => "Audio/Source/Virtual",
                "audio.position" => "FL,FR",
                "audio.rate" => "48000",
                "object.linger" => "false",
            },
        )?;
        let bound = {
            let ctx = ctx.clone();
            node.upcast_ref()
                .add_listener_local()
                .bound(move |id| {
                    ctx.graph.borrow_mut().share_node = Some(id);
                    ctx.reconcile();
                })
                .register()
        };
        Some((node, bound))
    } else {
        None
    };

    let _registry_listener = {
        let on_global = ctx.clone();
        let on_remove = ctx.clone();
        let binder = registry.clone();
        registry
            .add_listener_local()
            .global(move |global| {
                let Some(props) = global.props else {
                    return;
                };
                let props = Props::from_pairs(props.iter());
                {
                    let mut graph = on_global.graph.borrow_mut();
                    match global.type_ {
                        ObjectType::Node => {
                            if props.get("media.class") == Some(PLAYBACK_STREAM) {
                                match watch_stream(&binder, global, &on_global) {
                                    Ok(stream) => {
                                        graph.pending.insert(global.id);
                                        on_global.streams.borrow_mut().insert(global.id, stream);
                                    }
                                    Err(err) => {
                                        tracing::warn!(id = global.id, "cannot read stream: {err}");
                                        return;
                                    }
                                }
                            }
                            graph.nodes.insert(global.id, props);
                        }
                        ObjectType::Port => match Port::from_props(&props) {
                            Some(port) => {
                                graph.ports.insert(global.id, port);
                            }
                            None => return,
                        },
                        _ => return,
                    }
                }
                on_global.reconcile();
            })
            .global_remove(move |id| {
                on_remove.streams.borrow_mut().remove(&id);
                on_remove.graph.borrow_mut().remove(id);
                on_remove.reconcile();
            })
            .register()
    };

    let _commands = {
        let ctx = ctx.clone();
        let quit = mainloop.clone();
        commands.attach(mainloop.loop_(), move |command| match command {
            Command::SetRules(rules) => {
                if ctx.rules.borrow().is_some() {
                    *ctx.rules.borrow_mut() = Some(rules);
                    ctx.reconcile();
                }
            }
            Command::Quit => quit.quit(),
        })
    };

    if !sharing {
        let _ = ready.send(Ok(()));
    }
    mainloop.run();

    // Tear down in order: links, then the node, then the connection.
    for (_, link) in std::mem::take(&mut *ctx.links.borrow_mut()) {
        let _ = core.destroy_object(link);
    }
    drop(share_node);
    Ok(())
}

/// Binds a playback stream and fills in its full properties when PipeWire
/// sends the node info.
fn watch_stream(
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&pw::spa::utils::dict::DictRef>,
    ctx: &Rc<Ctx>,
) -> Result<(pw::node::Node, pw::node::NodeListener), pw::Error> {
    let node: pw::node::Node = registry.bind(global)?;
    let id = global.id;
    let ctx = Rc::downgrade(ctx);
    let listener = node
        .add_listener_local()
        .info(move |info| {
            // Later info events (state changes) carry no properties.
            if !info.change_mask().contains(pw::node::NodeChangeMask::PROPS) {
                return;
            }
            let (Some(ctx), Some(props)) = (ctx.upgrade(), info.props()) else {
                return;
            };
            tracing::trace!(id, "stream properties received");
            {
                let mut graph = ctx.graph.borrow_mut();
                graph.nodes.insert(id, Props::from_pairs(props.iter()));
                graph.pending.remove(&id);
            }
            ctx.reconcile();
        })
        .register();
    Ok((node, listener))
}

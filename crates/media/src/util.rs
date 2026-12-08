use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gst::glib;
use gst::prelude::*;
use gstreamer as gst;

use crate::MediaError;

pub(crate) fn make(factory: &str) -> Result<gst::Element, MediaError> {
    gst::ElementFactory::make(factory)
        .build()
        .map_err(|_| MediaError::MissingElement(factory.to_owned()))
}

pub(crate) fn capsfilter(caps: &str) -> Result<gst::Element, MediaError> {
    let caps: gst::Caps = caps
        .parse()
        .map_err(|_| glib::bool_error!("invalid caps {caps}"))?;
    let filter = make("capsfilter")?;
    filter.set_property("caps", caps);
    Ok(filter)
}

/// Sets properties from their string form (`gst-launch` syntax). Properties
/// the element lacks or values it rejects are logged and skipped, so the
/// same list can be used across plugin versions and encoders.
pub(crate) fn set_props(element: &gst::Element, props: &[(&str, &str)]) {
    for (name, value) in props {
        let Some(pspec) = element.find_property(name) else {
            tracing::debug!(element = %element.name(), name, "property not available");
            continue;
        };
        if !pspec.flags().contains(glib::ParamFlags::WRITABLE) {
            continue;
        }
        match glib::Value::deserialize_with_pspec(value, &pspec) {
            Ok(v) => element.set_property_from_value(name, &v),
            Err(_) => {
                tracing::warn!(element = %element.name(), name, value, "invalid property value")
            }
        }
    }
}

/// Builds an element and applies [`set_props`].
pub(crate) fn make_with(factory: &str, props: &[(&str, &str)]) -> Result<gst::Element, MediaError> {
    let element = make(factory)?;
    set_props(&element, props);
    Ok(element)
}

/// Takes a per-peer bin out of a running pipeline: first unlinks the shared
/// tee pads feeding it (when idle, so the tee never pushes into a flushing
/// branch), then shuts the bin down off the streaming thread.
pub(crate) fn remove_bin(bin: gst::Bin, tee_pads: Vec<gst::Pad>) {
    fn shut_down(bin: &gst::Bin) {
        bin.call_async(|bin| {
            let _ = bin.set_state(gst::State::Null);
            if let Some(parent) = bin.parent().and_downcast::<gst::Bin>() {
                let _ = parent.remove(bin);
            }
        });
    }
    if tee_pads.is_empty() {
        shut_down(&bin);
        return;
    }
    let remaining = Arc::new(AtomicUsize::new(tee_pads.len()));
    for tee_pad in tee_pads {
        let bin = bin.clone();
        let remaining = remaining.clone();
        tee_pad.add_probe(gst::PadProbeType::IDLE, move |pad, _| {
            if let Some(peer) = pad.peer() {
                let _ = pad.unlink(&peer);
            }
            if let Some(tee) = pad.parent_element() {
                tee.release_request_pad(pad);
            }
            if remaining.fetch_sub(1, Ordering::SeqCst) == 1 {
                shut_down(&bin);
            }
            gst::PadProbeReturn::Remove
        });
    }
}

/// Discards an incoming stream nobody plays (inside the peer's bin).
pub(crate) fn discard(container: &gst::Bin, pad: &gst::Pad) -> Result<(), crate::MediaError> {
    let sink = make_with("fakesink", &[("sync", "false"), ("async", "false")])?;
    container.add(&sink)?;
    sink.sync_state_with_parent()?;
    let target = sink
        .static_pad("sink")
        .ok_or_else(|| glib::bool_error!("fakesink has no sink pad"))?;
    pad.link_maybe_ghosting(&target)?;
    Ok(())
}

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

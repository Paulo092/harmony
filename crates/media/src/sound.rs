//! Short interface sounds (someone joined, a message, mic on...): a WAV file
//! played once on the app's own output.
//!
//! Like the voices, they are marked `harmony.stream`, so the audio patchbay
//! never puts them into a transmission (the app's PID is excluded too).

use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;

use crate::MediaError;
use crate::util::{make, make_with};

/// Longer than any interface sound; the pipeline is torn down after it.
const LONGEST: Duration = Duration::from_secs(5);

/// Plays `wav` (a whole WAV file) once at `volume` (0.0 to 1.0, linear),
/// without waiting for it to end.
pub fn play(wav: &'static [u8], volume: f64) -> Result<(), MediaError> {
    let (pipeline, bus) = start(wav, volume)?;
    // Wait for the end off the caller's thread (the GTK main loop), then
    // free the pipeline.
    std::thread::Builder::new()
        .name("harmony-sound".into())
        .spawn(move || {
            if let Err(err) = wait(&bus) {
                tracing::warn!("cannot play an interface sound: {err}");
            }
            let _ = pipeline.set_state(gst::State::Null);
        })
        .map_err(|err| gst::glib::bool_error!("cannot start the sound thread: {err}"))?;
    Ok(())
}

/// The playing pipeline and its bus.
fn start(wav: &'static [u8], volume: f64) -> Result<(gst::Pipeline, gst::Bus), MediaError> {
    let pipeline = gst::Pipeline::with_name("harmony-sound");
    let src = make_with("appsrc", &[("format", "bytes")])?;
    src.set_property("caps", gst::Caps::builder("audio/x-wav").build());
    // No `media.role=Notification`: WirePlumber keeps one volume for all
    // notification sounds, and desktops mute it ("notification sounds
    // off" in KDE), which silenced these too. Without a role, they get a
    // volume of their own, remembered by `media.name`.
    let sink = make_with(
        "pipewiresink",
        &[(
            "stream-properties",
            "props,media.name=harmony-sound,harmony.stream=sound",
        )],
    )?;
    // Development: the same sink as the voices (a null sink keeps test
    // sounds off the speakers).
    if let Ok(target) = std::env::var("HARMONY_VOICE_OUTPUT") {
        sink.set_property("target-object", target);
    }
    let gain = make("volume")?;
    gain.set_property("volume", volume.clamp(0.0, 1.0));
    let elements = [
        src.clone(),
        make("wavparse")?,
        make("audioconvert")?,
        make("audioresample")?,
        gain,
        sink,
    ];
    pipeline.add_many(&elements)?;
    gst::Element::link_many(&elements)?;
    let bus = pipeline
        .bus()
        .ok_or_else(|| gst::glib::bool_error!("pipeline without a bus"))?;
    pipeline.set_state(gst::State::Playing)?;
    let pushed =
        src.emit_by_name::<gst::FlowReturn>("push-buffer", &[&gst::Buffer::from_slice(wav)]);
    if pushed != gst::FlowReturn::Ok {
        let _ = pipeline.set_state(gst::State::Null);
        return Err(gst::glib::bool_error!("cannot queue the sound: {pushed:?}").into());
    }
    let _ = src.emit_by_name::<gst::FlowReturn>("end-of-stream", &[]);
    Ok((pipeline, bus))
}

/// Until the sound ends (or fails, or takes too long).
fn wait(bus: &gst::Bus) -> Result<(), String> {
    let msg = bus.timed_pop_filtered(
        gst::ClockTime::from_mseconds(LONGEST.as_millis() as u64),
        &[gst::MessageType::Eos, gst::MessageType::Error],
    );
    match msg.as_ref().map(|m| m.view()) {
        Some(gst::MessageView::Eos(_)) => Ok(()),
        Some(gst::MessageView::Error(err)) => Err(err.error().to_string()),
        _ => Err("did not end in time".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 0.2 s WAV of silence (48 kHz, mono, 16 bits).
    fn silence() -> &'static [u8] {
        let data_len: u32 = 48_000 / 5 * 2;
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_len).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&48_000u32.to_le_bytes());
        wav.extend_from_slice(&96_000u32.to_le_bytes()); // bytes per second
        wav.extend_from_slice(&2u16.to_le_bytes()); // block align
        wav.extend_from_slice(&16u16.to_le_bytes()); // bits
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_len.to_le_bytes());
        wav.resize(wav.len() + data_len as usize, 0);
        wav.leak()
    }

    #[test]
    #[ignore = "needs PipeWire; set HARMONY_VOICE_OUTPUT to a null sink"]
    fn plays_to_the_end() {
        gst::init().expect("GStreamer");
        let (pipeline, bus) = start(silence(), 1.0).expect("pipeline");
        let ended = wait(&bus);
        let _ = pipeline.set_state(gst::State::Null);
        assert_eq!(ended, Ok(()));
    }
}

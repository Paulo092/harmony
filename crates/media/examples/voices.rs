//! Writes a recording as every voice of the voice changer says it, to
//! listen to:
//!
//! ```text
//! ffmpeg -i anything.ogg -ac 1 -ar 48000 -c:a pcm_s16le in.wav
//! cargo run -p harmony-media --example voices -- in.wav out-folder
//! ```

use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, ensure};
use harmony_media::voice_fx::{RATE, VoiceEffect, render};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (input, folder) = args
        .next()
        .zip(args.next())
        .context("usage: voices <in.wav> <out-folder>")?;
    let voice = read_wav(&std::fs::read(&input)?)?;
    std::fs::create_dir_all(&folder)?;
    let seconds = voice.len() as f32 / RATE as f32;
    let before = loudness(voice.iter().map(|x| f32::from(*x) / 32_768.0));
    for effect in VoiceEffect::ALL {
        let started = Instant::now();
        let out = render(Some(effect), &voice);
        let cost = started.elapsed().as_secs_f32() / seconds * 100.0;
        let change = loudness(out.iter().copied()) - before;
        let peak = out.iter().fold(0.0, |peak: f32, x| peak.max(x.abs()));
        let path = folder.join(format!("{}.wav", effect.id()));
        std::fs::write(&path, wav(&out))?;
        println!(
            "{:<9} {change:+5.1} dB, peak {peak:.2}, {cost:.2}% of a core → {}",
            effect.id(),
            path.display()
        );
    }
    Ok(())
}

/// Average level of the parts with speech, in dB.
fn loudness(samples: impl Iterator<Item = f32>) -> f32 {
    let samples: Vec<f32> = samples.collect();
    let power: Vec<f32> = samples
        .chunks(RATE as usize / 50)
        .map(|b| b.iter().map(|x| x * x).sum::<f32>() / b.len() as f32)
        .filter(|p| *p > 1e-4)
        .collect();
    10.0 * (power.iter().sum::<f32>() / power.len().max(1) as f32).log10()
}

/// The samples of a 16-bit mono WAV at [`RATE`].
fn read_wav(bytes: &[u8]) -> anyhow::Result<Vec<i16>> {
    ensure!(
        bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE"),
        "not a WAV file"
    );
    let mut rest = bytes.get(12..).unwrap_or_default();
    while let Some((head, body)) = rest.split_first_chunk::<8>() {
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        let chunk = body.get(..size.min(body.len())).unwrap_or_default();
        match &head[..4] {
            b"fmt " => {
                let mut expected = Vec::from([1u8, 0, 1, 0]);
                expected.extend(RATE.to_le_bytes());
                ensure!(
                    chunk.starts_with(&expected) && chunk.get(14..16) == Some(&[16, 0]),
                    "expected 16-bit mono at {RATE} Hz"
                );
            }
            b"data" => {
                return Ok(chunk
                    .as_chunks()
                    .0
                    .iter()
                    .map(|b| i16::from_le_bytes(*b))
                    .collect());
            }
            _ => {}
        }
        rest = body.get(size.next_multiple_of(2)..).unwrap_or_default();
    }
    anyhow::bail!("a WAV file without sound")
}

fn wav(samples: &[f32]) -> Vec<u8> {
    let size = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend(b"RIFF");
    out.extend((36 + size).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend(size.to_le_bytes());
    for x in samples {
        out.extend(((x * 32_767.0) as i16).to_le_bytes());
    }
    out
}

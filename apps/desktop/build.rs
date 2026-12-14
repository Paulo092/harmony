//! Builds the home page's music into the app when there is one: the file
//! `data/music/home.webm` (Opus in WebM). Without it the app has no music,
//! and "Sons" shows no music controls.

use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo::rerun-if-changed=data/music");
    let out = std::env::var_os("OUT_DIR").ok_or("OUT_DIR not set")?;
    let track = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/music/home.webm");
    let value = if track.is_file() {
        format!("Some(include_bytes!({:?}))", track.display().to_string())
    } else {
        "None".to_owned()
    };
    std::fs::write(
        Path::new(&out).join("home_music.rs"),
        format!("const HOME_MUSIC: Option<&[u8]> = {value};\n"),
    )?;
    Ok(())
}

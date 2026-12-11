//! Which GStreamer elements Harmony needs, and whether this system (or the
//! AppImage bundle) has them. Shown by `harmony --check`.

use gstreamer as gst;

/// A need met by any one of `factories` (alternatives in order of preference).
pub struct Requirement {
    pub what: &'static str,
    pub factories: &'static [&'static str],
    /// Without it Harmony cannot work at all.
    pub essential: bool,
}

pub const REQUIREMENTS: &[Requirement] = &[
    req("WebRTC", &["webrtcbin"], true),
    req("conexão (ICE)", &["nicesrc"], true),
    req("criptografia (DTLS/SRTP)", &["dtlssrtpenc"], true),
    req("RTP", &["rtpbin"], true),
    req("vídeo H.264 (RTP)", &["rtph264pay"], true),
    req("vídeo H.264 (leitura)", &["h264parse"], true),
    req(
        "codificador de vídeo",
        &["vah264enc", "nvcudah264enc", "nvh264enc", "x264enc"],
        true,
    ),
    req(
        "decodificador de vídeo",
        &["vah264dec", "nvh264dec", "avdec_h264"],
        true,
    ),
    req("conversão de vídeo", &["videoconvert"], true),
    req("escala de vídeo", &["videoscale"], true),
    req("taxa de quadros", &["videorate"], true),
    req("áudio Opus", &["opusenc"], true),
    req("áudio Opus (RTP)", &["rtpopuspay"], true),
    req("conversão de áudio", &["audioconvert"], true),
    req("reamostragem de áudio", &["audioresample"], true),
    req("mistura de áudio", &["audiomixer"], true),
    req("volume", &["volume"], true),
    req("PipeWire (captura e saída de som)", &["pipewiresrc"], true),
    // The chat's data channels: SCTP, plus the appsrc/appsink webrtcbin
    // creates for each channel (without them the whole connection fails).
    req("chat (canal de dados)", &["sctpenc"], true),
    req("chat (entrega das mensagens)", &["appsrc"], true),
    req("cancelamento de eco da voz", &["webrtcdsp"], false),
    req("indicador de quem fala", &["level"], false),
    req("sons da interface", &["wavparse"], false),
    req("vídeos no chat", &["playbin"], false),
    req("vídeos MP4 no chat", &["qtdemux"], false),
    req("vídeos WebM/MKV no chat", &["matroskademux"], false),
    req("som dos vídeos no chat", &["pulsesink"], false),
    req("captura no X11 sem portal", &["ximagesrc"], false),
];

const fn req(
    what: &'static str,
    factories: &'static [&'static str],
    essential: bool,
) -> Requirement {
    Requirement {
        what,
        factories,
        essential,
    }
}

impl Requirement {
    /// The first alternative installed here.
    pub fn found(&self) -> Option<&'static str> {
        self.factories
            .iter()
            .copied()
            .find(|f| gst::ElementFactory::find(f).is_some())
    }
}

/// Prints the report (pt-BR); returns whether every essential need is met.
/// Needs [`crate::init`] first.
pub fn report() -> bool {
    println!("{}", gst::version_string());
    let mut ok = true;
    for requirement in REQUIREMENTS {
        match requirement.found() {
            Some(factory) => println!("  ok     {:<36} {factory}", requirement.what),
            None => {
                ok &= !requirement.essential;
                let label = if requirement.essential {
                    "FALTA"
                } else {
                    "falta"
                };
                println!(
                    "  {label:<6} {:<36} {}",
                    requirement.what,
                    requirement.factories.join(" ou ")
                );
            }
        }
    }
    // A plugin being present is not enough for the encoders: test them.
    match crate::encoder::H264Encoder::detect() {
        Ok(encoder) => println!(
            "  ok     {:<36} {}",
            "codificador de vídeo (testado)",
            encoder.factory_name()
        ),
        Err(_) => {
            ok = false;
            println!(
                "  FALTA  {:<36} nenhum funcionou",
                "codificador de vídeo (testado)"
            );
        }
    }
    println!(
        "{}",
        if ok {
            "Tudo o que é essencial está disponível."
        } else {
            "Falta algo essencial: o Harmony não vai funcionar."
        }
    );
    ok
}

//! Static invite page: opens `harmony://<host>/s/<id>` and explains how to
//! install the app. It never plays media.
//!
//! The app link is built in the browser from the page's own address: behind
//! a Quick Tunnel the server only sees `localhost`, but the browser knows the
//! public host. The page also carries Open Graph tags, so pasting the link in
//! WhatsApp, Discord or Telegram shows a card; their crawlers run no
//! scripts and need the picture's full address, which comes from
//! `HARMONY_PUBLIC_URL` (the app sets it once its tunnel is open). The card
//! says nothing about the room or who invites: the crawlers' owners would
//! see it.

use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use harmony_protocol::{APP_SCHEME, RoomId};

use crate::AppState;

/// The card's picture (1200 × 630).
const PREVIEW_PNG: &[u8] = include_bytes!("../assets/preview.png");
/// The app's icon, drawn on the page.
const ICON_SVG: &str = include_str!("../../desktop/data/io.github.harmony.Harmony.svg");
/// Where the app can be downloaded.
const DOWNLOADS: &str = "https://github.com/Paulo092/harmony/releases/latest";

const TITLE: &str = "Convite para uma sala do Harmony";
const DESCRIPTION: &str = "Clique para entrar. Voz, chat e telas compartilhadas, direto entre \
                           os computadores. Precisa do Harmony instalado (Linux).";

pub async fn page(State(state): State<AppState>, Path(room): Path<String>) -> Response {
    let Ok(room) = room.parse::<RoomId>() else {
        return (StatusCode::NOT_FOUND, "convite inválido").into_response();
    };
    let card = state
        .config
        .public_url
        .as_deref()
        .map(|base| {
            format!(
                r#"<meta property="og:url" content="{base}/s/{room}">
<meta property="og:image" content="{base}/preview.png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="Harmony">
"#,
                room = room.as_str()
            )
        })
        .unwrap_or_default();
    Html(format!(
        r##"<!doctype html>
<html lang="pt-BR">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{TITLE}</title>
<meta name="description" content="{DESCRIPTION}">
<meta property="og:type" content="website">
<meta property="og:site_name" content="Harmony">
<meta property="og:title" content="{TITLE}">
<meta property="og:description" content="{DESCRIPTION}">
<meta property="og:locale" content="pt_BR">
{card}<meta name="twitter:card" content="summary_large_image">
<meta name="theme-color" content="#ff7a1a">
<meta name="robots" content="noindex">
<style>
  :root {{ color-scheme: dark; }}
  * {{ box-sizing: border-box; }}
  body {{
    margin: 0; min-height: 100vh; display: grid; place-items: center; padding: 24px;
    background: radial-gradient(circle at 30% 20%, #2a1a0e 0, #0e0f12 55%);
    color: #ececef; font: 15px/1.55 Inter, "Noto Sans", system-ui, sans-serif;
  }}
  main {{ width: 100%; max-width: 440px; }}
  .brand {{ display: flex; align-items: center; gap: 12px; margin-bottom: 20px; }}
  .brand svg {{ width: 44px; height: 44px; }}
  .brand span {{ font-weight: 800; letter-spacing: .12em; font-size: 18px; }}
  .card {{ background: #1c1d22; border: 1px solid #2a2b31; border-radius: 12px; padding: 28px; }}
  .eyebrow {{ color: #ff7a1a; font-size: 12px; font-weight: 700; letter-spacing: .08em; margin: 0; }}
  h1 {{ font-size: 24px; margin: 4px 0 8px; }}
  p {{ margin: 0 0 12px; color: #a3a5ad; }}
  a.button {{
    display: block; text-align: center; margin: 20px 0 10px; padding: 12px;
    border-radius: 8px; background: #ff7a1a; color: #16171b; font-weight: 700;
    text-decoration: none;
  }}
  a.button:hover {{ background: #ff8f3d; }}
  .muted {{ font-size: 13px; text-align: center; }}
  h2 {{ font-size: 15px; margin: 28px 0 8px; color: #ececef; }}
  ul {{ margin: 0 0 12px; padding-left: 18px; color: #a3a5ad; }}
  li {{ margin-bottom: 4px; }}
  a {{ color: #ff9a4d; }}
  code {{
    display: block; margin-top: 6px; padding: 8px 10px; border-radius: 6px;
    background: #16171b; color: #ececef; font-size: 12px; word-break: break-all;
  }}
</style>
</head>
<body>
<main>
  <div class="brand">{ICON_SVG}<span>HARMONY</span></div>
  <div class="card">
    <p class="eyebrow">CONVITE</p>
    <h1>Entrar na sala</h1>
    <p>Abrindo o Harmony… Ele já vem com o convite preenchido: confira seu nome e o microfone e clique em "Entrar".</p>
    <a class="button" id="open" href="">Entrar na sala</a>
    <p class="muted">Se nada acontecer, clique no botão.</p>
    <h2>Ainda não tem o Harmony?</h2>
    <p>Ele funciona no Linux. <a href="{DOWNLOADS}">Baixe aqui</a> e depois volte a este link:</p>
    <ul>
      <li><strong>Qualquer Linux:</strong> o AppImage, sem instalar nada.</li>
      <li><strong>Ubuntu 24.04+ e Zorin 18+:</strong> o pacote <em>.deb</em>.</li>
      <li><strong>Arch:</strong> o pacote do Arch.</li>
    </ul>
    <p>Também dá para copiar este endereço e colar em "Entrar numa sala":<code id="invite"></code></p>
  </div>
</main>
<script>
  // harmony://<this host>/s/<id>: the same address, so the app finds the room.
  const app = "{APP_SCHEME}://" + location.host + location.pathname;
  document.getElementById("open").href = app;
  document.getElementById("invite").textContent = location.href;
  window.location.href = app;
</script>
</body>
</html>
"##
    ))
    .into_response()
}

/// The picture of the card shown where the link is pasted.
pub async fn preview() -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
        ],
        PREVIEW_PNG,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_is_a_png_of_the_right_size() {
        let info = harmony_protocol::image_info(PREVIEW_PNG).expect("a picture");
        assert_eq!((info.width, info.height), (1200, 630));
    }
}

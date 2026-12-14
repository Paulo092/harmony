//! Static invite page: opens `harmony://<host>/s/<id>` and explains how to
//! install the app. It never plays media.
//!
//! The app link is built in the browser from the page's own address: the
//! server cannot tell its public host (behind a Quick Tunnel it only sees
//! `localhost`), but the browser can.

use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use harmony_protocol::{APP_SCHEME, RoomId};

pub async fn page(Path(room): Path<String>) -> Response {
    if room.parse::<RoomId>().is_err() {
        return (StatusCode::NOT_FOUND, "convite inválido").into_response();
    }
    Html(format!(
        r#"<!doctype html>
<html lang="pt-BR">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Convite Harmony</title>
<style>
  :root {{ color-scheme: light dark; font-family: system-ui, sans-serif; }}
  body {{ max-width: 34rem; margin: 3rem auto; padding: 0 1rem; line-height: 1.5; }}
  a.button {{ display: inline-block; padding: .6rem 1.2rem; border-radius: .5rem;
             background: #3584e4; color: #fff; text-decoration: none; }}
  code {{ word-break: break-all; }}
</style>
</head>
<body>
<h1>Entrar na transmissão</h1>
<p>Abrindo o Harmony… Se nada acontecer, clique no botão.</p>
<p><a class="button" id="open" href="">Abrir no Harmony</a></p>
<h2>Ainda não tem o app?</h2>
<p>O Harmony funciona no Linux. Baixe o AppImage (ou instale o pacote <code>.deb</code> ou o do Arch) e depois volte a este link.</p>
<p>Também dá para copiar o endereço desta página e colar em “Entrar numa sala”: <code id="invite"></code></p>
<script>
  // harmony://<this host>/s/<id>: the same address, so the app finds the room.
  const app = "{APP_SCHEME}://" + location.host + location.pathname;
  document.getElementById("open").href = app;
  document.getElementById("invite").textContent = location.href;
  window.location.href = app;
</script>
</body>
</html>
"#
    ))
    .into_response()
}

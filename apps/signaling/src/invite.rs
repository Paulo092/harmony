//! Static invite page: opens `telap2p://sala/<id>` and explains how to install the app.
//! It never plays media.

use axum::extract::Path;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use telap2p_protocol::RoomId;

pub async fn page(Path(room): Path<String>) -> Response {
    let Ok(room) = room.parse::<RoomId>() else {
        return (StatusCode::NOT_FOUND, "convite inválido").into_response();
    };
    // The id is validated hex, so it is safe to embed without escaping.
    let app_url = room.app_url();
    Html(format!(
        r#"<!doctype html>
<html lang="pt-BR">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Convite TelaP2P</title>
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
<p>Abrindo o TelaP2P… Se nada acontecer, clique no botão.</p>
<p><a class="button" href="{app_url}">Abrir no TelaP2P</a></p>
<h2>Ainda não tem o app?</h2>
<p>O TelaP2P funciona no Linux. Instale pelo Flathub ou baixe o AppImage e depois volte a este link.</p>
<p>Também dá para colar o link em “Entrar numa sala”: <code>{app_url}</code></p>
<script>window.location.href = "{app_url}";</script>
</body>
</html>
"#
    ))
    .into_response()
}

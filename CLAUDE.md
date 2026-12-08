# Harmony

App de transmissão de tela P2P para Linux, com áudio do sistema e chat de voz. Quem transmite e quem assiste usam o mesmo app (GTK4); não há player web. A fonte de verdade sobre escopo, arquitetura e decisões técnicas é @docs/contexto.md — consulte antes de propor mudanças.

## Comandos

Valem depois que o workspace existir (ver Roadmap em `docs/contexto.md`; comece pela v0.1).

- `cargo check --workspace` / `cargo build --workspace`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo fmt --all`
- `cargo test --workspace`
- `cargo run -p harmony-signaling` — servidor de sinalização local (carregue o `.env` antes: `set -a; . ./.env; set +a`)
- `cargo run -p harmony-media --bin harmony-send -- --source test --audio test` — emissor da v0.1 (sem `--source`: portal no Wayland, `ximagesrc` no X11; `--audio system` é o padrão)
- `cargo run -p harmony-media --bin harmony-recv -- <link do convite>` — espectador da v0.1
- Voz no CLI: `--mic none|default|test` (padrão `none`) e `--mic-source <node.name>`; `HARMONY_VOICE_OUTPUT=<sink>` manda as vozes recebidas para outro sink (ex.: um null sink, para testar sem tocar nos alto-falantes)
- `cargo run -p harmony-desktop -- [link]` — app desktop (binário `harmony`; com link, entra direto na sala). Ao transmitir, sobe `harmony-signaling` e `cloudflared` sozinho; `HARMONY_NO_TUNNEL=1` fica só na máquina; `HARMONY_SIGNALING_URL` + `HARMONY_PUBLIC_URL` usam um servidor existente
- Teste do túnel (precisa de internet e `cloudflared`): `PATH="$PWD/target/debug:$PATH" cargo test -p harmony-desktop -- --ignored`
- Sinalização em container (opcional): `docker build -f deploy/Dockerfile -t harmony-signaling .`
- `.deb` (Ubuntu 24.04+/Zorin 18+): `docker build -f packaging/deb/Dockerfile --output dist .` → `dist/harmony_*.deb`
- Testar o `.deb` num Ubuntu 24.04 limpo (container): `packaging/deb/test-in-ubuntu.sh [link do convite]`
- Pacote Arch: `cd packaging/arch && makepkg -si`
- AppImage (sem root nem Docker, Ubuntu 24.04 em `~/.cache/harmony-appimage`): `packaging/appimage/build-rootless.sh` → `dist/Harmony-*-x86_64.AppImage`; com Docker: `docker build -f packaging/appimage/Dockerfile --output dist .`
- Diagnóstico dos plugins GStreamer: `harmony --check`

## Estrutura

Siga exatamente esta divisão (crates ainda não criados entram aqui quando chegar a vez no roadmap).

- `crates/protocol` — tipos das mensagens de sinalização (serde); cliente WebSocket atrás da feature `client`.
- `crates/capture` — portal ScreenCast (ashpd) e fallback X11.
- `crates/audio-patchbay` — nó virtual `harmony-share` no PipeWire, regras include/exclude (precisa de `clang` para compilar o crate `pipewire`).
- `crates/media` — pipelines GStreamer de envio, recepção e voz (`voice.rs`: microfone, saída de voz, malha); `session.rs` tem os laços de sessão do host e do espectador, usados pelos binários de linha de comando e pelo app.
- `apps/desktop` — app GTK4 + libadwaita, binário `harmony`, os dois papéis (`relay.rs`: sinalização local + túnel; `host.rs`/`viewer.rs`: sessões; `window.rs`: UI; `voice_panel.rs`: controles de voz; `data/`: `.desktop`).
- `apps/signaling` — servidor axum + WebSocket, serve a página estática de convite.
- `deploy/` — Dockerfile da sinalização (Render ou outro host). Sem coturn: não usamos TURN.
- `packaging/` — instaladores: `deb/Dockerfile` (gera o `.deb` dentro do Ubuntu 24.04; metadados do `cargo-deb` em `crates/media/Cargo.toml`), `arch/PKGBUILD` e `appimage/` (`build.sh` roda dentro do Ubuntu 24.04; `apps/desktop/src/appimage.rs` registra menu e `harmony://` na primeira execução).

## Regras

- Responda em português do Brasil. Código, nomes de crates, APIs e comentários de código em inglês.
- Siga as decisões técnicas de `docs/contexto.md`. Para mudar uma, explique por quê e o custo antes de escrever código diferente.
- Código compartilhado entre os dois papéis fica nos crates, não duplicado em `apps/desktop`.
- Dependências novas entram em `[workspace.dependencies]` no `Cargo.toml` da raiz; os crates usam `dep.workspace = true`.
- Erros: `thiserror` nos crates, `anyhow` nos binários. Nada de `unwrap()` fora de testes (o clippy bloqueia).
- Escopo da v1: se o pedido cair fora (chat de texto, contas, gravação, mais de 4 espectadores, SFU, player web, app para Windows/macOS), avise e diga onde encaixa no roadmap.
- Áudio do sistema: nunca ativar AEC, supressão de ruído ou AGC; sempre excluir o PID do próprio app do roteamento.
- Voz: faixa separada do áudio do sistema; vozes recebidas tocam no nó de saída do próprio app (`media.role=Communication`, `harmony.stream=voice`); `webrtcdsp` só no microfone.
- Sinalização: siga exatamente os tipos de mensagem do contexto. Mensagem nova começa por `crates/protocol`.
- Sem certeza sobre uma API (GStreamer, PipeWire, portais, ashpd, gtk4-rs)? Diga e aponte onde verificar, em vez de inventar assinaturas.
- Depuração: peça ou rode o log relevante (`GST_DEBUG`, `pw-dump`, `pw-link -l`, `RUST_LOG`) antes de chutar a causa.
- Ao terminar uma tarefa, diga em uma ou duas linhas o que testar à mão (GNOME e KDE no Wayland, X11, Flatpak, abertura por `harmony://`).

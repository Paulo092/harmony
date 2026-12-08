# TelaP2P

Transmissão de tela para Linux, **com o áudio do sistema**, direto entre os computadores (P2P), sem conta e sem servidor de mídia.

Quem transmite e quem assiste usam o mesmo app. A tela e o som vão por WebRTC direto de um computador para o outro; nenhum servidor toca na mídia.

> **Estado:** v0.2.0, em desenvolvimento. Já dá para transmitir tela e áudio para outra pessoa pela janela do app. Chat de voz, abertura pelo link `telap2p://` e Flatpak ainda não existem (veja o [roteiro](#roteiro)).

## Por que existe

No Wayland, o portal de captura de tela entrega só a imagem, sem o som. O TelaP2P resolve isso como o [venmic](https://github.com/Vencord/venmic) (usado pelo Vesktop): cria um microfone virtual no PipeWire, liga a ele a saída dos apps escolhidos e transmite esse microfone junto com a tela.

O som do próprio TelaP2P nunca entra na transmissão. Assim, quem assiste no mesmo computador, ou o chat de voz futuro, não gera eco.

## O que já funciona

- Transmitir a tela ou uma janela no Wayland (portal do sistema) e no X11, em 720p ou 1080p a 30 fps.
- Áudio da transmissão (pode mudar durante a transmissão):
  - sem áudio;
  - todo o computador, menos o TelaP2P;
  - só os apps escolhidos numa lista.
- Apps que começam a tocar no meio da transmissão entram sozinhos.
- Sala aberta na internet sem conta: o app sobe um servidor de sinalização local e o expõe com um [Cloudflare Quick Tunnel](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/do-more-with-tunnels/trycloudflare/). Basta mandar o link para quem vai assistir.
- Vídeo em H.264, por hardware quando disponível (VA-API, NVENC), senão x264. Áudio em Opus estéreo, 128 kbps.
- Sem dependência do servidor depois de conectar: se a sinalização cair, a transmissão continua.

## Limitações

- **Sem TURN:** a conexão é sempre direta. Se a rede dos dois lados bloquear P2P (NAT simétrico, algumas operadoras com CGNAT, redes corporativas), a conexão não fecha. Nesse caso, use outra rede ou uma VPN P2P como o [Tailscale](https://tailscale.com/).
- Só Linux, nos dois lados. Não há player no navegador.
- Por enquanto, um espectador por vez é o caso testado (o limite planejado é 4).

## Instalação

### Arch Linux

```bash
sudo pacman -S --needed base-devel cargo clang
cd packaging/arch
makepkg -si
sudo pacman -S cloudflared   # só quem vai transmitir precisa
```

### Ubuntu 24.04+ / Zorin OS 18+

O `.deb` é compilado dentro de um container Ubuntu 24.04, para casar com a glibc e o GStreamer da distribuição:

```bash
docker build -f packaging/deb/Dockerfile --output dist .
sudo apt install ./dist/telap2p_*.deb
```

Para transmitir, instale também o `cloudflared` pelo [repositório da Cloudflare](https://pkg.cloudflare.com/). Quem só assiste não precisa dele.

O Ubuntu 22.04 (Zorin 17) não serve: traz GStreamer 1.20, e o TelaP2P precisa de 1.24 ou mais novo.

## Uso

Abra **TelaP2P** pelo menu de aplicativos, ou rode `telap2p` no terminal.

- **Transmitir:** escolha o nome, o áudio e a qualidade, e clique em *Começar a transmitir*. O sistema pergunta o que compartilhar; em seguida aparece o link da sala, com um botão para copiá-lo. Mande o link para quem vai assistir.
- **Entrar numa sala:** cole o link, digite seu nome e clique em *Entrar*. O vídeo abre na janela; clique duas vezes para tela cheia.

Também dá para abrir direto numa sala: `telap2p 'https://…trycloudflare.com/s/<id>'`.

### Linha de comando

Os binários da prova de conceito continuam disponíveis:

```bash
telap2p-signaling                                    # servidor de sinalização (padrão 127.0.0.1:8080)
telap2p-send                                         # transmite (portal no Wayland, ximagesrc no X11)
telap2p-send --source test --audio test              # padrões de teste, sem capturar nada
telap2p-send --app firefox --app spotify             # só o som desses apps
telap2p-recv '<link do convite>'                     # assiste
```

### Variáveis de ambiente

| Variável | Para quê |
| --- | --- |
| `TELAP2P_NO_TUNNEL=1` | O app não abre o túnel: a sala fica só nesta máquina (testes) |
| `TELAP2P_SIGNALING_URL` + `TELAP2P_PUBLIC_URL` | Usar um servidor de sinalização já existente, em vez de subir um local |
| `TELAP2P_STUN_URLS` | Servidores STUN, separados por vírgula (padrão `stun:stun.l.google.com:19302`) |
| `RUST_LOG` | Nível de log (`info`, `debug`, …) |

Veja `.env.example` para as variáveis do servidor de sinalização.

## Desenvolvimento

Dependências de compilação:

- **Arch:**

  ```bash
  sudo pacman -S rust clang gtk4 libadwaita libpipewire gstreamer gst-plugins-base \
      gst-plugins-good gst-plugins-bad gst-plugins-ugly gst-libav gst-plugin-pipewire \
      gst-plugin-va libnice
  ```

- **Ubuntu 24.04:**

  ```bash
  sudo apt install build-essential pkg-config clang libclang-dev \
      libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libgstreamer-plugins-bad1.0-dev \
      libgtk-4-dev libadwaita-1-dev libpipewire-0.3-dev
  ```

  Além disso, instale o Rust 1.92+ via [rustup](https://rustup.rs/).

O `clang` só é usado na compilação, para gerar a ligação com a libpipewire; não precisa estar instalado para rodar o app.

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo run -p telap2p-desktop                         # o app
```

### Estrutura

```
crates/
  protocol/        mensagens de sinalização (serde) e cliente WebSocket
  capture/         portal ScreenCast (ashpd) e fallback X11
  audio-patchbay/  microfone virtual no PipeWire e regras de quais apps entram
  media/           pipelines GStreamer (envio, recepção) e sessões; binários telap2p-send/-recv
apps/
  desktop/         app GTK4 + libadwaita (binário telap2p)
  signaling/       servidor axum + WebSocket e página de convite
deploy/            Dockerfile do servidor de sinalização
packaging/         .deb (Ubuntu/Zorin) e PKGBUILD (Arch)
docs/contexto.md   escopo, arquitetura e decisões técnicas
```

As decisões técnicas e o motivo de cada uma estão em [`docs/contexto.md`](docs/contexto.md).

## Roteiro

- [x] v0.1: prova de conceito em linha de comando (tela + áudio, um emissor e um receptor)
- [x] v0.1.1: pacotes `.deb` e Arch
- [x] v0.1.2: janela mínima (transmitir e assistir sem terminal), sala aberta pelo túnel
- [x] v0.2: escolha dos apps cujo som entra na transmissão, com troca durante a transmissão
- [ ] v0.3: chat de voz entre todos (mudo, volume por pessoa, quem está falando)
- [ ] v1.0: app completo, link `telap2p://`, até 4 espectadores, Flatpak e AppImage
- [ ] v2: servidor de mídia opcional (SFU) para salas maiores; Windows

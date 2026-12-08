# Harmony

Transmissão de tela para Linux, **com o áudio do sistema**, direto entre os computadores (P2P), sem conta e sem servidor de mídia.

Quem transmite e quem assiste usam o mesmo app. A tela e o som vão por WebRTC direto de um computador para o outro; nenhum servidor toca na mídia.

> **Estado:** v0.4.0, em desenvolvimento. Já dá para transmitir tela e áudio pela janela do app, conversar por voz e por texto com quem assiste e entrar numa sala clicando no link do convite. Já há AppImage (sem instalar nada); o Flatpak ainda não existe (veja o [roteiro](#roteiro)).
>
> Até a v0.3.0 o projeto se chamava TelaP2P.

## Por que existe

No Wayland, o portal de captura de tela entrega só a imagem, sem o som. O Harmony resolve isso como o [venmic](https://github.com/Vencord/venmic) (usado pelo Vesktop): cria um microfone virtual no PipeWire, liga a ele a saída dos apps escolhidos e transmite esse microfone junto com a tela.

O som do próprio Harmony nunca entra na transmissão. Assim, a voz da conversa e o som de quem assiste no mesmo computador não voltam para a transmissão.

## O que já funciona

- Transmitir a tela ou uma janela no Wayland (portal do sistema) e no X11, em 720p ou 1080p a 30 fps.
- Áudio da transmissão (pode mudar durante a transmissão):
  - sem áudio;
  - todo o computador, menos o Harmony;
  - só os apps escolhidos numa lista.
- Apps que começam a tocar no meio da transmissão entram sozinhos.
- Sala aberta na internet sem conta: o app sobe um servidor de sinalização local e o expõe com um [Cloudflare Quick Tunnel](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/do-more-with-tunnels/trycloudflare/). Basta mandar o link para quem vai assistir.
- Vídeo em H.264, por hardware quando disponível (VA-API, NVENC), senão x264. Áudio em Opus estéreo, 128 kbps.
- Chat de voz entre todos (quem transmite e quem assiste): cancelamento de eco, redução de ruído, mudo, volume por pessoa e indicador de quem está falando. Dá para entrar sem microfone, só ouvindo.
- Chat de texto na sala, direto entre os computadores (canal de dados do WebRTC): não passa por servidor e não fica guardado.
- Sem dependência do servidor depois de conectar: se a sinalização cair, a transmissão, a voz e o chat continuam.
- Reconexão automática: se a conexão de quem assiste cair (troca de rede, Wi-Fi, roteador reiniciado), o app entra de novo na sala sozinho por até 2 minutos, enquanto quem transmite continuar no ar.

## Limitações

- **Sem TURN:** a conexão é sempre direta. Se a rede dos dois lados bloquear P2P (NAT simétrico, algumas operadoras com CGNAT, redes corporativas), a conexão não fecha. Nesse caso, use outra rede ou uma VPN P2P como o [Tailscale](https://tailscale.com/).
- Só Linux, nos dois lados. Não há player no navegador.
- **Use fone de ouvido** durante a conversa. O cancelamento de eco cobre as vozes, mas não o som da transmissão: se ele sair na caixa de som, o microfone o capta e os outros ouvem de novo.
- Por enquanto, um espectador por vez é o caso testado (o limite planejado é 4).

## Instalação

### AppImage (qualquer distro recente, sem instalar nada)

Um arquivo só, com GStreamer, GTK e `cloudflared` dentro. Roda no Ubuntu 24.04+ / Zorin OS 18+, Fedora 40+, Debian 13, Arch e derivados (precisa de glibc 2.39 ou mais nova e de PipeWire, que essas distros já trazem).

```bash
chmod +x Harmony-*-x86_64.AppImage
./Harmony-*-x86_64.AppImage
```

Também dá para abrir com dois cliques (no gerenciador de arquivos, marque "Permitir executar como programa" nas propriedades). Na primeira vez, o Harmony se adiciona ao menu de aplicativos e passa a abrir os links `harmony://`; se o arquivo mudar de pasta, basta abri-lo de novo. `./Harmony-*.AppImage --check` lista os componentes de mídia encontrados.

Para gerar o AppImage (sem root nem Docker; dentro de um Ubuntu 24.04 descompactado em `~/.cache/harmony-appimage`, ~6 GB):

```bash
packaging/appimage/build-rootless.sh          # → dist/Harmony-<versão>-x86_64.AppImage
# ou, com Docker:
docker build -f packaging/appimage/Dockerfile --output dist .
```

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
sudo apt install ./dist/harmony_*.deb
```

Para transmitir, instale também o `cloudflared` pelo [repositório da Cloudflare](https://pkg.cloudflare.com/). Quem só assiste não precisa dele.

O Ubuntu 22.04 (Zorin 17) não serve: traz GStreamer 1.20, e o Harmony precisa de 1.24 ou mais novo.

## Uso

Abra **Harmony** pelo menu de aplicativos, ou rode `harmony` no terminal.

- **Transmitir:** escolha o nome, o áudio e a qualidade, e clique em *Começar a transmitir*. O sistema pergunta o que compartilhar; em seguida aparece o link da sala, com um botão para copiá-lo. Mande o link para quem vai assistir.
- **Entrar numa sala:** cole o link, digite seu nome, escolha o microfone (ou "Nenhum", para só ouvir) e clique em *Entrar*. O vídeo abre na janela; clique duas vezes para tela cheia.
- **Chat:** o botão *Chat* no topo abre o painel de mensagens (com o número de mensagens não lidas). As mensagens vão direto para quem está na sala, não passam por servidor e não ficam guardadas: quem entra depois não vê as anteriores.
- **Voz:** quem transmite tem o microfone e o volume de cada pessoa na própria tela. Quem assiste tem, no topo do vídeo, o botão do microfone e um painel com o volume da transmissão, o de cada pessoa e quem está falando.

Quem tem o app instalado pode simplesmente clicar no link do convite: a página abre o Harmony direto na sala (link `harmony://<endereço>/s/<id>`). Pelo terminal: `harmony 'https://…trycloudflare.com/s/<id>'`.

### Linha de comando

Os binários da prova de conceito continuam disponíveis:

```bash
harmony-signaling                                    # servidor de sinalização (padrão 127.0.0.1:8080)
harmony-send                                         # transmite (portal no Wayland, ximagesrc no X11)
harmony-send --source test --audio test              # padrões de teste, sem capturar nada
harmony-send --app firefox --app spotify             # só o som desses apps
harmony-send --mic default                           # com voz (padrão do CLI: --mic none)
harmony-recv '<link do convite>'                     # assiste
```

### Variáveis de ambiente

| Variável | Para quê |
| --- | --- |
| `HARMONY_NO_TUNNEL=1` | O app não abre o túnel: a sala fica só nesta máquina (testes) |
| `HARMONY_SIGNALING_URL` + `HARMONY_PUBLIC_URL` | Usar um servidor de sinalização já existente, em vez de subir um local |
| `HARMONY_STUN_URLS` | Servidores STUN, separados por vírgula (padrão `stun:stun.l.google.com:19302`) |
| `HARMONY_VOICE_OUTPUT` | Manda as vozes recebidas para outro sink do PipeWire (testes) |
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
cargo run -p harmony-desktop                         # o app
```

### Estrutura

```
crates/
  protocol/        mensagens de sinalização (serde) e cliente WebSocket
  capture/         portal ScreenCast (ashpd) e fallback X11
  audio-patchbay/  microfone virtual no PipeWire e regras de quais apps entram
  media/           pipelines GStreamer (envio, recepção, voz) e sessões; binários harmony-send/-recv
apps/
  desktop/         app GTK4 + libadwaita (binário harmony)
  signaling/       servidor axum + WebSocket e página de convite
deploy/            Dockerfile do servidor de sinalização
packaging/         AppImage, .deb (Ubuntu/Zorin) e PKGBUILD (Arch)
docs/contexto.md   escopo, arquitetura e decisões técnicas
```

As decisões técnicas e o motivo de cada uma estão em [`docs/contexto.md`](docs/contexto.md).

## Roteiro

- [x] v0.1: prova de conceito em linha de comando (tela + áudio, um emissor e um receptor)
- [x] v0.1.1: pacotes `.deb` e Arch
- [x] v0.1.2: janela mínima (transmitir e assistir sem terminal), sala aberta pelo túnel
- [x] v0.2: escolha dos apps cujo som entra na transmissão, com troca durante a transmissão
- [x] v0.3: chat de voz entre todos (mudo, volume por pessoa, quem está falando)
- [x] v0.3.3: AppImage (antecipado da v1.0)
- [x] v0.3.4: reconexão automática de quem assiste
- [x] v0.3.5: um codificador de vídeo por transmissão, compartilhado por todos os espectadores
- [x] v0.4: chat de texto na sala, direto entre os computadores, sem histórico
- [ ] v0.5: sala de participantes iguais; qualquer um transmite, várias transmissões ao mesmo tempo
- [ ] v0.6: imagens e arquivos no chat
- [ ] v1.0: app completo, salas de até 5 pessoas, Flatpak (o link `harmony://` já funciona desde a v0.3.1)
- [ ] v2: servidor de mídia opcional (SFU) para salas maiores; Windows

# Harmony

Salas de até 5 pessoas para Linux, com voz, chat de texto e transmissão de tela **com o áudio do sistema**, direto entre os computadores (P2P), sem conta e sem servidor de mídia.

Todos usam o mesmo app, e qualquer pessoa na sala pode transmitir a tela, inclusive várias ao mesmo tempo. A tela, o som, a voz e o chat vão por WebRTC direto de um computador para o outro; nenhum servidor toca na mídia.

> **Estado:** v1.9.0. Dá para criar uma sala, entrar pelo link do convite, conversar por voz e por texto, mandar imagens, vídeos e arquivos no chat, responder e reagir às mensagens, e qualquer pessoa transmitir a tela e o áudio — várias ao mesmo tempo, cada um escolhendo a quais assistir. Cada um tem um perfil com foto, fundo (GIF animado vale), cor e uma descrição, e o vídeo se ajusta à internet de quem assiste. Quem você encontra nas salas vira um cartão colecionável holográfico na sua coleção. Links no chat abrem no navegador e chegam com prévia, a sala vê o jogo da Steam que você está jogando e a música que está ouvindo, dá para falar com outra voz (robô, fantasma, esquilo…) e jogar dois jogos rápidos enquanto espera, e o link do convite vira um cartão do Harmony no WhatsApp e no Discord. Instala-se pelo AppImage (sem instalar nada), pelo `.deb` ou pelo pacote do Arch.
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
- Sala aberta na internet sem conta: quem cria a sala sobe um servidor de sinalização local, exposto com um [Cloudflare Quick Tunnel](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/do-more-with-tunnels/trycloudflare/). Basta mandar o link para quem vai participar.
- Qualquer pessoa na sala transmite; várias transmissões ao mesmo tempo. Assistir é opcional: cada um escolhe a quais assistir (uma em destaque, as outras em miniatura, cada uma com seu volume), e só então gasta rede e CPU.
- Vídeo em H.264, por hardware quando disponível (VA-API, NVENC), senão x264. Áudio em Opus estéreo, 128 kbps.
- Chat de voz entre todos: cancelamento de eco, redução de ruído, mudo, volume por pessoa e indicador de quem está falando. Dá para entrar sem microfone, só ouvindo.
- Modificador de voz: robô, rádio, fantasma, esquilo, orc, demônio e alien. Grave 3 segundos para ouvir como fica antes de usar; Ctrl+E liga e desliga. A voz muda no seu computador, e a sala vê um ícone avisando.
- Jogos rápidos para a espera (Eco de Brasas e Hyperflare), no chat vazio ou pelo botão de jogos.
- Chat de texto na sala, direto entre os computadores (canal de dados do WebRTC): não passa por servidor e não fica guardado. Passe o mouse numa mensagem para responder ou reagir.
- Notificações do sistema quando a janela não está em uso: mensagens, respostas e reações a você, quem entrou e quem começou a transmitir. Clicar leva de volta à sala. No menu da engrenagem dá para receber só respostas, nada, ou esconder o texto.
- "Digitando…": quem está escrevendo aparece acima do campo de mensagem. Uma linha "Novas mensagens" marca onde você parou de ler.
- Galeria da sala: as imagens, vídeos, arquivos e links que passaram pelo chat desde que você entrou, num só lugar.
- Sem dependência do servidor depois de conectar: se a sinalização cair, a transmissão, a voz e o chat continuam.
- Reconexão automática: se a conexão de quem entrou pelo convite cair (troca de rede, Wi-Fi, roteador reiniciado), o app entra de novo na sala sozinho por até 2 minutos, enquanto quem abriu a sala continuar nela; a própria transmissão e as que a pessoa assistia voltam sozinhas.

## Limitações

- **Sem TURN:** a conexão é sempre direta. Se a rede dos dois lados bloquear P2P (NAT simétrico, algumas operadoras com CGNAT, redes corporativas), a conexão não fecha. Nesse caso, use outra rede ou uma VPN P2P como o [Tailscale](https://tailscale.com/).
- Só Linux, nos dois lados. Não há player no navegador.
- No Ubuntu 24.04 / Zorin 18 (e no AppImage), a voz fica **sem cancelamento de eco e sem redução de ruído**: a distribuição não traz o plugin `webrtcdsp` do GStreamer. Lá, fone de ouvido é obrigatório para não haver eco.
- **Use fone de ouvido** durante a conversa. O cancelamento de eco cobre as vozes, mas não o som da transmissão: se ele sair na caixa de som, o microfone o capta e os outros ouvem de novo.
- A sala termina quando quem a abriu sai (é a máquina dele que hospeda a sinalização e o túnel).
- Cada transmissão sobe 2,5–6 Mbps para cada pessoa que assiste: com 4 assistindo, quem transmite precisa de uns 16–24 Mbps de upload.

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

O pacote se chama `harmony-p2p`. Não instale o `harmony` do AUR: é outro programa (um tocador de música) e, se estiver instalado, o comando `harmony` no terminal abre ele, porque fica em `/usr/local/bin`. O atalho do menu sempre abre `/usr/bin/harmony`.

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

- **Criar uma sala:** escolha o nome e o microfone (ou "Nenhum", para só ouvir) e clique em *Criar sala*. Copie o link do convite (no meio da tela ou no botão de pessoas, no topo) e mande para quem vai participar. Um link novo pode levar alguns minutos para funcionar pela internet: enquanto isso o app mostra "Preparando o link do convite…" e só libera o *Copiar* quando ele estiver pronto; deixe a sala aberta, porque abrir outra gera outro link. A sala dura enquanto você estiver nela.
- **Entrar numa sala:** cole o link, digite seu nome, escolha o microfone e clique em *Entrar*.
- **Transmitir:** na sala, clique em *Transmitir*, escolha a qualidade e o áudio e clique em *Escolher a tela*; o sistema pergunta o que compartilhar. Durante a transmissão, o botão *Transmitindo* troca o áudio ou para.
- **Assistir:** cada transmissão no ar aparece num cartão embaixo; clique em *Assistir*. A primeira fica em destaque (clique duas vezes para tela cheia); as outras aparecem em miniatura — clique numa para destacá-la. Cada cartão tem o volume daquela transmissão.
- **Chat:** o botão *Chat* no topo abre o painel de mensagens (com o número de mensagens não lidas). As mensagens vão direto para quem está na sala, não passam por servidor e não ficam guardadas: quem entra depois não vê as anteriores.
- **Voz:** o botão do microfone fica no topo; o botão de pessoas mostra quem está na sala, o volume de cada um e quem está falando.
- **Cartões:** cada perfil também é um cartão colecionável holográfico, com número e padrão de brilho escolhidos no editor do perfil (aba *Cartão*). Ao encontrar alguém numa sala, o cartão da pessoa entra na sua *Coleção*, na tela inicial; no perfil dela, *Ver cartão* mostra o cartão em destaque. Dá para não deixar que guardem o seu.

Quem tem o app instalado pode simplesmente clicar no link do convite: a página abre o Harmony com o convite preenchido, e você entra ao clicar em "Entrar" (link `harmony://<endereço>/s/<id>`). Pelo terminal: `harmony 'https://…trycloudflare.com/s/<id>'`.

### Linha de comando

Os binários de linha de comando entram na mesma sala que o app (bom para testes):

```bash
harmony-signaling                                    # servidor de sinalização (padrão 127.0.0.1:8080)
harmony-send                                         # cria a sala e transmite (portal no Wayland, ximagesrc no X11)
harmony-send --source test --audio test              # padrões de teste, sem capturar nada
harmony-send --app firefox --app spotify             # só o som desses apps
harmony-send --mic default                           # com voz (padrão do CLI: --mic none)
harmony-recv '<link do convite>'                     # entra e assiste a quem transmite
harmony-recv --share test '<link do convite>'        # entra transmitindo um padrão de teste
harmony-recv --no-watch '<link do convite>'          # entra sem assistir (só voz e chat)
```

### Variáveis de ambiente

| Variável | Para quê |
| --- | --- |
| `HARMONY_NO_TUNNEL=1` | O app não abre o túnel: a sala fica só nesta máquina (testes) |
| `HARMONY_SIGNALING_URL` + `HARMONY_PUBLIC_URL` | Usar um servidor de sinalização já existente, em vez de subir um local |
| `HARMONY_STUN_URLS` | Servidores STUN, separados por vírgula (padrão `stun:stun.l.google.com:19302`) |
| `HARMONY_VOICE_OUTPUT` | Manda as vozes recebidas para outro sink do PipeWire (testes) |
| `HARMONY_TEST_SCREEN=1` | No app, transmite um padrão de teste em vez da tela, sem abrir o portal (testes) |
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
- [x] v0.5: sala de participantes iguais; qualquer um transmite, várias transmissões ao mesmo tempo
- [x] v0.6: imagens, vídeos e arquivos no chat
- [x] v1.0: app completo, salas de até 5 pessoas, link `harmony://`, menu de sons, registro do app no modo desenvolvedor
- [x] v1.1: perfil com foto, fundo, cor e descrição (GIF animado vale)
- [x] v1.1.1: cor do perfil no nome e no contorno de fala, cor de destaque do app
- [x] v1.2: taxa de vídeo que se adapta à internet de quem assiste
- [x] v1.3: cartões colecionáveis com efeito holográfico e a coleção na tela inicial
- [x] v1.3.1: o app avisa quando o link do convite está pronto, quem entra espera o link ficar pronto (até 15 min), e dicas enquanto se espera
- [x] v1.4: links clicáveis com prévia no chat, "Jogando X" (jogo da Steam, com capa e há quanto tempo), prévia do convite nos apps de mensagem, página de convite nova e ícone sem fundo
- [x] v1.5: "Ouvindo agora" (a música tocando no computador, de qualquer player) e correção do clique na foto pelo AppImage
- [x] v1.6: jogos rápidos para a espera (Eco de Brasas e Hyperflare)
- [x] v1.7: modificador de voz
- [x] v1.8: responder e reagir às mensagens, e a galeria da sala
- [x] v1.9: notificações do sistema, "Digitando…" e a linha "Novas mensagens"
- [ ] Personalização: som de entrada, ícone do app
- [ ] Depois: sala fixa, histórico local opcional, cancelamento de eco no AppImage e no `.deb`, testes em X11 e wlroots
- [x] Antes da v1.0: melhorias de segurança da revisão de 2026-12-08 (link `harmony://` pede confirmação antes de entrar, nomes sem marcação e sem caracteres de controle, servidor da sala só aceita quem tem a chave e derruba conexões abusivas, túnel morre junto com o app, ferramentas do build do AppImage conferidas por hash; lista em `docs/contexto.md`)
- [ ] v2: servidor de mídia opcional (SFU) para salas maiores; Windows

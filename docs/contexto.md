# Contexto do projeto Harmony

O projeto se chamava TelaP2P até a v0.3.0 (renomeado em 2026-12-07); binários, crates, variáveis `HARMONY_*`, o nó `harmony-share` e a propriedade `harmony.stream` seguem o nome novo.

Design doc completo (com diagrama, anterior à retirada do player web — este arquivo prevalece): https://claude.ai/artifact/46jPyWYEnrCDkwNTdi6ojJ

## O que é
Harmony é um app desktop para Linux que monta uma sala de até 5 pessoas, no estilo do Discord, mas direto entre os computadores via WebRTC: voz entre todos, chat de texto e qualquer pessoa pode transmitir a tela com o áudio do sistema, inclusive várias ao mesmo tempo. Todos usam o MESMO app, que abre direto pelo link de convite. Não há player web: todos os participantes usam o app no Linux.

Direção (decisão de 2026-12-08): sala de participantes iguais, chegando por etapas — chat de texto (v0.4), qualquer um transmite e várias transmissões (v0.5, feito), imagens e arquivos no chat (v0.6, feito).

Por que a voz é embutida: a voz recebida é tocada pelo próprio processo do Harmony, e o `audio-patchbay` sempre exclui o PID do Harmony. Assim a voz da chamada nunca entra no stream de áudio do sistema, sem o usuário configurar nada — com um app de voz separado (Discord, Mumble), ele teria de lembrar de excluí-lo.

## Problema que resolve
No Linux, o portal de ScreenCast do Wayland entrega só vídeo. Durante anos o Discord não transmitia áudio do sistema no Linux (o cliente oficial passou a oferecer "compartilhar áudio do sistema" no Linux/Wayland a partir de nov/2024, sem detalhes públicos da implementação). A solução aberta e documentada é a do Vesktop com a biblioteca venmic: criar um microfone virtual no PipeWire, ligar a ele as saídas dos apps escolhidos e usar esse microfone como faixa de áudio do stream. O Harmony adota essa abordagem.

## Escopo da v1
- Transmitir tela ou janela em Wayland (via portal) e X11 (portal ou XShm), até 1080p/30 fps (60 opcional), latência alvo < 300 ms.
- Áudio: "Sem áudio", "Todo o sistema (exceto Harmony)" ou "Apps específicos". Estéreo, sem eco.
- Chat de voz entre todos (até 5 pessoas): mudo, volume por pessoa, indicador de quem fala. A voz nunca entra no stream de áudio do sistema.
- Um app só (Criar uma sala / Entrar numa sala), aberto pelo esquema `harmony://`.
- Salas por link de convite; até 5 pessoas (quem abriu + 4); conexão sempre direta entre os computadores (sem relay TURN).
- Chat de texto na sala (v0.4), com imagens e arquivos até 25 MB (v0.6), direto entre os computadores por canal de dados do WebRTC. Só recebe quem está na sala; nada é guardado (sem histórico, nem para quem entra depois).
- Qualquer participante transmite a tela (v0.5); várias transmissões ao mesmo tempo; cada pessoa escolhe quais assistir (assistir é opcional e só então custa rede e CPU).
- Fora do escopo: contas, gravação/histórico, mensagens para quem está fora da sala, mais de 5 pessoas por sala, player web/navegador, app para Windows/macOS, controle remoto.

## Arquitetura
```
SALA = até 5 participantes iguais (quem criou a sala hospeda a sinalização + túnel)

Malha permanente: cada par de participantes tem UMA conexão (pipeline "harmony-room")
  [Microfone] → webrtcdsp → Opus voz (faixa própria, 2 sentidos)
  + canais de dados "chat" (texto, avisos de arquivo) e "files" (bytes dos arquivos)
  Vozes recebidas → nó de saída do próprio Harmony (fora de qualquer transmissão)

Transmissão (qualquer participante, várias ao mesmo tempo), estrela a partir de quem transmite:
  [Tela/janela] → Portal ScreenCast (fd + node id) ─┐
  [Apps com som] → audio-patchbay (nó virtual,      ├→ UM encoder H.264 + Opus do sistema
                   exclui PID do Harmony) ──────────┘   → tee após o payloader → webrtcbin
  própria para cada pessoa que escolheu assistir (aberta e fechada sob demanda, sem
  renegociar a conexão da malha)

Quem assiste (um pipeline "harmony-watch-<id>" por transmissão assistida):
  webrtcbin → vah264dec → gtk4paintablesink (destaque ou miniatura)
            → opusdec → volume → pipewiresink (áudio da transmissão, volume próprio)

Todos ⇄ servidor de sinalização (WebSocket), só para se apresentarem. STUN público só para descobrir o IP público. Mídia nunca passa por servidor algum: sem conexão direta, não há conexão.
```

## Decisões técnicas (já tomadas — não reabrir sem motivo)
| Área | Decisão |
| --- | --- |
| Linguagem | Rust em tudo (núcleo, app, servidor) |
| Mídia/WebRTC | GStreamer 1.24+ via `gstreamer-rs`, elemento `webrtcbin`, envio e recepção |
| Portal | crate `ashpd`; guardar `restore_token` |
| Áudio | crate `pipewire` (libpipewire); nó `Audio/Source/Virtual` chamado `harmony-share`, 48 kHz, estéreo, F32 |
| UI | GTK4 + libadwaita via `gtk4-rs`; vídeo recebido com `gtk4paintablesink` (gst-plugins-rs), linkado no binário pelo crate `gst-plugin-gtk4` (não há pacote confirmado no Ubuntu 24.04). Base mínima: GTK 4.14 e libadwaita 1.5 (Ubuntu 24.04). Motivo: o app desenha o vídeo, e o sink entrega direto à janela, sem depender do WebRTC de uma webview (instável no WebKitGTK). Tauri foi descartado por isso |
| Abertura por link | Esquema `harmony://<host>/s/<id>` registrado no `.desktop` (`MimeType=x-scheme-handler/harmony`): o mesmo endereço do convite com outro esquema, porque o endereço do túnel muda a cada sala e o app precisa saber onde ela está (decisão de 2026-12-07; antes era `harmony://sala/<id>`, sem servidor, ainda aceito). O app usa `wss://<host>/ws`, ou `ws://` quando o host é a própria máquina. Convite sempre em `https://<host>/s/<id>`: página estática que monta o link `harmony://` no navegador a partir do próprio endereço (atrás do túnel o servidor só vê `localhost`), redireciona para ele e mostra como instalar o app (não toca mídia) |
| Sinalização | `axum` + WebSocket + `tokio`; serve também a página estática de convite |
| TURN/STUN | Sem TURN: a mídia só trafega direto entre os computadores (decisão de 2026-12-07; custo: sem conexão quando os NATs dos dois lados são simétricos/restritivos). STUN público configurável (padrão `stun:stun.l.google.com:19302`). O suporte a TURN (credenciais REST, coturn) continua no código, desligado; só é ativado se essa decisão for revista |
| Hospedagem da sinalização | Qualquer host com WebSocket. Sem conta: servidor na máquina do host exposto por Cloudflare Quick Tunnel (`cloudflared tunnel --url http://localhost:8080`, endereço muda a cada uso); o app sobe os dois sozinho ao criar a sala e o host se conecta ao servidor local, não pelo túnel. O DNS de um endereço novo pode levar ~1 min para resolver (cache negativo do provedor), então o cliente tenta conectar por até 90 s. STUN padrão no servidor quando `HARMONY_STUN_URLS` não está definida. O servidor subido pelo app só aceita abrir a sala de quem tem a chave (`HARMONY_HOST_KEY`) e morre junto com o app. Com conta: plano grátis do Render (dorme após 15 min parado) |
| Vídeo | H.264 Constrained Baseline; encoders: `vah264enc` → `nvcudah264enc` (GStreamer 1.24: lá o `nvh264enc` só tem presets legados, recusados pelos drivers atuais) → `nvh264enc` → `x264enc tune=zerolatency speed-preset=veryfast`, escolhidos por um teste real de codificação (o plugin instalado não garante que o encoder funcione); 2,5–6 Mbps por transmissão, GOP 2 s, sem B-frames. Um encoder por transmissão, compartilhado por todos os espectadores (`tee` depois do payloader; decisão de 2026-12-08, antes era um encoder por espectador): o custo de quem transmite não cresce com o número de espectadores, e nenhum encoder é destruído no meio da transmissão (destruir uma sessão NVENC com outra ativa derrubava o app no driver NVIDIA 620.85). Custo: a mesma taxa para todos; um pedido de quadro-chave (PLI) de um espectador gera quadro-chave para todos. Um `valve` para o encoder quando ninguém assiste |
| Recepção no app | Só H.264 e Opus, em cadeias fixas (sem `decodebin`); outro formato negociado é descartado. Decoders: `vah264dec` → `nvh264dec` → `avdec_h264`; `latency` do `webrtcbin` em 150 ms (decisão de 2026-12-08, antes 50–100 ms): dá tempo para pedir de novo um pacote de vídeo perdido (NACK, reenviado por RTX; só no vídeo, o áudio usa o FEC do Opus) antes da hora do quadro; custo: ~75 ms a mais de atraso, ainda abaixo da meta de 300 ms. Perda que a retransmissão não cobre: o `rtph264depay` pede um quadro-chave na hora (PLI) e segura a última imagem boa até ele chegar (`request-keyframe`, `wait-for-keyframe`), em vez de desenhar pedaços de quadros antigos |
| Áudio do sistema | Opus 48 kHz estéreo, 128 kbps, `audio-type=generic`, frame 20 ms, FEC ligado, DTX desligado; SDP com `stereo=1;sprop-stereo=1;maxaveragebitrate=128000` |
| Processamento do áudio do sistema | AEC, supressão de ruído e AGC sempre DESLIGADOS |
| Voz | Opus 48 kHz mono, 32 kbps, `audio-type=voice`, frame 20 ms, FEC e DTX ligados; faixa separada da do áudio do sistema no SDP |
| Processamento da voz | `webrtcdsp` (AEC, ruído, AGC) com `webrtcechoprobe` na saída de voz. Opcional: o Ubuntu 24.04 (e o Zorin 18) não empacota o plugin `webrtcdsp`, e o AppImage gerado lá também fica sem ele; sem o plugin, a voz funciona sem cancelamento de eco nem redução de ruído (aviso no log e em `harmony --check`) |
| Topologia | Desde a v0.5 (decisão de 2026-12-08): malha permanente entre todos com voz + canais de dados `chat` e `files` (quem já estava na sala oferece a quem chega), e uma estrela por transmissão, só com quem escolheu assistir (quem transmite oferece). Antes (até a v0.4): estrela do host para vídeo/áudio/voz + malha só de voz entre espectadores |
| Chat de texto e mídia | Canal de dados do WebRTC (SCTP sobre DTLS, plugin `sctp`) na conexão da malha, nunca pela sinalização (o chat continua se o servidor cair). Texto chega a todos os conectados; imagens e arquivos até 25 MB em pedaços, com prévia de imagem e salvamento só por clique (nunca abrir automaticamente). Sem histórico guardado |
| Segurança | DTLS-SRTP (padrão WebRTC); id de sala aleatório de 128 bits |
| Distribuição | AppImage; sem Flatpak (decisão de 2026-12-12: saiu dos objetivos; o AppImage já cobre quem não quer instalar); pacotes nativos `.deb` (Ubuntu 24.04+/Zorin 18+) e `PKGBUILD` (Arch) desde a v0.1.1. AppImage antecipado para a v0.3.3 (decisão de 2026-12-07: quem assiste não precisa instalar nada): gerado num Ubuntu 24.04 (`packaging/appimage/`), exige glibc 2.39+; leva GStreamer só com os plugins usados (inclusive o `app`, cujos `appsrc`/`appsink` o `webrtcbin` usa nos canais de dados: sem ele o chat derruba a conexão), GTK4/libadwaita, `cloudflared` e o NSS do Ubuntu (a `libsrtp2` de lá cifra com ele; o NSS de outra distribuição não inicia o SRTP); usa do sistema glibc, drivers gráficos, `libva` e `libpipewire`; na primeira execução registra o `.desktop` e o `harmony://` em `~/.local/share` apontando para o arquivo, com o ícone pelo caminho do SVG (pelo nome, um `icon-theme.cache` antigo nos ícones do usuário escondia o ícone e o GNOME mostrava um genérico). O AppImage roda em X11 (`GDK_BACKEND=x11` do plugin GTK), onde o GNOME acha o app primeiro pelo `WM_CLASS`: por isso o app usa o ID (`io.github.harmony.Harmony`) como nome do programa, e o `.desktop` (que chama `/usr/bin/harmony` pelo caminho, porque o `harmony` do AUR fica em `/usr/local/bin`, antes no PATH) tem `StartupWMClass` igual (antes era `AppRun.wrapped`; decisão de 2026-12-12). A janela também leva o próprio ícone (`gtk::Window::set_default_icon_name`, achado no tema: `usr/share/icons` dentro do AppImage, `/usr/share/icons` nos pacotes), que o GNOME usa quando não liga a janela a um `.desktop` (antes aparecia uma engrenagem na barra de tarefas) |

## Módulo audio-patchbay (núcleo do diferencial)
1. Criar o nó virtual `harmony-share` ao iniciar a transmissão.
2. Escutar o registry do PipeWire para nós `Stream/Output/Audio` que aparecem e somem.
3. Para cada nó que casar com as regras, linkar `output_FL/FR` → `input_FL/FR` do nó virtual (app mono: mesma porta nos dois canais). O link é adicional: o som continua nos alto-falantes.
4. Pipeline lê `pipewiresrc target-object=harmony-share`.
5. Ao parar, remover links e nó.
6. Religar automaticamente nós que reaparecem (troca de faixa/dispositivo).

Regras (modelo do endpoint `/link` do venmic):
```json
{
  "include": [{ "application.process.binary": "firefox" }],
  "exclude": [{ "application.process.id": "<pid do Harmony>" }],
  "ignore_devices": true
}
```
- Só `include`: liga apenas os que casam. Só `exclude`: liga todos menos os excluídos ("todo o sistema").
- O PID do próprio Harmony está sempre no `exclude`. Também fica de fora qualquer stream com a propriedade `harmony.stream` (áudio da transmissão e vozes tocados pelo Harmony), mesmo vindo de outro processo do Harmony na mesma máquina.
- `ignore_devices: true` ignora monitores de placas de som.
- Flatpak: casar também por `application.name` e `pipewire.access.portal.app_id`.
- Fallback quando o patchbay falha: captura do monitor do sink padrão (`pipewiresrc stream.capture.sink=true`), só modo "todo o sistema", com aviso de vazamento.
- Implementação: thread própria com o laço do PipeWire (crate `pipewire`, que exige clang/libclang para compilar); nó criado pela factory `adapter` com `support.null-audio-sink`, links pela `link-factory`, ambos com `object.linger=false` (somem se o app cair). `crates/media/src/system_audio.rs` escolhe entre patchbay e fallback para o CLI e o app.

## Chat de voz
- Malha: cada participante tem uma conexão com cada outro. Com 5 pessoas, cada uma envia 4 fluxos de 32 kbps (~128 kbps de subida).
- App, microfone: `pipewiresrc` (source padrão ou escolhido) → `webrtcdsp` → `opusenc` (voz) → faixa de voz em cada `webrtcbin`.
- App, vozes recebidas: `opusdec` por participante → `volume` (por pessoa) → `audiomixer` → `webrtcechoprobe` → `pipewiresink` com `media.role=Communication` e `harmony.stream=voice`.
- Exclusão do stream: regra fixa por PID do Harmony no `audio-patchbay`; `harmony.stream=voice` é a segunda checagem. Voz nunca passa por `harmony-share`; áudio do sistema nunca passa pela faixa de voz.
- Entrar sem microfone é permitido (só ouvir).
- Controles: mudo (atalho global via portal `GlobalShortcuts` quando houver), volume por pessoa, indicador de quem fala calculado localmente pelo nível, estado de mudo enviado pela sinalização (`mute`).
- Implementação (`crates/media/src/voice.rs`): faixa de voz com payload type 98 (o áudio do sistema usa 97), o que separa as duas na recepção. Quem oferece a conexão pede um pad `sendrecv` (ou um transceiver `recvonly`, sem microfone); quem responde marca o transceiver da linha de voz como `sendrecv` e pede o pad `sink_<mline>`. Na oferta da malha, a faixa de voz vem antes do canal `chat` (m-line 0); com outra ordem, o `webrtcbin` não reconhece a voz que volta. Quem responde acha o transceiver pela propriedade `mlineindex`; no GStreamer 1.24 (Ubuntu 24.04, AppImage) ele ainda não existe nessa hora (só nasce ao criar a resposta), e pedir o pad `sink_<mline>` o cria já `sendrecv` naquela linha. O microfone é misturado com silêncio, para a faixa ter dados mesmo sem microfone: o `webrtcbin` só negocia depois que todas as faixas têm caps. Os pipelines usam o relógio do sistema, porque o `pipewiresink` viraria o relógio e só anda quando há som. O estado de mudo é reenviado quando alguém entra (o servidor não guarda `mute`).

## Chat de texto, imagens e arquivos
- Dois canais de dados (ordenados, confiáveis) na conexão da malha entre cada par: `chat` (texto e avisos de arquivo) e, desde a v0.6, `files` (os bytes dos arquivos, para um arquivo grande nunca atrasar uma mensagem). Quem oferece a conexão cria os dois antes da primeira oferta (com o `webrtcbin` em READY: em NULL ele recusa o canal), depois de ligar o tratador de `on-negotiation-needed`; quem responde o recebe por `on-data-channel`.
- Mensagens no canal `chat` (`crates/protocol/src/chat.rs`): JSON com campo `type`.
  - `{"type":"text","text":"..."}`: texto de 1 a 2000 caracteres, sem espaços nas pontas e sem caracteres de controle (exceto quebra de linha e tabulação).
  - `{"type":"file","id":7,"name":"foto.png","size":1234,"image":true,"video":false}`: aviso de um arquivo de 1 byte a 25 MB; `id` é de quem envia; `image` e `video` são só dicas (quem recebe confere os bytes); sem `video`, vale `false`. O nome chega limpo: só a última parte do caminho, sem caracteres de controle nem de direção do texto, até 120 caracteres (fica o fim, com a extensão).
  - `{"type":"file-request","id":7}`: quem quer o arquivo pede; `{"type":"file-gone","id":7}`: quem enviou não o tem mais.
  - `{"type":"profile","bio":"...","color":16743962,"avatar":{"id":3,"size":51234,"sha256":"..."},"banner":null}` (desde a v1.1): o perfil de quem envia (ver "Perfil" abaixo). Vai a cada um quando os dois canais com ele abrem (`ChatIncoming::Ready`) e a todos quando muda. Versões antigas ignoram a mensagem.
  - Quem recebe valida tudo de novo e descarta o que não passar.
- Canal `files`: mensagens binárias com o `id` (4 bytes, big endian) e até 16 KB do arquivo, em ordem. Bytes que ninguém pediu, ou além do tamanho anunciado, são descartados.
- Arquivos (`crates/media/src/chat.rs`): só vai a quem pede. Quem envia guarda os 20 últimos arquivos (até 200 MB) enquanto está na sala, inclusive depois de reconectar, e envia a no máximo 1 MB/s somando todos os envios (8 Mbit/s, para não picotar voz nem transmissão), com no máximo 256 KB esperando em cada canal (`buffered-amount`, acordado por `on-buffered-amount-low`). Quem recebe baixa até 100 MB ao mesmo tempo; o download falha se quem enviou sair. 25 MB levam uns 25 s.
- Cada participante manda a mensagem direto a todos com canal aberto; nada passa pelo servidor nem fica guardado. Quem entra depois não vê as mensagens anteriores. Se ninguém estava conectado, o app avisa que ninguém recebeu.
- Imagens: PNG, JPEG, GIF (só o primeiro quadro) e WebP (se o sistema tiver o carregador), reconhecidas pelo cabeçalho, nunca pelo nome (`crates/protocol/src/image.rs`), e só até 16384 px de lado e 40 megapixels, para uma imagem pequena que vira gigabytes ao abrir nunca ser decodificada. A decodificação roda fora da linha principal (`gio::spawn_blocking`). O que não passar vira arquivo para salvar.
- Vídeos (desde 2026-12-11): MP4/MOV e WebM/MKV, reconhecidos pelo cabeçalho (`crates/media/src/clip.rs`), baixam só no clique (são maiores, e decodificar vídeo de terceiros expõe mais código que uma imagem). Quem envia marca o aviso do arquivo com `video: true` (campo opcional: versões sem ele são lidas como `false`); antes de baixar, o vídeo aparece como um quadro escuro com botão de play, nome e tamanho, e o clique baixa e já toca. A marca é só dica: quem recebe confere os bytes antes de tocar. Depois de baixado, o vídeo toca na própria conversa: primeira imagem com barra (tocar/pausar, posição, tempo, som, ampliar) e um diálogo maior com "Salvar" mostrando os mesmos quadros (`apps/desktop/src/clip_view.rs`). Toca direto da memória (`playbin` lendo de um `appsrc` em acesso aleatório; nada vai para o disco), com a imagem num `gtk4paintablesink`. O som sai por `pulsesink` marcado `harmony.stream=clip` (nunca entra numa transmissão), não por `pipewiresink`: um vídeo fica pausado por muito tempo, e um `pipewiresink` pausado trava o laço do PipeWire que todos os `pipewiresink` do processo dividem, parando vozes e sons da interface. Sem `pulsesink`, o vídeo toca sem som. Sem o decodificador, o cartão volta com "Salvar" e um aviso.
- Prévias (imagem e vídeo) têm largura e altura dadas pelo app (até 360 × 260, proporção mantida), nunca pelo tamanho natural da imagem: a lista daria à imagem toda a altura sobrando, e ela encolheria conforme chegam mensagens.
- No app (`apps/desktop/src/chat_panel.rs`): texto sem marcação; mensagens seguidas da mesma pessoa agrupadas. Enviar: botão de anexo (vários arquivos), arrastar para o chat ou Ctrl+V com uma imagem (sem texto) na área de transferência, que vai como `imagem.png`. Receber: imagens baixam sozinhas e aparecem como prévia (clicar abre grande, com "Salvar"); outros arquivos viram um cartão com "Baixar", barra de progresso e depois "Salvar" (diálogo de salvar do sistema). Nada é aberto nem salvo sozinho. A conversa fica colada no fim enquanto ninguém sobe a rolagem.
- Implementação: `crates/media/src/chat.rs` (canais por par, abertos por `crates/media/src/mesh.rs`), `SessionControl::SendChat`/`SendFile`/`RequestFile` e `ChatEvent` em `session.rs`. No CLI, cada linha digitada é uma mensagem, `/arquivo <caminho>` envia um arquivo e `harmony-recv --save-files <pasta>` baixa todos os arquivos para a pasta.

## Captura de vídeo
1. Detectar sessão por `XDG_SESSION_TYPE`.
2. Portal: `CreateSession` → `SelectSources` (monitor ou janela, cursor embutido) → `Start` → `OpenPipeWireRemote`.
3. `pipewiresrc fd=<fd> path=<node_id>`, preferindo DMA-BUF quando houver encoder por hardware.
4. X11 sem portal: `ximagesrc use-damage=false`.
5. Escalar para no máximo 1920×1080 e limitar fps antes do encoder.
6. A captura negocia com o compositor pixels quadrados e pelo menos o tamanho da tela informado pelo portal (`capture_caps` em `crates/media/src/sender.rs`); a redução acontece só no nosso pipeline, nunca no compositor. Decisão de 2026-12-12: sem isso, o `videoscale` repassava o limite de saída para trás e o `pipewiresrc` oferecia "até 1280×720" ao compositor numa tela maior; o GNOME 46 (mutter 46.2) caía (`segfault` na cópia do quadro) e levava a sessão inteira, sempre que a tela precisava ser reduzida. O KDE aceitava. "Pelo menos", não "exatamente": com escala fracionada o quadro pode vir maior que o tamanho do portal.
7. Parar pelo sistema (botão de parar compartilhamento na barra do GNOME, bandeja do KDE) encerra a transmissão como "Parar de transmitir", sem aviso de erro: o compositor remove o nó da captura e o `pipewiresrc` (chamado `screen` no pipeline, `SCREEN_SOURCE`) para com "stream error: target not found". Erro ou fim vindos dele só vão para o log; erros de outras partes (encoder, áudio) continuam aparecendo.

## Protocolo de sinalização (JSON, campo `type`)
Desde a v0.5 (decisão de 2026-12-08): sala de participantes iguais. `host` é só quem abriu a sala (e hospeda a sinalização e o túnel); `guest` é quem entrou pelo link. Os dois conversam, mandam mensagens e transmitem do mesmo jeito.

| type | Direção | Campos |
| --- | --- | --- |
| `join` | cliente → servidor | `room`, `role` (`host`/`guest`), `name` |
| `joined` | servidor → cliente | `peerId`, `iceServers`, `peers` (`peerId`, `name`, `role`) |
| `peer-joined` / `peer-left` | servidor → todos na sala | `peerId`, `name` |
| `offer` | par → par (via servidor) | `to`, `sdp`, `stream` (opcional) |
| `answer` | par → par | `to`, `sdp`, `stream` (opcional) |
| `candidate` | ambos | `to`, `candidate`, `sdpMid`, `sdpMLineIndex`, `stream` (opcional) |
| `mute` | par → todos (via servidor) | `muted` (booleano) |
| `sharing` | par → todos (via servidor) | `sharing` (booleano): começou ou parou de transmitir |
| `watch` | par → par (via servidor) | `to`, `watching` (booleano): quer (ou não quer mais) assistir à transmissão de `to` |
| `room-closed` | servidor → guests | `reason` |
| `error` | servidor → cliente | `code` (`invalid-message`, `invalid-name`, `not-joined`, `already-joined`, `room-not-found`, `room-exists`, `room-full`, `unknown-peer`), `message` |

Duas conexões possíveis entre cada par:
- **Malha** (sem `stream`): voz + canais de dados `chat` e `files`, entre todos. Quem já estava na sala cria a oferta para quem chega (evita glare).
- **Transmissão** (`stream` = `peerId` de quem transmite): vídeo + áudio do sistema, só de ida. Quem quer assistir manda `watch` com `watching=true`, e quem transmite cria a oferta; `watching=false`, o fim da transmissão ou a falha do ICE a fecham. Duas pessoas podem assistir uma à outra ao mesmo tempo: o `stream` diz de qual transmissão é cada conexão.

Regras: trickle ICE; sala morre quando o host sai. O servidor entrega `offer`/`answer`/`candidate`/`watch` trocando `to` por `from` (o `stream` passa igual), e `mute`/`sharing` com `from`. O servidor não guarda `mute` nem `sharing`: cada participante os reenvia quando alguém entra. O cliente manda um ping WebSocket a cada 30 s: o túnel da Cloudflare fecha WebSockets parados há ~100 s, e sem o ping cada guest "saía" da sala uns 2 min depois da última mensagem, derrubando as conexões. Só o host cria a sala (`join` com `role=host`); até 4 guests; `peerId` é numérico, atribuído pelo servidor; `name` tem de 1 a 32 caracteres. Implementação de referência: `crates/protocol`.

Ciclo de vida (decisão de 2026-12-07): a sinalização só é necessária para montar conexões. Depois que um par conecta, a queda do servidor não interrompe a mídia; só impede entradas novas. O fim de uma conexão é detectado pelo próprio ICE (`Failed`, ~30 s após o outro lado sumir sem aviso). Um participante encerra quando fica sem ninguém conectado e sem sinalização. Reconexão (decisão de 2026-12-08): quando a conexão da malha de um guest com o host cai depois de ter aberto (troca de IP, Wi-Fi, roteador reiniciado, suspensão), o app do guest sai da sala (fecha o WebSocket, para o servidor avisar `peer-left` na hora) e entra de novo pelo mesmo link, como um par novo, por até 2 min; mudo, volumes, a própria transmissão e as transmissões que assistia continuam (pede de novo cada uma que ainda estiver no ar). Uma transmissão assistida que cai sozinha é pedida de novo na hora, se quem transmite ainda anuncia `sharing`. Dados de uma sessão anterior não servem para reconectar sem sinalização: as portas abertas no NAT e as credenciais ICE valem só para aquela conexão. O convite `https://<host>/s/<id>` também indica o servidor: o app deriva `wss://<host>/ws` dele, então basta mandar um link.

## Perfil (v1.1, desde 2026-12-14)
- Foto, fundo (banner), cor do cartão (`0xRRGGBB`) e "sobre você" (até 190 caracteres, no máximo duas quebras de linha seguidas). Sem conta: fica no computador, em `$XDG_CONFIG_HOME/harmony/profile/` (`profile.ini` com texto e cor; arquivos `avatar` e `banner`), e vai direto a quem está na sala. Ninguém é dono de um nome ou de uma foto (qualquer um pode copiar o perfil de outro); entre amigos, aceito. Status ("jogando…") fica para depois.
- Imagens (`crates/protocol/src/profile.rs`): só PNG, JPEG e GIF, reconhecidos pelo cabeçalho. Foto até 10 MB e 1024 × 1024; fundo até 15 MB e 2048 × 1024 (decisão de 2026-12-14: limites altos porque GIF animado pesa; imagem parada fica bem menor ao ser escolhida); animação até 2000 quadros (`gif_frames` conta sem decodificar). Memória não é o limite: o gdk-pixbuf guarda os quadros do GIF comprimidos e monta cada um na hora (medido: GIF de 498 × 498 com 200 quadros ocupa uns 6 MB tocando). O custo é de rede: as imagens dividem com os arquivos do chat o 1 MB/s de envio, então um perfil com foto e fundo de 10 + 15 MB leva uns 25 s para chegar a cada pessoa que entra (uma vez por sessão; quem sai e volta não baixa de novo). WebP animado ficou de fora por decisão do usuário (mais complexidade, pouco ganho).
- Ao escolher (`apps/desktop/src/profile.rs`): imagem parada é cortada no meio e reduzida (foto quadrada de 512 px, fundo 5:2 de 1200 px, nunca aumentada), em JPEG (ou PNG se tiver transparência), respeitando a orientação EXIF; GIF animado vai como está, se couber nos limites (senão o editor diz por quê).
- Envio (`crates/media/src/profile.rs`): as imagens não vão na mensagem; vão como arquivos do chat, fixos no `Outbox` (não saem para dar lugar a outros arquivos) e anunciados com `id`, tamanho e SHA-256. Quem recebe pede só o que não tem, confere o hash e os limites, e guarda por hash durante a sessão (quem sai e volta não manda de novo). Os pedidos e o progresso dessas imagens não aparecem no chat.
- No app (`apps/desktop/src/faces.rs`): a foto substitui a inicial em todo avatar (barra lateral, barra de baixo, chat, tela inicial); um registro guarda os avatares na tela, então foto ou nome que chega muda todos de uma vez. Clicar no avatar (ou no nome no chat) abre o cartão do perfil; na tela inicial, o avatar e o botão de lápis abrem o editor; na sala, o próprio cartão tem "Editar perfil" (o nome não muda dentro da sala), que aplica as mudanças na hora (enviadas à sala 0,6 s depois da última). A cor pinta o cartão e, desde 2026-12-14, também o fundo do avatar sem foto, o nome no chat e o contorno de quem fala (verde para quem não escolheu cor; sem cor, o avatar e o nome seguem a paleta da sala, ou o destaque para si mesmo). No nome e no contorno, cores escuras demais são clareadas só o necessário para chegar a ~4,5:1 de contraste com o fundo (`widgets::readable`); o texto sobre o avatar é escuro ou branco, o que contrastar mais (`widgets::text_on`). São classes `harmony-tint-RRGGBB` criadas na hora (`faces::color_class`), num provedor de CSS de prioridade acima do `style.css`, por isso vencem a paleta.
- GIF animado: um `gdk::Paintable` próprio, compartilhado por todos os lugares onde aparece, que monta cada quadro na hora (`gdk-pixbuf`), sem guardar todos na memória, e pausa enquanto nenhuma janela do Harmony está em primeiro plano. Opção "Fotos animadas só se mexem quando a pessoa fala" (menu da engrenagem, seção "Fotos"; desligada por padrão; desde 2026-12-14): escolha de quem assiste, sem mudar o protocolo, e só para as miniaturas da barra lateral da sala (lista "Na sala" e a própria barra embaixo); o cartão do perfil, o chat, a tela inicial e o editor animam sempre. Cada foto animada tem duas cópias da animação (`Face::voice_avatar`, `Animated::twin`), cada uma com seu tempo; a da barra lateral anda com o mesmo sinal de voz que acende o contorno verde e, quando a pessoa se cala, volta ao primeiro quadro e fica parada ali (ao falar de novo, recomeça do início). Guardada em `settings.ini`, grupo `[look]`, chave `animate-only-speaking`. Fotos e fundos aparecem num widget de tamanho fixo que preenche o espaço cortando as bordas (`Cover`), nunca pelo tamanho natural da imagem.

## Estrutura do repositório
```
harmony/
├── crates/
│   ├── capture/          # portal ScreenCast (ashpd) + fallback X11
│   ├── audio-patchbay/   # nó virtual PipeWire, regras include/exclude, links
│   ├── media/            # pipelines GStreamer de envio e recepção, voz
│   └── protocol/         # tipos das mensagens de sinalização (serde)
├── apps/
│   ├── desktop/          # GTK4 + libadwaita: transmitir e assistir
│   └── signaling/        # servidor axum + página estática de convite
├── deploy/               # Dockerfile da sinalização (Render ou outro host)
└── packaging/            # instaladores nativos: deb/Dockerfile, arch/PKGBUILD
```

## Interface (app GTK4)
- Visual (desde 2026-12-11): escuro, com laranja do Vex como cor de destaque, seguindo o design "Harmony — telas" (artefato do Claude) no que o app já faz. Cores e classes em `apps/desktop/data/style.css` (embutido no binário; só o que o GTK 4.14 entende, sem variáveis CSS); avatares, rótulos e botões comuns em `apps/desktop/src/widgets.rs`. Avatar é a inicial do nome numa cor por pessoa (a sua é laranja); anel verde em quem fala. Do design ficaram de fora o que o app não faz: várias salas, código/senha/limite de sala, clipes, figurinhas, emojis, reações, busca, ping por pessoa e aprovação de entrada (anexos entram na v0.6).
- Tela inicial (`window.rs`): um cartão com o seu nome, o microfone (ou só ouvir) e, lado a lado (empilhados em janela estreita), "Entrar numa sala" (link do convite) e "Criar sala". O app também abre pelo link `harmony://`: a tela inicial vem com o link preenchido, e a sala só abre no clique em "Entrar".
- Sala (`apps/desktop/src/room_page.rs`, igual para todos): à esquerda, a barra lateral (`voice_panel.rs`) com o nome da sala e "Convidar" (diálogo com o link e "Copiar"; no modo desenvolvedor (F1 liga e desliga até fechar o app; `HARMONY_DEV=1` liga desde a abertura), para quem abriu a sala pelo túnel, também o link "Nesta máquina", `http://127.0.0.1:<porta>/s/<id>`, que entra sem passar pela internet, para testar com outra janela), quem está na sala (quem fala, microfone desligado, "AO VIVO"; clicar numa pessoa abre o volume da voz dela na própria linha), o resumo da conexão, Sair, "Transmitir tela" e, embaixo, o seu nome com o botão do microfone. Em janela estreita a barra lateral vira um painel que se abre por um botão. À direita, o chat da sala, com imagens e arquivos; acima dele, só enquanto alguém transmite, o palco: a transmissão em destaque (com "AO VIVO", nome, volume do som, parar de assistir e tela cheia) e, com mais de uma transmissão, uma miniatura por pessoa ao lado (clicar assiste e destaca). O palco se redimensiona pelo divisor e se recolhe por "Recolher". Tela cheia mostra só o vídeo (controles somem com o ponteiro parado; mensagens chegam como aviso) e sai sozinha se a transmissão acabar. "Transmitir tela" abre um diálogo com resolução 720p/1080p e áudio: nenhum / todo o computador / apps específicos com lista viva via `application.name` e `application.icon_name`; depois o seletor do portal. Transmitindo, o botão vira "Transmitindo" (painel com o áudio ao vivo e "Parar de transmitir") e mostra quem assiste. Convidar e Transmitindo são `adw::Dialog` desenhados dentro da janela, não popovers: no Wayland o popover é uma superfície à parte, e com uma lista suspensa dentro (microfone, som) deixava de fechar ao clicar fora e ficava por cima de outras janelas.
- Faixa (`adw::Banner`) para estados da conexão: entrando, instável, reconectando, sala fora da internet.
- Sons da interface (`apps/desktop/src/sounds.rs`, arquivos em `apps/desktop/data/sounds/`, embutidos no binário): você entrou, reconectou, a conexão caiu, alguém entrou ou saiu, mensagem recebida, microfone ligado/desligado, transmissão começou/terminou (só quando muda: `sharing` é reenviado a cada entrada). Tocados por `crates/media/src/sound.rs` no nó de saída do próprio app (`harmony.stream=sound`), então nunca entram numa transmissão. Sem `media.role=Notification`: o WirePlumber guarda um volume só para todos os sons de notificação, e o KDE o deixa mudo quando os sons de notificação estão desligados, o que calava os sons do Harmony; sem papel, eles têm volume próprio (`media.name=harmony-sound`). Sons já prontos para recursos que ainda não existem: menção, pedido de entrada, clipe salvo, som da transmissão ligado/desligado.
- Menu "Sons" (desde 2026-12-14, `apps/desktop/src/settings.rs`): botão de engrenagem (`preferences-system-symbolic`, desde 2026-12-14; antes um alto-falante) no cabeçalho da tela inicial e da sala, com a música da tela inicial (só quando o app tem uma; liga/desliga e volume), os sons da interface (toca uma amostra ao soltar o controle) e os vídeos do chat; seção "Aparência" (desde 2026-12-14) com a cor de destaque e as fotos animadas; vale na hora, inclusive para o que já está tocando. O volume de cada pessoa na voz continua na barra lateral. Os controles são cúbicos, como os do sistema (metade do controle ≈ 1/8 do volume linear). Guardado em `$XDG_CONFIG_HOME/harmony/settings.ini` (arquivo de chaves do GLib, grupos `[sound]` e `[look]`), escrito meio segundo depois da última mudança; o antigo `home-music-off` (até a 0.6.2) vira `music-on=false` e é apagado. Nada disso muda o volume do sistema nem cria controles novos na lista de sons do desktop.
- Registro do app (desde 2026-12-12, `apps/desktop/src/logfile.rs`): o mesmo log do terminal vai também para `$XDG_STATE_HOME/harmony/harmony.log` (`~/.local/state/harmony/` por padrão), com horário local; ao passar de 2 MB vira `harmony.log.1`, substituindo o anterior, então nunca passa de 4 MB. Só o dono lê (pasta 0700, arquivo 0600): o log tem nomes e links de sala. No modo desenvolvedor, um botão no cabeçalho da tela inicial e da sala (ícone de terminal) abre os últimos 512 KB, com "Atualizar", "Abrir pasta" e "Copiar".
- Música da tela inicial (mecanismo desde 2026-12-12; sem faixa desde 2026-12-14): o app só tem música se, ao compilar, existir `apps/desktop/data/music/home.webm` (Opus em WebM); `apps/desktop/build.rs` embute o arquivo quando ele existe, senão o app compila sem música e o menu "Sons" esconde os controles dela (`sounds::has_home_music`). A faixa usada até a 1.0.0 ("Butterflies | Frutiger aero song", de SAIKNEKY) saiu antes da primeira release pública (decisão de 2026-12-14: licença incerta para distribuir). Com faixa: loop sem emenda enquanto a tela inicial aparece; pausa ao entrar numa sala e continua de onde parou ao voltar. Tocada por `crates/media/src/music.rs`: `playbin` lendo de um `appsrc`, como os vídeos do chat, então não pede plugin novo; perto do fim, o `playbin` recebe a mesma faixa de novo (`about-to-finish`), sem silêncio entre as voltas. Som por `pulsesink` marcado `harmony.stream=music` (nunca entra numa transmissão), volume 0,3 com o controle no máximo. Liga, desliga e volume no menu "Sons" (abaixo). Sem decodificador ou servidor de som, só um aviso no log. Faixa nova: só uma que se possa distribuir (como converter: `apps/desktop/data/music/README.md`).
- Sem o app: a página `https` do link tenta abrir `harmony://` e mostra como instalar (AppImage, `.deb` ou pacote do Arch).
- Erros visíveis: portal negado, PipeWire ausente (oferece fallback), conexão direta impossível (explica que a rede de um dos lados bloqueia P2P e sugere outra rede ou uma VPN como Tailscale), sala encerrada, microfone negado (entra só ouvindo), app não instalado (a página do convite mostra como instalar).

## Riscos conhecidos
- Encoder: resolvido com um encoder compartilhado por transmissão (v0.3.5); simulcast fica para a v2.
- Upload: 4 × 6 Mbps = 24 Mbps por transmissão → assistir é opcional; teto total configurável dividido entre os pares.
- Internet fraca de quem transmite: a taxa é fixa (no app, 4 Mbps em 1080p e 2,5 Mbps em 720p, a opção para rede fraca); se o upload não aguenta, a rede enche, perde pacotes (artefatos, voz picotando) e pode derrubar a conexão. Taxa que se adapta à rede (controle de congestionamento, p. ex. `rtpgccbwe` do gst-plugins-rs) fica para depois da v1.0; com o encoder compartilhado, a taxa teria de seguir o espectador com a pior rede.
- Várias transmissões assistidas ao mesmo tempo: uma decodificação e 2,5–6 Mbps de download cada → decodificação por hardware; a interface destaca uma e as outras só tocam se a pessoa abrir.
- Arquivos no chat ocupam a mesma rede da transmissão → limite de 25 MB, envio em pedaços a no máximo 1 MB/s no total, com controle de fluxo (`buffered-amount`), para não travar voz e vídeo.
- Portais diferem entre GNOME, KDE e wlroots → testar nos três; fallback sem DMA-BUF.
- NAT simétrico/restritivo nos dois lados (algumas operadoras com CGNAT, redes corporativas) → sem TURN, a conexão não fecha. Mitigação: erro claro no app; como alternativa, usar uma VPN P2P (Tailscale). Reativar o TURN exige rever a decisão.
- Som da tela sai no alto-falante e volta pelo microfone → recomendar fone; opção de usar o monitor do sink padrão como referência do `webrtcechoprobe`.
- Malha de voz: até 10 conexões na sala, 128 kbps de subida por pessoa → ok até 5 pessoas; acima disso, voz vai para o SFU da v2.
- Espectador precisa instalar o app (não há player web) → convite sempre em https com instruções de instalação. Windows/macOS ficam sem suporte na v1.

## Roadmap
1. v0.1 — prova de conceito: pipelines GStreamer em linha de comando (`harmony-send` e `harmony-recv` no crate `media`), tela + áudio do sistema de um emissor para um receptor, sinalização mínima.
2. v0.1.1 — instaladores nativos para os testes entre duas máquinas, cuidando das dependências do GStreamer:
   - Zorin OS / Ubuntu: `.deb` gerado com `cargo-deb`, com os plugins em `Depends` (`gstreamer1.0-plugins-good`, `-bad`, `-ugly`, `gstreamer1.0-libav`, `gstreamer1.0-pipewire`, `gstreamer1.0-nice`, `gstreamer1.0-gl`, `gstreamer1.0-x`), compilado dentro de um container Ubuntu 24.04 (`packaging/deb/Dockerfile`) para casar glibc e GStreamer. Exige base Ubuntu 24.04+ (Zorin 18+), pois a 22.04 (Zorin 17) traz GStreamer 1.20 < 1.24; nessa base o Harmony não roda (nem o AppImage, que exige glibc 2.39).
   - Arch Linux: pacote `harmony-p2p` (até a 0.6.2 se chamava `harmony`; decisão de 2026-12-14: o AUR tem outro `harmony`, um tocador de música, e o `yay -Syu` trocou o nosso por ele) com os plugins em `depends` (`gst-plugins-good`, `gst-plugins-bad`, `gst-plugins-ugly`, `gst-libav`, `gst-plugin-pipewire`, `gst-plugin-va`, `libnice`), em `packaging/arch/PKGBUILD`.
   - Instalam os binários da fase atual (`harmony-send`, `harmony-recv`, `harmony-signaling`; depois o `harmony` da v0.1.2) e são atualizados a cada versão.
3. v0.1.2 — janela mínima (decisão de 2026-12-07: antecipa parte da v1.0 para quem não usa terminal; custo: retrabalho na janela quando chegarem o seletor de áudio e a voz). Primeira versão de `apps/desktop` (GTK4 + libadwaita, binário `harmony`), reusando os crates:
   - Transmitir: um botão que sobe a sinalização local e o Cloudflare Quick Tunnel (`cloudflared` instalado à parte; só quem transmite precisa dele), inicia o envio e mostra o link com botão "Copiar" e a lista de espectadores; botão Parar.
   - Assistir: campo para colar o link; vídeo na janela com `gtk4paintablesink`; mensagens de erro da seção Interface.
   - Sem esquema `harmony://`, salas múltiplas nem voz: ficam para a v1.0. Os instaladores da v0.1.1 passam a incluir o `harmony` (`cloudflared` como dependência opcional).
4. v0.2 — `audio-patchbay` com include/exclude e religação automática; no app, modo de áudio e apps escolhidos podem ser trocados durante a transmissão (a faixa de áudio existe sempre que o patchbay funciona; "Sem áudio" é silêncio, para poder ligar depois sem reconectar).
5. v0.3 — chat de voz: malha, `webrtcdsp`, saída de voz marcada e excluída do stream, mudo e volume por pessoa.
6. v0.3.x — AppImage (v0.3.3, antecipado da v1.0); reconexão automática de quem assiste (v0.3.4); encoder compartilhado por transmissão (v0.3.5).
7. v0.4 — chat de texto nas conexões que já existem (decisão de 2026-12-08: a topologia atual já liga todos a todos — host a cada espectador, espectadores entre si —, então o chat não precisa esperar a troca de papéis; custo: a conexão host↔espectador ainda carrega vídeo, e só deixa de carregar na v0.5).
8. v0.5 (feito) — sala de participantes iguais: protocolo sem papéis fixos de host/viewer (exceto quem hospeda a sinalização), malha permanente com voz + chat, e transmissão separada da malha; qualquer participante transmite; várias transmissões ao mesmo tempo; escolher quais assistir (uma em destaque).
9. v0.6 (feito) — imagens (com prévia), vídeos (tocam na conversa) e arquivos até 25 MB no chat.
10. v1.0 (feito em 2026-12-14, versão 1.0.0) — app GTK4 completo (a partir da janela da v0.1.2) que transmite e assiste, abertura pelo link `harmony://`, salas de até 5 pessoas (o AppImage veio antes, na v0.3.3; o `.deb` e o `PKGBUILD` da v0.1.1 continuam como opção nativa).
   - Melhorias de segurança (revisão de 2026-12-08; adiadas por decisão do usuário, entram antes de publicar a v1.0):
     1. Feito em 2026-12-11: o link `harmony://` não entra direto na sala; abre a tela inicial com o link preenchido e um aviso, e só entra no clique em "Entrar" (antes entrava com o microfone padrão ligado e o nome real do sistema; uma página maliciosa poderia levar o app à sala de um estranho). `apps/desktop/src/window.rs`, `build`.
     2. Feito em 2026-12-11, com o visual novo: nomes, links e nomes de apps nunca são lidos como marcação Pango (rótulos sem marcação, `use_markup(false)` em avisos e nas linhas dos apps).
     3. Feito em 2026-12-11: nomes de 1 a 32 caracteres, sem quebra de linha, caracteres de controle nem de direção do texto (U+200E, U+200F, U+202A–U+202E, U+2066–U+2069). Regra única em `crates/protocol` (`valid_name`), usada pelo servidor (`apps/signaling/src/rooms.rs`, recusa com `invalid-name`) e pelo app; quem recebe limpa de novo todo nome vindo do servidor (`display_name`, no cliente de sinalização), porque o servidor roda na máquina de quem abriu a sala. O chat tira os caracteres de direção do texto.
     4. Feito em 2026-12-11: `is_loopback` (`crates/protocol/src/room_id.rs`) lê o endereço inteiro e aceita só `localhost`, IPv4 de loopback (`127.x.x.x`) e `[::1]`, com porta numérica opcional; `127.qualquercoisa.com` e `localhost:80@outro.com` (usuário antes do endereço real) vão por `wss://`, criptografados.
     5. Feito em 2026-12-12 (`apps/signaling/src/ws.rs`, `config.rs`, `rooms.rs`):
        - Só quem tem a chave abre sala: o app gera uma chave a cada sala e a passa ao servidor (`HARMONY_HOST_KEY`); o próprio app conecta em `/ws?key=<chave>`, endereço que nunca entra no convite (que vem de `public_url`) nem no log. Sem a chave, `join` como `host` recebe `room-not-found`; quem vem pelo túnel só entra na sala que existe. Sem `HARMONY_HOST_KEY` (servidor no Render, por exemplo), qualquer um abre sala, como antes.
        - Conexão sem `join` em 10 s é fechada.
        - Fila de saída de 256 mensagens por conexão; leitura e escrita separadas, e uma mensagem que leva mais de 10 s para sair fecha a conexão. Quem não lê o que recebe (ou manda ofertas grandes a si mesmo) é derrubado, em vez de encher a memória do servidor ou ficar na sala travando as mensagens dos outros.
        - No máximo 32 conexões abertas (`503` para as demais).
     6. Feito em 2026-12-14: no build do AppImage (`packaging/appimage/build.sh`) toda ferramenta baixada tem versão e SHA-256 fixos, conferidos com o hash que o GitHub publica de cada arquivo: `linuxdeploy`, `appimagetool` (1.9.1, em vez do "continuous", que muda a cada commit), runtime do AppImage (20251108), os plugins do `linuxdeploy` e o `cloudflared`. Uma cópia em cache que não bate é baixada de novo; um download que não bate para o build. Atualizar uma ferramenta é trocar a versão e o hash juntos. O Rust vem do `rustup` (HTTPS) e os pacotes do Ubuntu são assinados pelo apt.
     7. Feito em 2026-12-12: `harmony-signaling` e `cloudflared` recebem SIGTERM quando o app morre, mesmo morto à força (`PR_SET_PDEATHSIG` em `apps/desktop/src/relay.rs`, `die_with_app`; `libc` e um bloco `unsafe`), para o túnel nunca ficar aberto sem o app. O sinal vem quando a thread que iniciou o filho termina; os filhos nascem nas threads do runtime tokio, que duram o app inteiro.
11. v1.1 (feito em 2026-12-14, versão 1.1.0) — perfil: foto, fundo, cor e "sobre você", com GIF animado (ver "Perfil"). Antes da taxa de vídeo adaptável, por decisão do usuário (essa precisa de um teste maior, com o amigo).
12. Personalização (planejada em 2026-12-14, sem versão definida; o usuário escolhe a ordem):
   1. Feito em 2026-12-14: cor do perfil no nome do chat, no avatar sem foto e no contorno de quem fala (ver "Perfil").
   2. Status "Jogando X", só automático (decisão de 2026-12-14: sem status escrito à mão, que quase ninguém usa entre poucos amigos). Embaixo do nome na barra lateral e no cartão. Campo novo, opcional, na mensagem `profile` (`#[serde(default)]`; versões antigas ignoram).
      - Status automático "Jogando X" (anotado em 2026-12-14), no estilo do Discord; opção para ligar/desligar (revela o que a pessoa roda; vai só a quem está na sala); status escrito à mão tem prioridade. Na barra lateral: ícone + "Jogando X"; no cartão: capa, nome e há quanto tempo.
      - Detecção (sem root, sem internet): a cada 15–30 s, ler `/proc/<pid>/environ` dos processos do próprio usuário procurando `SteamAppId` (a Steam põe em todo jogo que abre, nativo ou Proton). Testado em 2026-12-14 na máquina de dev: 162 de 166 processos do usuário legíveis; os ilegíveis eram de sistema (`systemd`, `kwin_wayland`, `polkit`), que se marcam como não "dumpable". Jogo com anti-cheat que faça o mesmo: cair no nome do executável (`/proc/<pid>/comm`, sempre legível). Só funciona porque o app não é Flatpak (o sandbox esconderia `/proc`). No Wayland não dá para ler títulos de janelas de outros apps.
      - Nome: `steamapps/appmanifest_<id>.acf` (`"name"`), em cada biblioteca listada em `steamapps/libraryfolders.vdf`; Steam em `~/.local/share/Steam` (ou `~/.steam/steam`) ou, em Flatpak, `~/.var/app/com.valvesoftware.Steam/.local/share/Steam`.
      - Imagens, do cache da própria Steam (`appcache/librarycache/<id>/`, formato não documentado e já mudado em 2024; pode faltar a capa): `header.jpg` (460 × 215, capa para o cartão), `<sha1>.jpg` (ícone 32 × 32), `library_600x900.jpg`, `library_hero.jpg`, `logo.png`. Ordem de tentativa: capa → ícone 32 × 32 → `~/.local/share/icons/hicolor/128x128/apps/steam_icon_<id>.png` (só existe se o usuário criou atalho) → nome com ícone genérico de controle. Quem recebe não tem o jogo: as imagens vão como as do perfil (fixas no `Outbox`, com SHA-256; ícone ~1 KB, capa ~30 KB).
      - Depois da Steam: Lutris (nome e capa locais: banco SQLite `pga.db` e pasta `coverart` em `~/.local/share/lutris/`); Heroic guarda sobretudo links de imagens na internet, então lá só o nome.
   3. Som de entrada: áudio curto (até ~5 s) de cada um, tocado para os outros quando a pessoa entra, no lugar do som padrão. Vai como as imagens do perfil (arquivo fixo no `Outbox`, anunciado com SHA-256, guardado por hash), passa pelo volume "Sons da interface" e tem opção para desligar os sons dos outros. Conferir formato e duração pelo cabeçalho antes de tocar, como os vídeos do chat.
   4. Aparência do app, só no próprio computador. Feito em 2026-12-14: cor de destaque no menu da engrenagem (`[look] accent=#rrggbb`; sem a chave, o laranja). O `style.css` só usa o destaque por nome (`@accent_bg_color`, `@accent_fg_color`, `@accent_color`, com `alpha()`/`mix()`), e a escolha redefine essas cores num provedor de prioridade maior (`widgets::set_accent`). Cores nomeadas e não variáveis de CSS: o GTK 4.14 não tem variáveis, e o libadwaita 1.10 ainda calcula as próprias a partir delas (conferido em 2026-12-14 lendo a cor calculada de um `.accent`). Falta: ícone do app escolhido entre alguns prontos ou de um arquivo. Limite a conferir: no Wayland o ícone da barra de tarefas vem do `.desktop` pelo app id, não da janela; trocar o ícone de verdade é reescrever a cópia do `.desktop` e o ícone em `~/.local/share` (como já faz `apps/desktop/src/appimage.rs`); o ícone do pacote instalado em `/usr/share` não muda.
   5. Emojis personalizados: cada pessoa traz alguns GIFs/PNGs pequenos que viram `:nome:` no chat; troca e cache iguais às imagens do perfil; pede seletor de emoji no chat, editor e regras de nome (conflito entre duas pessoas com o mesmo `:nome:`).
   - Fora (decisão de 2026-12-14): soundboard (sons tocados na voz), complexo demais para o ganho.
13. Depois da v1.1 — teste em sessão X11 (captura por `ximagesrc`, sem portal) e em compositores wlroots (Sway, Hyprland) (decisão de 2026-12-14: adiado; o uso atual é KDE e GNOME no Wayland, já testados); `webrtcdsp` no AppImage (decisão de 2026-12-14: adiado; o Ubuntu 24.04 não empacota o plugin, e incluí-lo exige compilá-lo no build, talvez com a `webrtc-audio-processing` 1.x, já que o Ubuntu só tem a 0.3.1; até lá, quem usa o AppImage ou o `.deb` fica sem cancelamento de eco e deve usar fone: sem o plugin, ao entrar na sala com microfone o app avisa por 12 s "Use fone de ouvido…", `harmony_media::voice::echo_cancellation`); sala fixa sem link novo a cada vez (ponto de encontro estável); histórico local opcional; taxa de vídeo que se adapta à rede de quem transmite (controle de congestionamento, ver Riscos).
14. v2 — SFU opcional (LiveKit ou mediasoup) para mais espectadores e voz em grupo maior, simulcast, app/transmissão no Windows (WASAPI loopback).

## Glossário
- **Nó (node)**: qualquer fonte, destino ou stream no grafo do PipeWire.
- **Link**: conexão entre uma porta de saída e uma de entrada no PipeWire.
- **Portal**: API D-Bus do xdg-desktop-portal que pede permissão ao usuário (ScreenCast, GlobalShortcuts).
- **Sinalização**: troca de SDP e candidatos ICE para montar a conexão WebRTC.
- **STUN**: servidor que só informa ao computador o próprio IP público; não toca na mídia.
- **TURN**: relay de mídia quando o P2P falha. Não usado (ver Decisões técnicas).
- **SFU**: servidor que repassa mídia para muitos espectadores (fora da v1).

## Referências
- venmic: https://github.com/Vencord/venmic
- discord-screenaudio (mesma técnica, anterior): https://git.mzhang.io/michael/discord-screenaudio
- Áudio no Discord oficial para Linux (dez/2024): https://gamingonlinux.com/2024/12/looks-like-discord-finally-fixed-linux-screen-and-audio-sharing-with-wayland
- PipeWire: https://pipewire.org/
- Portal ScreenCast: https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.ScreenCast.html
- GStreamer webrtcbin: https://gstreamer.freedesktop.org/documentation/webrtc/index.html
- gtk4paintablesink (gst-plugins-rs): https://gitlab.freedesktop.org/gstreamer/gst-plugins-rs
- coturn: https://github.com/coturn/coturn

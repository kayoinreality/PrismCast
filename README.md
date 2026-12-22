<p align="left">
  <img src="build/icon.svg" alt="PrismCast Studio" width="64" height="64" />
</p>

# PrismCast Studio (`v5.2.1`)

Estúdio de transmissão **100% nativo em Rust (`egui` + `wgpu 30`)** para **Windows e Linux** — **sem Tauri, sem WebView2, sem Electron e sem popups de navegador**. Monta cenas com captura nativa direta de telas, janelas e imagens em saída dupla (**16:9 + 9:16**), transmite simultaneamente para **Twitch, YouTube, Kick, TikTok e RTMP/RTMPS próprio** com controle dinâmico de bitrate (ABR), compartilha a tela em **LAN P2P de baixíssima latência** e entrega recursos de produção profissional — GPU zero-copy, isolamento de áudio por aplicativo, plugins VST3/CLAP, câmera virtual nativa, transições personalizadas e servidor `obs-websocket` v5 para Stream Deck.

---

![PrismCast Studio v5.0 — Estúdio](docs/screenshots/studio.png)

## O que mudou na `v5.2.1`

- **A transmissão volta a sair**: o app testa o encoder com os seus ajustes antes de entrar no ar e troca sozinho quando a placa recusa algo. Se um destino cai, o motivo aparece na tela.
- **Gravações MP4 e MOV com tempo**: o player mostra a duração e deixa avançar. Se o app fechar no meio, o arquivo ainda abre.
- **Um destino com problema não derruba os outros**, e volta sozinho.

## O que mudou na `v5.2.0`

- **Áudio mais limpo e estável**: sem a oscilação de tom que o ajuste de sincronia causava, sem buracos quando o PC engasga e com limitador em cada mixagem.
- **Mesma imagem para todas as saídas**: transmissão, gravação, NDI e câmera virtual dividem o mesmo quadro na memória, e as filas têm limite curto.
- **Opções avançadas no estilo OBS**: ajuste (tune), buffer, look-ahead, ajuste psicovisual, passagens do NVENC, opções personalizadas, gravar ao transmitir e prioridade do processo.
- **Janelas sólidas**: encerrar a live, fechar o app, filtros, áudio avançado, estatísticas, logs e assistentes não deixam mais o palco aparecer atrás do texto.

## O que mudou na `v5.1.1`

- **Gravação volta a funcionar** com o FFmpeg incluso: o app usa o encoder de vídeo da placa (Intel, NVIDIA, AMD) ou o OpenH264, em vez do `libx264` que esse FFmpeg não tem.
- **O app não fecha mais sozinho durante a transmissão**, e a transmissão sai em tempo real mesmo em PCs que não chegam ao fps configurado.
- **9:16 sai em pé** (1080×1920), e o bitrate automático só baixa quando a conexão está realmente congestionada.
- Gravações em MP4 com áudio, WebM sem cortes, desfazer (`Ctrl+Z`) ao mover fontes e outros ajustes na interface.

## O que mudou na `v5.1.0`

- **FFmpeg já vem junto** no instalador, nos pacotes portáteis e no `.deb`; o `.exe` avulso traz o FFmpeg dentro dele.
- **Destinos**: "Conectar" abre o login da Twitch (com o código na tela) ou a página da chave no YouTube, Kick e TikTok; destinos RTMP próprios podem ser removidos; a chave colada volta a ser salva.
- **Paleta e menus foscos**: o palco não aparece mais atrás do texto.

## O que mudou na `v5.0.0` — redesign completo

**A interface é luz branca; o espectro é o sinal.** Fundo preto absoluto, neutros em quase tudo e cor só quando algo está saindo: ao vivo em vermelho, áudio do verde ao vermelho e o espectro do prisma na linha de luz ao vivo.

- **Nova identidade**: ícone do prisma em linha fina, fontes **Geist** e **Geist Mono**, temas **Escuro**, **Claro** e **Sistema** (os temas antigos são convertidos sozinhos).
- **Estúdio**: barra superior em três zonas com busca/paleta no centro, trilho de ícones, palco com seleção branca, doca **Cenas | Fontes | Mixer vertical** com faders e inspetor com campos no estilo Figma.
- **Ao vivo**: pílula com cronômetro, linha de luz espectral sob a barra, botão Encerrar com borda espectral, contorno "NO AR" e saúde de cada destino; o chat unificado pode abrir em **janela própria**.
- **Transmitir com segurança**: checagem antes de entrar no ar (destinos e microfone) com contagem de 3 s, e confirmação ao encerrar.
- **Adicionar fonte** num só lugar, com categorias e miniaturas; avisos fixos no palco para destino com erro, bitrate reduzido e microfone sem sinal.
- **Páginas e Ajustes** em listas agrupadas, com coluna de categorias e busca; **primeiro uso** em tela cheia.
- Testado de **960×600 a 4K** sem sobreposições.

| Ao vivo | Antes de transmitir | Adicionar fonte |
| :---: | :---: | :---: |
| ![Ao vivo](docs/screenshots/studio-live.png) | ![Pré-voo](docs/screenshots/preflight.png) | ![Adicionar fonte](docs/screenshots/add-source.png) |

| Paleta `Ctrl+K` | Destinos | Primeiro uso |
| :---: | :---: | :---: |
| ![Paleta de comandos](docs/screenshots/command-palette.png) | ![Destinos](docs/screenshots/destinations.png) | ![Primeiro uso](docs/screenshots/onboarding.png) |

## O que mudou na `v4.1.0`

- **Interface polida e responsiva**: sem sobreposições de 1280×720 a 4K; o Mixer e os docks se reorganizam sozinhos em telas menores; nova opção **Escala da interface**.
- **Vidro de verdade** em menus, listas suspensas e janelas; barra superior reorganizada com **☰ Menu**.
- **Palco, fontes e mixer mais claros**: aviso de captura conectando, seleção que não se confunde com "no ar", canal mudo evidente e interface 100% traduzida.

## O que mudou na `v4.0.0`

- **Paridade com o OBS, com UX própria**: encoders de CPU e GPU (H.264, HEVC, AV1), CBR/VBR/CQP, gravação nativa em MP4/MKV/MOV com divisão, pausa e 6 faixas de áudio; destinos SRT, RIST, WHIP e HLS.
- **Vídeo e fontes**: resolução base/saída, FPS fracionário, mídia, slideshow, texto, cena como fonte, grupos, rotação, 7 modos de mesclagem e 8 filtros por fonte; projetores, Multiview e Estatísticas.
- **Fluxo de trabalho**: atalhos para qualquer ação (até minimizado), perfis e coleções de cenas, importar do OBS, assistente de configuração, desfazer/refazer e painéis reorganizáveis.
- **Ecossistema**: plugins WASM isolados, scripts em Rhai e NDI.

## O que mudou na `v3.3.1`

- **Inicialização blindada no Windows**: `wgpu 30` agora inicia com **DirectX 12 + FXC** por padrão (evitando crashes no driver OpenGL AMD `atio6axx.dll`, conflitos com layers Vulkan e falhas de `dxcompiler.dll` sem `dxil.dll`), com fallback automático em cascata **DX12 (GPU → WARP) → Vulkan → OpenGL (`glow`)**.
- **Fim das falhas silenciosas**: log persistente de inicialização em `%LOCALAPPDATA%\PrismCast\startup.log`, `panic` hook global e aviso nativo (`MessageBoxW`) em erros fatais de boot.
- **Desfoque GPU e compositor protegidos**: `on_uncaptured_error`, `push_error_scope`, inicialização DXGI/compositor em background após a janela abrir e degradação automática do `blur-wgpu` em drivers incompatíveis ou software.
- **Manifesto Windows 10/11 (`RT_MANIFEST`)**: restaurado no executável com `PerMonitorV2` DPI awareness e `longPathAware`.

## O que mudou na `v3.3.0`

- **Paleta de comandos `Ctrl+K`** com busca sem acentos, e **atalhos 1–9** para trocar de cena.
- **Loudness ITU-R BS.1770** (LUFS momentâneo e de curto prazo) na faixa **Saída** do mixer e na barra de status, mais **pico retido** nos medidores.
- **Arrastar para reordenar** cenas e fontes; **assistente de primeiro uso** (tela → microfone → destino).
- **Idioma pt-BR / English** em tempo real e **desfoque real na GPU** do `egui-prismglass`.
- Motor: **`wgpu` 30 unificado**, status ao vivo por **eventos**, módulos `panels/` e `rpc/`, `fmt`/`clippy` no CI e **snapshots de UI** com `egui_kittest`.


## O que mudou na `v3.2.0` (UI Prism · `egui-prismglass` 0.3)

- **Nova linguagem visual Prism**: migração para [`egui-prismglass` 0.3](https://crates.io/crates/egui-prismglass) com tipografia **Inter** embutida (3 pesos + algarismos tabulares para FPS, dB e cronômetros), rampa neutra calibrada, uma única cor de destaque e bordas hairline.
- **Material Layered**: conteúdo sólido e legível; o vidro fosco fica reservado ao que flutua (trilho lateral, menus, toasts). O **Prism Carbon** — identidade do PrismCast — foi reconstruído nessa linguagem com neutros carbono quentes e Aurora espectral.
- **10 temas + 9 cores de destaque**: *Prism Carbon*, *Prism Dark/Light*, *Prism Glass Dark/Light* (tudo em vidro) e os clássicos v0.2, escolhidos numa galeria com miniaturas renderizadas pelo próprio tema. Atalho claro/escuro direto no trilho lateral.
- **UX do estúdio redesenhada**:
  - Barra superior com contexto (aba › cena), **Tally com cronômetro** da live/gravação e ações agrupadas (modos de visualização · Replay · Gravar · Entrar ao vivo).
  - **Barra de status** com telemetria tabular: FPS, render p95, quadros perdidos, bitrate, encoder, backend GPU, zero-copy, VCam e Stream Deck.
  - **Ícones vetoriais nativos** (46 glyphs desenhados no `Painter`) substituindo emojis que dependiam de fontes de fallback.
  - Docks de Cenas, Fontes e Mixer com linhas de lista, marcador de seleção, **renomear cena com duplo clique**, menu "Adicionar fonte" com ícones e estados vazios explicativos.
  - Inspetor com abas segmentadas (Propriedades · Chat), Multichat com chips por plataforma e envio com Enter.
  - Palco com rótulo do viewport no canto oposto à fonte selecionada, seleção na cor de destaque e dicas de atalho em capas de tecla.
  - Telas de página centralizadas numa coluna legível; destinos com marca da plataforma e seletor 16:9 / 9:16.


---

## O que mudou na `v3.0.0` (100% Rust Nativo)

- **Adeus Tauri / WebView2 / `getDisplayMedia()`**: toda a interface desktop agora é renderizada diretamente na GPU via `eframe` + `egui` + `wgpu 30`, num binário 100% Rust.
- **Captura 100% nativa sem popup, sem barra de compartilhamento e sem roubo de foco**:
  - **Windows**: monitores via **DXGI Desktop Duplication** (com fallback GDI automático) e janelas individuais diretamente por `HWND` via `PrintWindow(PW_RENDERFULLCONTENT)` — captura janelas aceleradas por hardware mesmo atrás do estúdio, sem jamais abrir popup de navegador, sem a barra `"http://tauri.localhost está compartilhando..."` e sem tirar o foco da edição.
  - **Miniaturas reais ao vivo**: o seletor de telas e janelas exibe prévias reais em alta nitidez de cada monitor e janela (filtrando janelas invisíveis e UWP *cloaked* via `DWMWA_CLOAKED`).
- **Design Broadcast Carbon + `egui-prismglass`**: a interface desktop usa o design system [`egui-prismglass`](https://crates.io/crates/egui-prismglass) com superfícies translúcidas 3D, bordas especulares direcionais, física de mola nas interações e 6 temas selecionáveis em tempo real (*Prism Carbon*, *Onyx Dark*, *Glacial Glass*, *Frost Light*, *Minimal Dark* e *Minimal Light*), além de Inspetor de Material em **Ajustes**.
- **Palco limpo sem botões invasivos**: fontes de tela e janela iniciam automaticamente de forma nativa e nunca sobrepõem cards/botões flutuantes em cima de outras fontes ativas no palco.

---

## Como usar

1. **Destinos** → conecte a Twitch (*Entrar com a Twitch* via OAuth Device Code ou colando a chave) e habilite YouTube, Kick, TikTok ou RTMP customizado.
2. **Widgets** → aponte para a pasta do seu kit de overlays (ex.: `E:\kayoinreality-kit`) com parsing estático seguro em Rust.
3. **Estúdio** → adicione telas/janelas pelo seletor nativo com miniaturas reais, ajuste o palco e o mixer e clique em **Entrar ao vivo**.

---

## Recursos do Estúdio

### Composição, Palco GPU & Captura Nativa
- **Captura Nativa Direta (Zero WebView)**: captura GPU → GPU via **DXGI Desktop Duplication** (`D3D11_RESOURCE_MISC_SHARED`) e `PrintWindow(PW_RENDERFULLCONTENT)` no Windows, e **PipeWire / X11** no Linux, com auto-recuperação automática se um jogo/janela for reaberto.
- **Compositor `wgpu 30`**: composição acelerada por shaders WGSL com telemetria em tempo real de FPS, render time p95 e backend ativo.
- **Palco editável nativo**: clique para selecionar, arraste para mover com snap magnético turquesa nas bordas/centro, redimensione pelos 4 cantos (`Shift` solta proporção, `Alt` recorta), ajuste fino nas setas, `Delete` remove, botão direito abre menu de contexto e **Desfazer** (`Ctrl+Z`).
- **Fontes**: captura de tela, captura de janela (independente por fonte), imagem (PNG/JPG/WebP/GIF/BMP), cor sólida, texto, câmera e widget HTML.
- **Saída dupla 16:9 + 9:16**: segundo canvas vertical para TikTok/Shorts com posicionamento e ordem Z independentes por cena.
- **Modo estúdio**: edite a prévia enquanto outra cena está no ar e aplique a troca com *Transição*.
- **Transições personalizadas**: Corte, Esmaecer, Fade to Black, Slide, Stinger (alpha + áudio), Luma Wipe e Custom Shader WGSL com curvas de easing e override por cena.

### Áudio Profissional, Isolamento por Aplicativo & Plugins VST3/CLAP
- **Runtime de áudio nativo em 10 ms**: motor DSP contínuo em 48 kHz f32 estéreo (`AudioRuntime` + `AudioMixerEngine`) rodando em Rust.
- **Isolamento de áudio por aplicativo**: separe jogo, música e Discord em canais independentes via helper nativo `prismcast-audio` (WASAPI process loopback no Windows 10 2004+ e PipeWire/PulseAudio no Linux).
- **Cadeia DSP completa por canal**: medidor VU segmentado broadcast com pico, fader em dB, mudo, filtro passa-alta, EQ 3 bandas, noise gate, compressor, ganho, limitador, monitoramento e atraso de sincronia.
- **Host nativo de plugins VST3 / CLAP**: scanner de plugins do sistema com proteção `catch_unwind` e auto-bypass contra `NaN`/`Inf`.

### Transmissão, Dynamic Bitrate (ABR), Gravação & Câmera Virtual
- **Multistream simultâneo nativo**: codificação H.264 por hardware (NVENC → AMF → QSV, fallback `libx264`) recebendo frames BGRA diretamente do compositor Rust (**sem `MediaRecorder`**).
- **Controle Dinâmico de Bitrate (ABR) + RTMP/RTMPS persistente**: ajuste contínuo de bitrate sem desconexão (`rml_rtmp` + `tokio-rustls`).
- **Câmera Virtual nativa**: envie o canvas 16:9 ou 9:16 para Discord, Zoom, Meet ou OBS via `v4l2loopback` (Linux) e Shared Memory / Media Foundation (Windows).
- **Gravação MP4 e Replay Buffer**: gravação local com remux assíncrono para MP4 e salvamento instantâneo dos últimos segundos.
- **LAN P2P de baixa latência**: descoberta UDP automática na rede local e compartilhamento com proteção por PIN.

### Controladores Externos (`obs-websocket` v5) & Multichat
- **Servidor `obs-websocket` v5 integrado** (porta `4455`): compatível com **Elgato Stream Deck**, Touch Portal e Bitfocus Companion, com autenticação SHA-256.
- **Ponte RPC WebSocket local** (porta `41236`): autenticada com token de 256 bits (`ConstantTimeEq`) e proteção contra CSWSH.
- **Multichat unificado**: Twitch, YouTube e Kick em tempo real direto na lateral do Estúdio, com envio de mensagens autenticado na Twitch.
- **Atualizador automático**: verifica novas versões no GitHub Releases com validação SHA-256 contra `SHA256SUMS.txt`.

---

## Segurança e armazenamento de segredos

- Chaves de transmissão, tokens de refresh da Twitch e senha do `obs-websocket` v5 ficam no **cofre nativo do sistema operacional** via `keyring` (Windows DPAPI / Credential Manager e Linux Secret Service, com fallback local criptografado).
- **Entrar com a Twitch** usa OAuth *Device Code* (`twitch.tv/activate`), sem expor client secret.
- Preferências são salvas em `prismcast-settings.json` com escrita atômica e migração automática de versões anteriores.

---

## Requisitos de runtime

- **FFmpeg já vem junto** no instalador, nos pacotes portáteis e no `.deb` (build LGPL 8.1, ver `THIRD_PARTY_NOTICES.md`). Só quem compila do código-fonte precisa dele no PATH (`winget install ffmpeg` / `sudo apt install ffmpeg`) ou de `scripts/fetch-ffmpeg.sh`.
- **Linux — Câmera Virtual**: módulo `v4l2loopback` carregado (`sudo modprobe v4l2loopback exclusive_caps=1 card_label="PrismCast Virtual Camera"`).
- **Linux — Isolamento de áudio**: PipeWire (`pipewire-pulse`) ou PulseAudio com `pactl`, `parec` e `pacat`.

---

## Arquitetura do repositório (100% Rust)

```text
src-rust/
├── main.rs              # Entrada do binário nativo (UI Rust desktop + modo --headless RPC)
├── build.rs             # Incorporação nativa de ícone/metadados Windows via winresource
├── native_ui/
│   ├── mod.rs           # App nativo eframe + egui 0.37 + wgpu, atalhos, undo e eventos
│   ├── theme.rs         # Temas Prism (egui-prismglass 0.3), Inter, cores de destaque e kit broadcast
│   ├── icons.rs         # 48 ícones vetoriais nativos desenhados no Painter
│   ├── palette.rs       # Paleta de comandos Ctrl+K (busca fuzzy sem acentos)
│   ├── i18n.rs          # Catálogo pt-BR → en e troca de idioma em tempo real
│   ├── stage.rs         # Palco GPU interativo (16:9, 9:16, Modo Estúdio, snap e recorte)
│   ├── picker.rs        # Seletor nativo de telas e janelas com miniaturas reais ao vivo
│   └── panels/          # chrome (barras e trilho) · studio · docks · inspector · screens
├── native_capture.rs    # Pump nativo de captura (DXGI / PrintWindow / Imagens) + compositor
├── capture.rs           # Enumeração Win32/Linux, filtro DWMWA_CLOAKED e thumbnails reais
├── gpu_capture.rs       # Captura GPU zero-copy (DXGI Desktop Duplication / PipeWire DMA-BUF)
├── gpu_compositor.rs    # Backend wgpu 30 + shaders WGSL + validação estática de shaders
├── compositor.rs        # Compositor Dual Output + Stinger, Luma Wipe, Custom Shader e easing
├── rpc/                 # AppEngine autoritativo (mod.rs), servidor WebSocket (server.rs) e obs-websocket (obs_control.rs)
├── protocol.rs          # Contratos de rede, cenas, áudio, multichat e Schema v3
├── store.rs             # Persistência atômica, deep-merge, migrações e cofre de segredos
├── abr.rs / rtmp_publisher.rs / multistream.rs  # ABR, RTMP/RTMPS persistente e FFmpeg
├── audio_runtime.rs / audio_mixer.rs / vst_host.rs / audio_helper.rs  # Áudio 48kHz & VST3/CLAP
├── virtual_cam.rs / obs_ws.rs / recorder.rs / updater.rs  # VCam, Stream Deck, Rec e Updater
├── multichat.rs / auth_twitch.rs / kit.rs                 # Chat, Twitch OAuth e Kits HTML
└── discovery.rs / signaling.rs / rtc_host.rs / hotkeys.rs / firewall.rs / net.rs

build/                   # Ícones multi-DPI (SVG, PNG, ICO) e instalador NSIS nativo
site/                    # Landing page interativa publicada no GitHub Pages
```

---

## Desenvolvimento e build

**Não requer Node.js, npm, Electron nem Tauri.** Apenas Rust stable!

### Pré-requisitos
- **Rust stable** (`rustup`)
- **Linux**: `pkg-config libssl-dev libxkbcommon-dev libwayland-dev libx11-dev libxcb-shape0-dev libxcb-xfixes0-dev libdbus-1-dev`

### Comandos

```bash
# Abrir o PrismCast Studio 100% nativo em modo dev
cargo run

# Rodar apenas o servidor RPC sem janela gráfica (headless)
cargo run -- --headless

# Rodar todos os testes unitários (com UI nativa e headless)
cargo test --verbose
cargo test --no-default-features --verbose

# Checar compilação de todos os alvos
cargo check --all-targets

# Build de produção otimizado (prismcast + prismcast-audio)
cargo build --release --bins
```

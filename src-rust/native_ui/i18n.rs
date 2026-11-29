//! Internacionalização da interface nativa (pt-BR → en).
//!
//! As strings de interface são escritas em português no código e passam por [`tr`], que as
//! traduz pelo catálogo [`EN`] quando o idioma ativo é inglês. Se uma chave não existir no
//! catálogo, o texto original é usado (nunca há tela vazia). O teste
//! `every_tr_call_has_an_english_entry` varre o código-fonte e falha se algum `tr("…")`
//! não tiver tradução.

use crate::protocol::UiLanguage;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

static LANG: AtomicU8 = AtomicU8::new(0);

/// Define o idioma ativo da interface.
pub fn set_language(lang: UiLanguage) {
    LANG.store(
        match lang {
            UiLanguage::PtBr => 0,
            UiLanguage::En => 1,
        },
        Ordering::Relaxed,
    );
}

/// Idioma ativo da interface.
pub fn language() -> UiLanguage {
    match LANG.load(Ordering::Relaxed) {
        1 => UiLanguage::En,
        _ => UiLanguage::PtBr,
    }
}

fn catalog() -> &'static HashMap<&'static str, &'static str> {
    static MAP: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    MAP.get_or_init(|| EN.iter().copied().collect())
}

/// Traduz um texto de interface escrito em pt-BR para o idioma ativo.
pub fn tr(pt: &'static str) -> &'static str {
    match language() {
        UiLanguage::PtBr => pt,
        UiLanguage::En => catalog().get(pt).copied().unwrap_or(pt),
    }
}

/// `true` quando a interface está em inglês (para textos montados com `format!`).
pub fn is_en() -> bool {
    language() == UiLanguage::En
}

/// Escolhe entre duas variantes já formatadas conforme o idioma ativo.
pub fn pick(pt: String, en: String) -> String {
    if is_en() {
        en
    } else {
        pt
    }
}

/// Catálogo pt-BR → inglês.
pub const EN: &[(&str, &str)] = &[
    // Atalhos (Ajustes › Atalhos)
    ("ATALHOS", "HOTKEYS"),
    ("Alternar Modo Estúdio", "Toggle Studio Mode"),
    ("Alternar gravação", "Toggle recording"),
    ("Alternar transmissão", "Toggle stream"),
    ("Buscar ação", "Search action"),
    ("Capturar tela (PNG)", "Capture screen (PNG)"),
    ("Conflito:", "Conflict:"),
    ("Câmera do estúdio", "Studio camera"),
    ("Câmera virtual", "Virtual camera"),
    ("Encerrar transmissão", "Stop stream"),
    ("Escudo de privacidade", "Privacy shield"),
    ("Este sistema não permite atalhos globais (Wayland): os atalhos funcionam só com a janela do PrismCast em foco.", "This system does not allow global hotkeys (Wayland): hotkeys only work while the PrismCast window is focused."),
    ("Global", "Global"),
    ("Gravação", "Recording"),
    ("Iniciar transmissão", "Start stream"),
    ("Nenhum frame do programa disponível.", "No program frame available."),
    ("Outros", "Other"),
    ("Pausar ou retomar gravação", "Pause or resume recording"),
    ("Pressionar para falar e para silenciar valem enquanto a tecla está segurada; ao soltar, o canal volta ao estado anterior após 200 ms.", "Push to talk and push to mute apply while the key is held; on release the channel returns to its previous state after 200 ms."),
    ("Pressione as teclas… (Esc cancela)", "Press the keys… (Esc cancels)"),
    ("Prévia vertical", "Vertical preview"),
    ("Remover atalho", "Remove hotkey"),
    ("Sem atalho", "No hotkey"),
    ("Só no app", "App only"),
    ("Tecla não suportada neste atalho.", "Key not supported for a hotkey."),
    ("Teclas para transmitir, gravar, trocar cenas, mostrar fontes e controlar o áudio.", "Keys to stream, record, switch scenes, show sources and control audio."),
    ("Transição (prévia para programa)", "Transition (preview to program)"),
    ("Transmissão", "Streaming"),
    ("Use um modificador (Ctrl, Alt ou Shift).", "Use a modifier (Ctrl, Alt or Shift)."),
    // Navegação e moldura
    ("Estúdio", "Studio"),
    ("Widgets", "Widgets"),
    ("Destinos", "Destinations"),
    ("Rede local", "Local network"),
    ("Ajustes", "Settings"),
    ("Produção", "Production"),
    ("Sistema", "System"),
    ("Tema", "Theme"),
    ("claro", "light"),
    ("escuro", "dark"),
    ("Recolher barra lateral", "Collapse sidebar"),
    ("Expandir barra lateral", "Expand sidebar"),
    ("Atualização disponível", "Update available"),
    ("Buscar", "Search"),
    ("Paleta de comandos: cenas, fontes, abas e ações ao vivo", "Command palette: scenes, sources, tabs and live actions"),
    ("Entrar ao vivo", "Go live"),
    ("Encerrar live", "End stream"),
    ("Gravar", "Record"),
    ("Gravação local MP4", "Local MP4 recording"),
    ("Replay", "Replay"),
    ("Pausar", "Pause"),
    ("Retomar", "Resume"),
    ("PAUSADO", "PAUSED"),
    (
        "Pausa a gravação; cada trecho vira um arquivo novo.",
        "Pauses the recording; each part becomes a new file.",
    ),
    (
        "Retoma a gravação em um arquivo novo.",
        "Resumes the recording in a new file.",
    ),
    ("Gravação pausada.", "Recording paused."),
    ("Gravação retomada.", "Recording resumed."),
    ("Nome do arquivo", "File name"),
    (
        "Padrão de data e hora: %Y ano, %m mês, %d dia, %H hora, %M minuto, %S segundo. Caracteres inválidos no Windows viram _.",
        "Date and time pattern: %Y year, %m month, %d day, %H hour, %M minute, %S second. Characters invalid on Windows become _.",
    ),
    ("Prévia:", "Preview:"),
    ("Dividir a gravação", "Split the recording"),
    ("Dividir a cada", "Split every"),
    ("ou a cada", "or every"),
    (
        "0 desliga a divisão. Cada trecho é um arquivo; a divisão acontece em quadros-chave.",
        "0 turns splitting off. Each part is a file; splits happen on keyframes.",
    ),
    ("Salvar os últimos segundos do Replay Buffer", "Save the last seconds of the replay buffer"),
    ("Tela de pausa (Volto já)", "Pause screen (Be right back)"),
    ("Saída dupla vertical 9:16 (TikTok / Shorts)", "Vertical 9:16 dual output (TikTok / Shorts)"),
    ("Modo estúdio: prévia editável + programa", "Studio mode: editable preview + program"),
    ("AO VIVO · REC", "LIVE · REC"),
    ("AO VIVO", "LIVE"),
    ("GRAVANDO", "RECORDING"),
    ("FORA DO AR", "OFF AIR"),
    ("Render", "Render"),
    ("Perdidos", "Dropped"),
    ("Bitrate", "Bitrate"),
    ("Encoder", "Encoder"),
    ("Áudio", "Audio"),
    ("Saída", "Output"),
    ("Cena principal", "Main scene"),
    // Palco
    ("Cena", "Scene"),
    ("Arquivo de mídia", "Media file"),
    ("Slideshow de imagens", "Image slideshow"),
    ("Prévia", "Preview"),
    ("fontes", "sources"),
    ("Editar 16:9", "Edit 16:9"),
    ("Editar 9:16", "Edit 9:16"),
    ("Leva a prévia para o programa", "Sends the preview to program"),
    ("Desfazer", "Undo"),
    ("PRÉVIA · EDITÁVEL", "PREVIEW · EDITABLE"),
    ("PROGRAMA · NO AR", "PROGRAM · ON AIR"),
    ("PROGRAMA", "PROGRAM"),
    ("NO AR · 16:9", "ON AIR · 16:9"),
    ("16:9 · HORIZONTAL", "16:9 · HORIZONTAL"),
    ("9:16 · VERTICAL", "9:16 · VERTICAL"),
    ("PALCO · 16:9", "STAGE · 16:9"),
    ("Arraste para mover ·", "Drag to move ·"),
    ("solta proporção ·", "free aspect ·"),
    ("recorta ·", "crop ·"),
    ("ajuste fino ·", "nudge ·"),
    ("remove ·", "remove ·"),
    ("desfaz", "undo"),
    // Docks
    ("Cenas", "Scenes"),
    ("Nova cena", "New scene"),
    ("Remover cena", "Remove scene"),
    ("No ar", "On air"),
    ("Nome da cena", "Scene name"),
    ("Criar", "Create"),
    ("Cancelar", "Cancel"),
    ("Duração da transição", "Transition duration"),
    (" · arraste para reordenar", " · drag to reorder"),
    ("Clique para selecionar · duplo clique para renomear", "Click to select · double-click to rename"),
    ("Fontes", "Sources"),
    ("Adicionar fonte", "Add source"),
    ("Nenhuma fonte nesta cena", "No sources in this scene"),
    ("Adicione uma tela, janela, imagem ou texto.", "Add a screen, window, image or text."),
    ("Capturando", "Capturing"),
    ("Janela fechada", "Window closed"),
    ("Erro de captura", "Capture error"),
    ("Conectando…", "Connecting…"),
    ("Remover fonte", "Remove source"),
    ("Expandir / recolher", "Expand / collapse"),
    ("Travar / destravar grupo", "Lock / unlock group"),
    ("Mostrar / ocultar grupo", "Show / hide group"),
    ("Clique para selecionar os membros do grupo", "Click to select the group's members"),
    ("Renomear grupo", "Rename group"),
    ("Desagrupar", "Ungroup"),
    ("Remover grupo", "Remove group"),
    ("Agrupar itens selecionados", "Group selected items"),
    ("Mover para o grupo", "Move to group"),
    ("Remover do grupo", "Remove from group"),
    ("Os itens do grupo devem ser removidos também?", "Should the group's items be removed too?"),
    ("Só desagrupar", "Only ungroup"),
    ("Remover itens também", "Remove items too"),
    ("Travar / destravar", "Lock / unlock"),
    ("Mostrar / ocultar", "Show / hide"),
    ("Descer camada", "Move layer down"),
    ("Subir camada", "Move layer up"),
    ("Tela", "Screen"),
    ("Janela", "Window"),
    ("Mais", "More"),
    ("Captura de tela", "Screen capture"),
    ("Captura de janela", "Window capture"),
    ("Imagem (PNG / JPG / WebP)", "Image (PNG / JPG / WebP)"),
    ("Cor sólida", "Solid color"),
    ("Texto", "Text"),
    ("Widget HTML / URL", "HTML widget / URL"),
    ("Câmera", "Camera"),
    ("Mixer", "Mixer"),
    ("Canal de app", "App channel"),
    ("Isola o áudio de um único programa (WASAPI / PipeWire)", "Isolates a single program's audio (WASAPI / PipeWire)"),
    ("Aplicativo", "Application"),
    ("Sem canais de áudio", "No audio channels"),
    ("Adicione um canal de aplicativo.", "Add an application channel."),
    ("Remover canal", "Remove channel"),
    ("Filtros DSP, EQ 3 bandas, compressor e VST3/CLAP", "DSP filters, 3-band EQ, compressor and VST3/CLAP"),
    ("Ativar canal", "Unmute channel"),
    ("Silenciar canal", "Mute channel"),
    ("Loudness de curto prazo (3 s, ITU-R BS.1770). Alvo típico de live: −14 a −16 LUFS.", "Short-term loudness (3 s, ITU-R BS.1770). Typical live target: −14 to −16 LUFS."),
    ("Loudness momentânea (400 ms)", "Momentary loudness (400 ms)"),
    // Filtros DSP
    ("Canal não encontrado.", "Channel not found."),
    ("Filtros em tempo real · Passa-alta, Gate, Compressor e EQ 3 bandas", "Real-time filters · High-pass, Gate, Compressor and 3-band EQ"),
    ("ROTEAMENTO & GANHO", "ROUTING & GAIN"),
    ("Executável:", "Executable:"),
    ("Monitoramento:", "Monitoring:"),
    ("Desligado", "Off"),
    ("Monitorar e enviar", "Monitor and output"),
    ("Apenas monitorar", "Monitor only"),
    ("Passa-alta", "High-pass"),
    ("Ganho", "Gain"),
    ("Atraso de sincronia", "Sync offset"),
    ("Faixas de áudio:", "Audio tracks:"),
    ("Incluir na faixa", "Include in track"),
    ("Faixas de áudio no arquivo", "Audio tracks in file"),
    ("Útil para editar depois: ex. faixa 1 = tudo, faixa 2 = só o microfone", "Useful for editing later: e.g. track 1 = everything, track 2 = microphone only"),
    ("Faixa de áudio da transmissão", "Stream audio track"),
    ("A faixa 1 é a mixagem padrão. Escolha outra para transmitir uma mix diferente.", "Track 1 is the default mix. Pick another to stream a different mix."),
    ("DINÂMICA", "DYNAMICS"),
    ("Noise Gate", "Noise gate"),
    ("Limiar Gate", "Gate threshold"),
    ("Compressor", "Compressor"),
    ("Threshold", "Threshold"),
    ("Ratio", "Ratio"),
    ("Limitador de pico", "Peak limiter"),
    ("EQUALIZADOR 3 BANDAS", "3-BAND EQUALIZER"),
    ("Ativar EQ paramétrico", "Enable parametric EQ"),
    ("Graves", "Low"),
    ("Médios", "Mid"),
    ("Agudos", "High"),
    ("Fechar (Esc)", "Close (Esc)"),
    // Inspetor
    ("Propriedades", "Properties"),
    ("Chat", "Chat"),
    ("Nenhuma fonte selecionada", "No source selected"),
    ("Capturando nativamente", "Capturing natively"),
    ("Erro na captura", "Capture failed"),
    ("Conectando captura…", "Connecting capture…"),
    ("Trocar tela ou janela", "Change screen or window"),
    ("Áudio desta janela vinculado", "This window's audio is linked"),
    ("Capturar o áudio desta janela", "Capture this window's audio"),
    ("Nenhuma imagem", "No image"),
    ("Trocar arquivo de imagem…", "Change image file…"),
    ("Imagens", "Images"),
    ("Cor HEX:", "HEX color:"),
    ("URL do Widget:", "Widget URL:"),
    ("POSIÇÃO NO 16:9", "POSITION IN 16:9"),
    ("POSIÇÃO NO 9:16", "POSITION IN 9:16"),
    ("Tela cheia", "Fill screen"),
    ("Centralizar", "Center"),
    ("RECORTE (%) · ALT + ARRASTAR", "CROP (%) · ALT + DRAG"),
    ("Topo", "Top"),
    ("Base", "Bottom"),
    ("Esq", "Left"),
    ("Dir", "Right"),
    ("ESTILO DA CAMADA", "LAYER STYLE"),
    ("Opacidade", "Opacity"),
    ("Espelhar horizontal", "Flip horizontally"),
    ("Cantos arredondados", "Rounded corners"),
    ("Canal de áudio isolado criado para esta janela.", "Isolated audio channel created for this window."),
    ("Multichat ao vivo", "Live multichat"),
    ("Reconectar Twitch, YouTube e Kick", "Reconnect Twitch, YouTube and Kick"),
    ("O chat aparece aqui", "Chat shows up here"),
    ("Conecte Twitch, YouTube ou Kick em Destinos\npara acompanhar o chat unificado.", "Connect Twitch, YouTube or Kick in Destinations\nto follow the unified chat."),
    ("Abrir Destinos", "Open Destinations"),
    ("Enviar no chat da Twitch…", "Send to Twitch chat…"),
    ("Enviar (Enter)", "Send (Enter)"),
    ("Conecte a Twitch em Destinos para enviar mensagens.", "Connect Twitch in Destinations to send messages."),
    // Modais
    ("Encerrar PrismCast Studio?", "Quit PrismCast Studio?"),
    ("TRANSMISSÃO / GRAVAÇÃO ATIVA", "STREAM / RECORDING ACTIVE"),
    ("Você está transmitindo ou gravando no momento. Deseja realmente encerrar o estúdio?", "You are streaming or recording right now. Do you really want to quit the studio?"),
    ("Continuar no ar", "Stay live"),
    ("Encerrar agora", "Quit now"),
    // Assistente de primeiro uso
    ("Boas-vindas ao PrismCast", "Welcome to PrismCast"),
    ("Três passos e você está pronto para entrar ao vivo.", "Three steps and you're ready to go live."),
    ("Microfone", "Microphone"),
    ("Destino", "Destination"),
    ("O que você vai transmitir", "What you'll stream"),
    ("Como sua voz vai soar", "How your voice will sound"),
    ("Para onde vai a live", "Where the stream goes"),
    ("Escolha uma tela inteira ou só a janela do jogo. A captura é nativa: sem popup de navegador e sem tirar o foco do que você está fazendo.", "Pick a whole screen or just the game window. Capture is native: no browser popup and no focus stealing."),
    ("Capturar uma tela", "Capture a screen"),
    ("Capturar uma janela", "Capture a window"),
    ("Nenhuma captura ainda — você pode adicionar depois", "No capture yet — you can add one later"),
    ("Fale normalmente: o medidor deve ficar perto da marca de −18 dB. O noise gate corta o ruído de fundo quando você não está falando.", "Speak normally: the meter should sit near the −18 dB mark. The noise gate cuts background noise when you're not talking."),
    ("Nenhum microfone no mixer", "No microphone in the mixer"),
    ("Você pode configurar um canal de microfone no Mixer depois.", "You can set up a microphone channel in the Mixer later."),
    ("Volume", "Volume"),
    ("Noise gate", "Noise gate"),
    ("Microfone ativo", "Microphone on"),
    ("Escolha a plataforma e cole a chave de transmissão. Ela fica no cofre do sistema (DPAPI / Secret Service), nunca em texto puro.", "Pick the platform and paste your stream key. It is kept in the OS vault (DPAPI / Secret Service), never in plain text."),
    ("CHAVE NO COFRE", "KEY IN VAULT"),
    ("•••••••••• (substituir chave)", "•••••••••• (replace key)"),
    ("Cole sua stream key", "Paste your stream key"),
    ("Salvar e ativar", "Save and enable"),
    ("Prefere não copiar a chave? Entre com a Twitch em Destinos depois.", "Rather not copy the key? Sign in with Twitch in Destinations later."),
    ("Destino ativado — chave salva no cofre.", "Destination enabled — key saved to the vault."),
    ("Chave inválida.", "Invalid key."),
    ("Pular configuração", "Skip setup"),
    ("Concluir", "Finish"),
    ("Próximo", "Next"),
    ("Voltar", "Back"),
    ("Tudo pronto! Use Ctrl+K para achar qualquer comando.", "All set! Press Ctrl+K to find any command."),
    // Paleta de comandos
    ("Buscar comandos, cenas e abas…", "Search commands, scenes and tabs…"),
    ("Nada encontrado", "Nothing found"),
    ("Tente outro termo — ex.: \"cena\", \"gravar\", \"ajustes\".", "Try another term — e.g. \"scene\", \"record\", \"settings\"."),
    ("navegar", "navigate"),
    ("executar", "run"),
    ("comandos", "commands"),
    ("Ao vivo", "Live"),
    ("Parar gravação", "Stop recording"),
    ("Iniciar gravação", "Start recording"),
    ("Salvar replay", "Save replay"),
    ("Transição: prévia → programa", "Transition: preview → program"),
    ("Adicionar captura de tela", "Add screen capture"),
    ("Adicionar captura de janela", "Add window capture"),
    ("Adicionar imagem", "Add image"),
    ("Adicionar texto", "Add text"),
    ("Adicionar cor sólida", "Add solid color"),
    ("Adicionar widget HTML / URL", "Add HTML widget / URL"),
    ("Adicionar câmera", "Add camera"),
    ("Desativar", "Disable"),
    ("Ativar", "Enable"),
    ("Modo Estúdio", "Studio Mode"),
    ("saída dupla 9:16", "9:16 dual output"),
    ("tela de pausa", "pause screen"),
    ("Alternar tema claro / escuro", "Toggle light / dark theme"),
    ("Visualização", "View"),
    ("Edição", "Editing"),
    ("Navegação", "Navigation"),
    ("Ir para Estúdio", "Go to Studio"),
    ("Ir para Widgets", "Go to Widgets"),
    ("Ir para Destinos", "Go to Destinations"),
    ("Ir para Rede local", "Go to Local network"),
    ("Ir para Ajustes", "Go to Settings"),
    // Notificações
    ("Alteração desfeita (Ctrl+Z)", "Change undone (Ctrl+Z)"),
    ("Transmissão encerrada.", "Stream ended."),
    ("Você está AO VIVO!", "You are LIVE!"),
    ("Gravação salva.", "Recording saved."),
    ("Gravação iniciada.", "Recording started."),
    // Transições
    ("Corte", "Cut"),
    ("Esmaecer", "Fade"),
    ("Deslizar", "Slide"),
    // Ajustes · Aparência
    ("Idioma", "Language"),
    ("Aparência", "Appearance"),
    ("Restaurar padrão", "Restore defaults"),
    // Ajustes · Rede
    ("REDE", "NETWORK"),
    ("Reconectar automaticamente", "Reconnect automatically"),
    ("Se a conexão cair, o PrismCast tenta de novo sozinho enquanto a transmissão estiver ligada.", "If the connection drops, PrismCast retries on its own while the stream is on."),
    ("Esperar entre tentativas", "Wait between attempts"),
    ("Máximo de tentativas", "Maximum attempts"),
    ("sem limite", "no limit"),
    ("Atraso da transmissão", "Stream delay"),
    ("Útil para evitar stream sniping; o chat fica atrasado em relação ao vídeo.", "Useful to prevent stream sniping; chat falls behind the video."),
    ("O atraso vale na próxima transmissão e só no caminho Zero-Disconnect (RTMP persistente, ativo por padrão). No modo FFmpeg direto ele é ignorado.", "The delay applies from the next stream and only on the Zero-Disconnect path (persistent RTMP, on by default). It is ignored in direct FFmpeg mode."),
    ("Destinos personalizados aceitam srt://host:porta (a chave vira streamid) e whip:// ou https:// para WHIP (a chave é o token). WHIP exige FFmpeg 7.1 ou mais novo.", "Custom destinations accept srt://host:port (the key becomes streamid) and whip:// or https:// for WHIP (the key is the token). WHIP needs FFmpeg 7.1 or newer."),
    ("Mudanças de rede valem na próxima transmissão.", "Network changes apply to the next stream."),
    ("Linguagem Prism: tipografia Inter, neutros calibrados e vidro reservado ao que flutua.", "Prism language: Inter typography, calibrated neutrals and glass reserved for what floats."),
    ("Temas Prism", "Prism themes"),
    ("Clássicos (v0.2)", "Classics (v0.2)"),
    ("Cor de destaque", "Accent color"),
    ("Material & fundo", "Material & backdrop"),
    ("Densidade do vidro", "Glass density"),
    ("Brilho especular", "Specular highlight"),
    ("Arredondamento", "Corner rounding"),
    ("Luz do fundo", "Backdrop light"),
    ("Animar a luz do fundo", "Animate backdrop light"),
    ("Barra de status com telemetria", "Status bar with telemetry"),
    ("Barra lateral compacta", "Compact sidebar"),
    // Modo Ao Vivo
    ("Ocultar ajustes durante a live", "Hide settings while live"),
    ("Ocultar ajustes", "Hide settings"),
    ("Mostrar ajustes", "Show settings"),
    ("Desfoque real na GPU", "Real GPU blur"),
    // Vídeo (Ajustes → VÍDEO)
    ("Resolução e FPS da saída: veja o cartão VÍDEO, acima.", "Output resolution and FPS: see the VIDEO card above."),
    ("Aplicado na próxima transmissão/gravação. A resolução base fica travada enquanto estiver no ar.", "Applied on the next stream/recording. The base resolution stays locked while live."),
    ("Resolução base (canvas)", "Base resolution (canvas)"),
    ("Personalizada", "Custom"),
    ("Tamanho da cena montada. As fontes e itens se ajustam sozinhos; a saída é escalada abaixo.", "Size of the composed scene. Sources and items adjust on their own; the output is scaled below."),
    ("Resolução de saída", "Output resolution"),
    ("Taxa de amostragem", "Sample rate"),
    ("48 kHz — padrão", "48 kHz — default"),
    ("Canais", "Channels"),
    ("Estéreo — padrão", "Stereo — default"),
    ("Mudanças valem na próxima transmissão/gravação.", "Changes apply to the next stream or recording."),
    ("Taxa do áudio enviado ao encoder. Opus (WebM e WHIP) usa sempre 48 kHz.", "Audio rate sent to the encoder. Opus (WebM and WHIP) always uses 48 kHz."),
    ("A transmissão usa no máximo estéreo; gravações recebem o layout completo", "Streaming uses at most stereo; recordings get the full channel layout"),
    ("Igual à base", "Same as base"),
    ("Filtro de redimensionamento", "Scaling filter"),
    ("Bilinear — mais rápido", "Bilinear — fastest"),
    ("Área", "Area"),
    ("Bicúbico — equilíbrio", "Bicubic — balanced"),
    ("Lanczos — mais nítido", "Lanczos — sharpest"),
    ("Usado só quando a saída tem tamanho diferente da base.", "Used only when the output size differs from the base."),
    ("Quadros por segundo", "Frames per second"),
    ("Personalizado", "Custom"),
    ("Taxa real:", "Actual rate:"),
    ("A transmissão e a gravação usam esta taxa; o GOP segue o intervalo de keyframe.", "Stream and recording use this rate; the GOP follows the keyframe interval."),
    ("Espaço de cor", "Color space"),
    ("Rec.601", "Rec.601"),
    ("Rec.709 — padrão", "Rec.709 — default"),
    ("Rec.2100 PQ (HDR)", "Rec.2100 PQ (HDR)"),
    ("Rec.2100 HLG (HDR)", "Rec.2100 HLG (HDR)"),
    ("HDR exige HEVC ou AV1. Com H.264 selecionado, a saída usa Rec.709.", "HDR requires HEVC or AV1. With H.264 selected, the output uses Rec.709."),
    ("HDR aqui é marcação e codificação em 10 bits. A composição continua em 8 bits sRGB, sem HDR de ponta a ponta.", "Here HDR means 10-bit tagging and encoding. Compositing stays 8-bit sRGB, not end-to-end HDR."),
    ("Faixa de cor", "Color range"),
    ("Limitada — padrão das plataformas", "Limited — platform standard"),
    ("Completa", "Full"),
    ("Limitada (16–235) é o padrão de YouTube, Twitch e a maioria das plataformas.", "Limited (16–235) is the standard for YouTube, Twitch and most platforms."),
    // Projetores, Multiview e Estatísticas
    ("Projetores", "Projectors"),
    ("Projetor do Programa", "Program projector"),
    ("Projetor da Prévia", "Preview projector"),
    ("Projetor Vertical", "Vertical projector"),
    ("Multiview", "Multiview"),
    ("Estatísticas", "Statistics"),
    ("Sempre no topo", "Always on top"),
    ("Ocultar cursor", "Hide cursor"),
    ("Fechar", "Close"),
    ("Sem sinal do programa ainda", "No program signal yet"),
    ("Sem sinal vertical ainda", "No vertical signal yet"),
    ("Sem sinal da prévia ainda", "No preview signal yet"),
    ("Ative a saída dupla 9:16 para projetar o vertical", "Turn on 9:16 dual output to project the vertical feed"),
    ("Ative o Modo Estúdio para projetar a prévia", "Turn on Studio Mode to project the preview"),
    ("Modo Estúdio desligado", "Studio Mode is off"),
    ("PRÉVIA", "PREVIEW"),
    ("Multiview já está aberto", "Multiview is already open"),
    ("Abrir projetor", "Open projector"),
    ("Tela cheia · monitor", "Full screen · monitor"),
    ("DESEMPENHO", "PERFORMANCE"),
    ("FPS atual / alvo", "Current / target FPS"),
    ("Tempo de render (p95)", "Render time (p95)"),
    ("Quadros perdidos (sessão)", "Dropped frames (session)"),
    ("Memória do processo", "Process memory"),
    ("Espaço livre na gravação", "Free space on the recording drive"),
    ("DESTINOS", "DESTINATIONS"),
    ("Nenhum destino ao vivo", "No live destinations"),
    ("Conectado há", "Connected for"),
    ("Quadros perdidos por destino não são medidos nesta versão.", "Dropped frames per destination are not measured in this version."),
    ("GRAVAÇÃO", "RECORDING"),
    ("Pausada", "Paused"),
    ("Gravando", "Recording"),
    ("Parada", "Stopped"),
    ("Tempo", "Time"),
    ("Tamanho do arquivo", "File size"),
    ("Estado", "State"),
    ("Conectando", "Connecting"),
    ("Reconectando", "Reconnecting"),
    ("Erro", "Error"),
    ("Parado", "Stopped"),
    ("CPU do processo não é medida nesta versão.", "Process CPU is not measured in this version."),
    // Transformações, mesclagem e cena como fonte
    ("Cena de origem", "Source scene"),
    ("Escolher cena…", "Choose scene…"),
    ("Nenhuma outra cena disponível", "No other scene available"),
    ("Crie outra cena antes de usá-la como fonte.", "Create another scene before using it as a source."),
    ("TRANSFORMAÇÃO", "TRANSFORM"),
    ("Rotação (°)", "Rotation (°)"),
    ("Girar -90°", "Rotate -90°"),
    ("Girar +90°", "Rotate +90°"),
    ("Espelhar vertical", "Flip vertically"),
    ("Modo de mesclagem", "Blend mode"),
    ("Normal", "Normal"),
    ("Aditivo", "Additive"),
    ("Subtrair", "Subtract"),
    ("Clarear (Tela)", "Lighten (Screen)"),
    ("Multiplicar", "Multiply"),
    ("Clarear (máximo)", "Lighten (max)"),
    ("Escurecer (mínimo)", "Darken (min)"),
    ("ALINHAMENTO", "ALIGNMENT"),
    ("Superior esquerdo", "Top left"),
    ("Superior", "Top"),
    ("Superior direito", "Top right"),
    ("Esquerda", "Left"),
    ("Centro", "Center"),
    ("Direita", "Right"),
    // Fontes de texto (seção TEXTO do inspetor)
    ("Ajustar caixa ao texto", "Fit box to text"),
    ("Alinhamento", "Alignment"),
    ("Altura da caixa (0 = automática)", "Box height (0 = automatic)"),
    ("Contorno", "Outline"),
    ("Cor do fundo", "Background color"),
    ("Cor do texto", "Text color"),
    ("Cortar com reticências", "Truncate with ellipsis"),
    ("Digite o texto…", "Type the text…"),
    ("Escolher fonte…", "Choose font…"),
    ("Espaçamento entre linhas", "Line spacing"),
    ("Espessura e cor", "Width and color"),
    ("Fonte", "Font"),
    ("Fonte padrão", "Default font"),
    ("Fundo", "Background"),
    ("Largura máxima (0 = sem quebra)", "Max width (0 = no wrap)"),
    ("Meio", "Middle"),
    ("Opacidade do fundo", "Background opacity"),
    ("Padrão embutida", "Built-in default"),
    ("Preenchimento", "Padding"),
    ("Sombra", "Shadow"),
    ("Tamanho", "Size"),
    ("Inferior esquerdo", "Bottom left"),
    ("Inferior", "Bottom"),
    ("Inferior direito", "Bottom right"),
    ("Ajustar à tela", "Fit to screen"),
    ("Esticar à tela", "Stretch to screen"),
    ("Redefinir transformação", "Reset transform"),
    ("Adicionar arquivo de mídia", "Add media file"),
    ("Adicionar slideshow de imagens", "Add image slideshow"),
    ("Vídeo e áudio", "Video and audio"),
    ("Remover da playlist", "Remove from playlist"),
    ("Mover para baixo", "Move down"),
    ("Mover para cima", "Move up"),
    ("Nenhum arquivo selecionado", "No file selected"),
    ("Adicionar arquivo…", "Add file…"),
    ("Repetir (loop)", "Repeat (loop)"),
    ("Reiniciar ao mostrar", "Restart when shown"),
    ("Fechar o arquivo quando inativo", "Close the file when inactive"),
    ("ARQUIVO DE MÍDIA", "MEDIA FILE"),
    ("SLIDESHOW DE IMAGENS", "IMAGE SLIDESHOW"),
    ("Nenhuma pasta", "No folder"),
    ("Trocar pasta…", "Change folder…"),
    ("Tempo por slide:", "Time per slide:"),
    ("Ordem aleatória", "Random order"),
    ("TEXTO", "TEXT"),
    ("Ler de arquivo…", "Read from file…"),
    ("Lendo de", "Reading from"),
    ("Texto fixo (digitado na fonte)", "Fixed text (typed in the source)"),
    ("Usar texto fixo", "Use fixed text"),
    // Filtros de vídeo (FILTROS do inspetor)
    ("FILTROS", "FILTERS"),
    ("Nenhum filtro aplicado.", "No filters applied."),
    ("Adicionar filtro", "Add filter"),
    ("Chroma key", "Chroma key"),
    ("Color key", "Color key"),
    ("Correção de cor", "Color correction"),
    ("LUT", "LUT"),
    ("Máscara de imagem", "Image mask"),
    ("Nitidez", "Sharpen"),
    ("Rolagem", "Scroll"),
    ("Atraso de render", "Render delay"),
    ("Remover filtro", "Remove filter"),
    ("Similaridade", "Similarity"),
    ("Suavidade", "Smoothness"),
    ("Supressão de vazamento", "Spill suppression"),
    ("Gama", "Gamma"),
    ("Contraste", "Contrast"),
    ("Brilho", "Brightness"),
    ("Saturação", "Saturation"),
    ("Matiz (graus)", "Hue (degrees)"),
    ("Arquivo LUT (.cube)", "LUT file (.cube)"),
    ("Arquivos LUT", "LUT files"),
    ("Escolher arquivo…", "Choose file…"),
    ("Nenhum arquivo", "No file"),
    ("Imagem da máscara", "Mask image"),
    ("Usar luminância", "Use luminance"),
    ("Inverter", "Invert"),
    ("Quantidade", "Amount"),
    ("Intensidade", "Strength"),
    ("Velocidade X (px/s)", "Speed X (px/s)"),
    ("Velocidade Y (px/s)", "Speed Y (px/s)"),
    ("Atraso (ms)", "Delay (ms)"),
    ("Cor-chave", "Key color"),
    ("Verde", "Green"),
    ("Azul", "Blue"),
    ("Magenta", "Magenta"),
    ("Propriedades avançadas de áudio", "Advanced audio properties"),
    ("Nome", "Name"),
    ("Mono", "Mono"),
    ("Balanço", "Balance"),
    ("Sincronia", "Sync offset"),
    ("Monitoramento", "Monitoring"),
    ("Faixas 1–6", "Tracks 1–6"),
    ("Mistura L e R em mono antes do balanço", "Mixes L and R to mono before the balance"),
    ("Duplo clique centraliza o balanço", "Double-click to center the balance"),
    ("E", "L"),
    ("C", "C"),
    ("D", "R"),
    // Perfis e coleções de cenas
    ("Novo…", "New…"),
    ("Duplicar…", "Duplicate…"),
    ("Renomear…", "Rename…"),
    ("Remover", "Remove"),
    ("Exportar…", "Export…"),
    ("Importar…", "Import…"),
    ("Exportado", "Exported"),
    ("Importado (troque para usar)", "Imported (switch to use it)"),
    ("Novo perfil", "New profile"),
    ("Nova coleção de cenas", "New scene collection"),
    ("Duplicar perfil", "Duplicate profile"),
    ("Duplicar coleção de cenas", "Duplicate scene collection"),
    ("Renomear", "Rename"),
    ("perfil", "profile"),
    ("coleção de cenas", "scene collection"),
    ("Nome do novo item (começa vazio).", "Name of the new item (starts empty)."),
    ("Nome da cópia do item ativo.", "Name of the copy of the active item."),
    ("Novo nome do item ativo.", "New name for the active item."),
    ("Salvar", "Save"),
    ("Criado", "Created"),
    ("Remover perfil?", "Remove profile?"),
    ("Remover coleção de cenas?", "Remove scene collection?"),
    ("não pode ser desfeito.", "cannot be undone."),
    ("As chaves de transmissão guardadas nele também serão apagadas.", "The stream keys stored in it will also be deleted."),
    ("Removido", "Removed"),
    ("Trocar perfil", "Switch profile"),
    ("Trocar coleção de cenas", "Switch scene collection"),
    ("Perfil ativo", "Active profile"),
    ("Coleção de cenas ativa", "Active scene collection"),
    ("Perfil", "Profile"),
    ("Coleção de cenas", "Scene collection"),
    ("Trocar perfil…", "Switch profile…"),
    ("Trocar coleção de cenas…", "Switch scene collection…"),
    ("Duplicar cena", "Duplicate scene"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tr_switches_language_and_falls_back() {
        set_language(UiLanguage::En);
        assert_eq!(tr("Gravar"), "Record");
        assert_eq!(tr("texto sem tradução"), "texto sem tradução");
        set_language(UiLanguage::PtBr);
        assert_eq!(tr("Gravar"), "Gravar");
    }

    #[test]
    fn catalog_has_no_duplicate_keys() {
        let mut seen = std::collections::HashSet::new();
        for (pt, _) in EN {
            assert!(seen.insert(*pt), "chave duplicada no catálogo: {pt}");
        }
    }

    #[test]
    fn every_tr_call_has_an_english_entry() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src-rust/native_ui");
        let mut missing = Vec::new();
        let mut stack = vec![std::path::PathBuf::from(dir)];
        while let Some(p) = stack.pop() {
            for entry in std::fs::read_dir(&p).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs")
                    || path.file_name().and_then(|n| n.to_str()) == Some("i18n.rs")
                {
                    continue;
                }
                // Checkouts no Windows usam CRLF; o compilador normaliza literais para LF.
                let src = std::fs::read_to_string(&path)
                    .unwrap()
                    .replace("\r\n", "\n");
                let mut rest = src.as_str();
                while let Some(i) = rest.find("tr(\"") {
                    let after = &rest[i + 4..];
                    let prev = rest[..i].chars().next_back();
                    if prev.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        rest = after;
                        continue;
                    }
                    // Fim da string literal (ignora aspas escapadas).
                    let mut end = 0;
                    let bytes = after.as_bytes();
                    while end < bytes.len()
                        && !(bytes[end] == b'"' && (end == 0 || bytes[end - 1] != b'\\'))
                    {
                        end += 1;
                    }
                    let lit = after[..end].replace("\\\"", "\"").replace("\\n", "\n");
                    if !EN.iter().any(|(pt, _)| *pt == lit) {
                        missing.push(format!("{}: {lit}", path.display()));
                    }
                    rest = &after[end..];
                }
            }
        }
        assert!(
            missing.is_empty(),
            "strings sem tradução:\n{}",
            missing.join("\n")
        );
    }
}

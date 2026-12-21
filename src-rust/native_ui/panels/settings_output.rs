//! Ajustes de Saída de Transmissão, Gravação e Replay (encoder, codec, taxa, pasta, formato,
//! resolução, FPS, bitrate e tamanho do buffer de replay).
//!
//! Chamado no topo de `show_settings_screen`. Cada alteração atualiza `app.settings`
//! na hora (para a UI refletir sem esperar) e persiste um patch camelCase via `persist_settings`.
//! Os controles de encoder são compartilhados pela transmissão e pela gravação (`encoder_rows` e
//! `encoder_advanced_rows`), que só mexem no encoder do alvo escolhido (`EncoderTarget`).

use super::*;
use crate::native_ui::EncoderProbe;
use crate::protocol::{
    AppSettings, EncoderCodec, EncoderKind, EncoderPreset, EncoderProfile, EncoderSettings,
    EncoderTune, Multipass, RateControl, RecordingFormat, VideoCodec,
};
use crate::recorder::RecorderEngine;
use serde_json::Value;
use std::ops::RangeInclusive;
use std::path::PathBuf;

/// (rótulo, chave no patch, valor)
const FORMATS: [(&str, &str, RecordingFormat); 4] = [
    ("MP4", "mp4", RecordingFormat::Mp4),
    ("MKV", "mkv", RecordingFormat::Mkv),
    ("MOV", "mov", RecordingFormat::Mov),
    ("WebM", "webm", RecordingFormat::Webm),
];

/// Codec do preview remoto (WebRTC, `quality.codec`). Não é o codec do encoder de transmissão.
const PREVIEW_CODECS: [(&str, &str, VideoCodec); 4] = [
    ("Auto", "auto", VideoCodec::Auto),
    ("H.264", "h264", VideoCodec::H264),
    ("VP9", "vp9", VideoCodec::Vp9),
    ("AV1", "av1", VideoCodec::Av1),
];

/// Encoders na ordem da lista: (tipo, rótulo, marcador no nome do FFmpeg; vazio = sempre disponível).
const ENCODER_KINDS: [(EncoderKind, &str, &str); 8] = [
    (EncoderKind::Auto, "Automático (recomendado)", ""),
    (EncoderKind::Nvenc, "NVIDIA (NVENC)", "_nvenc"),
    (EncoderKind::Qsv, "Intel (Quick Sync)", "_qsv"),
    (EncoderKind::Amf, "AMD (AMF)", "_amf"),
    (
        EncoderKind::VideoToolbox,
        "Apple (VideoToolbox)",
        "_videotoolbox",
    ),
    (EncoderKind::Vaapi, "Linux (VA-API)", "_vaapi"),
    (EncoderKind::X264, "CPU (x264)", "libx264"),
    (EncoderKind::OpenH264, "CPU (OpenH264)", "libopenh264"),
];

const CODEC_CHOICES: [(EncoderCodec, &str); 3] = [
    (EncoderCodec::H264, "H.264"),
    (EncoderCodec::Hevc, "HEVC (H.265)"),
    (EncoderCodec::Av1, "AV1"),
];

const RATE_CHOICES: [(RateControl, &str); 3] = [
    (RateControl::Cbr, "CBR"),
    (RateControl::Vbr, "VBR"),
    (RateControl::Cqp, "CQP"),
];

const PRESET_CHOICES: [(EncoderPreset, &str); 3] = [
    (EncoderPreset::Quality, "Qualidade"),
    (EncoderPreset::Balanced, "Equilibrado"),
    (EncoderPreset::Performance, "Desempenho"),
];

const PROFILE_CHOICES: [(EncoderProfile, &str); 3] = [
    (EncoderProfile::Baseline, "Baseline"),
    (EncoderProfile::Main, "Main"),
    (EncoderProfile::High, "High"),
];

const MULTIPASS_CHOICES: [(Multipass, &str); 3] = [
    (Multipass::Off, "Uma"),
    (Multipass::Quarter, "Duas, a primeira em 1/4 da resolução"),
    (Multipass::Full, "Duas, em resolução cheia"),
];

fn tune_label(tune: EncoderTune) -> &'static str {
    match tune {
        EncoderTune::Auto => "Automático",
        EncoderTune::Quality => "Alta qualidade",
        EncoderTune::LowLatency => "Baixa latência",
        EncoderTune::UltraLowLatency => "Latência mínima",
        EncoderTune::Film => "Filme e câmera",
        EncoderTune::Animation => "Animação e jogos",
    }
}

/// Largura das listas e campos de texto nas linhas (a faixa de controles tem 260 px).
const CONTROL_W: f32 = 240.0;

const BFRAME_CHOICES: [u32; 5] = [0, 1, 2, 3, 4];
const AUDIO_BITRATES: [u32; 6] = [96, 128, 160, 192, 256, 320];

/// Limites do replay: o motor (`StudioCompositorSettings::normalize`) força 10–180 s.
const REPLAY_RANGE: RangeInclusive<f32> = 10.0..=180.0;

/// Índice da opção mais próxima do valor atual, para mostrar algo coerente mesmo fora da lista.
fn nearest_index(values: &[u32], current: u32) -> usize {
    values
        .iter()
        .enumerate()
        .min_by_key(|(_, v)| v.abs_diff(current))
        .map(|(i, _)| i)
        .unwrap_or(0)
}

fn format_hint(format: RecordingFormat) -> &'static str {
    match format {
        RecordingFormat::Mp4 => tr("MP4 abre em qualquer player e celular."),
        RecordingFormat::Mkv => tr("Continua válido se o app ou o PC cair no meio"),
        RecordingFormat::Mov => tr("MOV funciona bem no macOS e em editores de vídeo."),
        RecordingFormat::Webm => tr("WebM é o arquivo bruto do gravador, sem conversão."),
    }
}

fn codec_hint(codec: EncoderCodec) -> &'static str {
    match codec {
        EncoderCodec::H264 => tr("Funciona em todas as plataformas"),
        EncoderCodec::Hevc => tr("Comprime melhor, mas nem todo serviço aceita"),
        EncoderCodec::Av1 => tr("O mais eficiente; poucas plataformas aceitam ao vivo"),
    }
}

fn rate_hint(rate: RateControl) -> &'static str {
    match rate {
        RateControl::Cbr => tr("Bitrate fixo: o mais previsível ao vivo"),
        RateControl::Vbr => tr("O bitrate acompanha a cena, até o pico"),
        RateControl::Cqp => tr("Qualidade fixa; bom para gravar, instável ao vivo"),
    }
}

/// Rótulo de uma opção de encoder, marcando as que o FFmpeg deste PC não oferece.
fn encoder_kind_label(kind: EncoderKind, probe: Option<&EncoderProbe>) -> String {
    let (_, label, _) = ENCODER_KINDS
        .iter()
        .find(|(k, _, _)| *k == kind)
        .copied()
        .unwrap_or((kind, "Automático (recomendado)", ""));
    let mut text = tr(label).to_string();
    if kind == EncoderKind::Auto {
        if let Some(p) = probe.filter(|p| !p.detected.is_empty()) {
            text = format!("{text}: {}", p.detected);
        }
    } else if !kind_available(kind, probe) {
        text.push_str(&format!(" — {}", tr("não encontrado neste PC")));
    }
    text
}

/// `true` se o FFmpeg deste PC lista o encoder (ou se ainda não sabemos a lista).
fn kind_available(kind: EncoderKind, probe: Option<&EncoderProbe>) -> bool {
    let Some(probe) = probe else { return true };
    let token = ENCODER_KINDS
        .iter()
        .find(|(k, _, _)| *k == kind)
        .map(|(_, _, t)| *t)
        .unwrap_or("");
    token.is_empty() || probe.encoders.iter().any(|e| e.contains(token))
}

/// Encoder final do FFmpeg que `enc` usaria e que **não** passou no probe deste PC.
/// Ex.: AV1 com Intel Quick Sync numa GPU Intel UHD (sem AV1 em hardware): a combinação aparece
/// na tela, mas a gravação falhava com "Current codec type is unsupported".
/// `None` quando ainda não há probe ou quando o encoder existe.
fn unsupported_encoder(enc: &EncoderSettings, probe: Option<&EncoderProbe>) -> Option<String> {
    let probe = probe?;
    if probe.detected.trim().is_empty() || probe.encoders.is_empty() {
        return None;
    }
    let name = crate::encoder::ffmpeg_encoder_name(enc, &probe.detected);
    (!probe.encoders.contains(&name)).then_some(name)
}

/// Onde o bloco de encoder grava: a transmissão ou a gravação local.
#[derive(Clone, Copy)]
enum EncoderTarget {
    Stream,
    Recording,
}

impl EncoderTarget {
    fn salt(self) -> &'static str {
        match self {
            EncoderTarget::Stream => "stream_encoder",
            EncoderTarget::Recording => "recording_encoder",
        }
    }

    /// Id do trecho "Avançado".
    fn disclosure_id(self) -> (&'static str, &'static str) {
        (self.salt(), "advanced")
    }

    fn current(self, settings: &AppSettings) -> &EncoderSettings {
        match self {
            EncoderTarget::Stream => &settings.stream_encoder,
            EncoderTarget::Recording => &settings.recording.encoder,
        }
    }

    fn current_mut(self, settings: &mut AppSettings) -> &mut EncoderSettings {
        match self {
            EncoderTarget::Stream => &mut settings.stream_encoder,
            EncoderTarget::Recording => &mut settings.recording.encoder,
        }
    }

    /// Patch camelCase: `{"streamEncoder": {campo: valor}}` ou `{"recording": {"encoder": {…}}}`.
    fn patch(self, changes: Vec<(&'static str, Value)>) -> Value {
        let fields: serde_json::Map<String, Value> = changes
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect();
        match self {
            EncoderTarget::Stream => json!({ "streamEncoder": fields }),
            EncoderTarget::Recording => json!({ "recording": { "encoder": fields } }),
        }
    }
}

/// Linha com uma lista suspensa. Devolve `true` quando a escolha muda.
fn choice_row<T: Copy + PartialEq>(
    g: &mut theme::ListGroup,
    ui: &mut Ui,
    salt: (&'static str, &'static str),
    title: &str,
    desc: Option<&str>,
    options: &[(T, String)],
    value: &mut T,
) -> bool {
    let before = *value;
    let selected = options
        .iter()
        .find(|(v, _)| *v == before)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    g.row(ui, title, desc, |ui| {
        theme::GlassCombo::from_id_salt(salt)
            .width(CONTROL_W)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (option, label) in options {
                    ui.selectable_value(value, *option, label.as_str());
                }
            });
    });
    *value != before
}

/// Linha com um liga/desliga. Devolve `true` quando muda.
fn toggle_row(
    g: &mut theme::ListGroup,
    ui: &mut Ui,
    title: &str,
    desc: Option<&str>,
    value: &mut bool,
) -> bool {
    let mut changed = false;
    g.row(ui, title, desc, |ui| {
        changed = theme::toggle(ui, value).changed()
    });
    changed
}

/// Linha com um inteiro (slider e campo numérico). Devolve `true` quando o valor deve ser gravado.
fn int_row(
    g: &mut theme::ListGroup,
    ui: &mut Ui,
    title: &str,
    desc: Option<&str>,
    value: &mut u32,
    range: RangeInclusive<f32>,
    suffix: &str,
) -> bool {
    let mut v = *value as f32;
    let commit = g.slider_row(
        ui,
        title,
        desc,
        &mut v,
        theme::SliderSpec::new(range, suffix, 0),
    );
    *value = v.round().max(0.0) as u32;
    commit
}

/// Aviso em largura total dentro do grupo.
fn warning_block(g: &mut theme::ListGroup, ui: &mut Ui, message: &str) {
    g.block(ui, |ui| {
        ui.add(
            egui::Label::new(theme::text(
                ui,
                message,
                12.0,
                FontWeight::Regular,
                theme::SPEC_YELLOW,
            ))
            .wrap(),
        );
    });
}

fn labels<T: Copy>(choices: &[(T, &'static str)]) -> Vec<(T, String)> {
    choices
        .iter()
        .map(|(value, label)| (*value, tr(label).to_string()))
        .collect()
}

/// Encoder e codec de `target`: o que quase todo mundo precisa ver.
fn encoder_rows(
    g: &mut theme::ListGroup,
    ui: &mut Ui,
    app: &mut PrismCastNativeApp,
    target: EncoderTarget,
) {
    let original = target.current(&app.settings).clone();
    let mut enc = original.clone();
    let probe = app.encoder_probe.clone();

    let kinds: Vec<(EncoderKind, String)> = ENCODER_KINDS
        .iter()
        .map(|(kind, _, _)| (*kind, encoder_kind_label(*kind, probe.as_ref())))
        .collect();
    choice_row(
        g,
        ui,
        (target.salt(), "kind"),
        tr("Encoder de vídeo"),
        Some(tr("Automático escolhe o melhor encoder deste PC")),
        &kinds,
        &mut enc.kind,
    );
    choice_row(
        g,
        ui,
        (target.salt(), "codec"),
        tr("Codec de vídeo"),
        Some(codec_hint(enc.codec)),
        &labels(&CODEC_CHOICES),
        &mut enc.codec,
    );
    if let Some(name) = unsupported_encoder(&enc, probe.as_ref()) {
        let message = format!(
            "{} ({name}). {}",
            tr("Este PC não tem esse encoder para esse codec"),
            tr("Escolha outro codec ou encoder; assim a gravação e a transmissão falham.")
        );
        warning_block(g, ui, &message);
    }

    save_encoder(app, target, &original, enc, Vec::new());
}

/// Ajustes finos de `target` (o modo Avançado de Saída do OBS), dentro de um trecho recolhível.
/// Só aparecem os controles que o encoder final aceita.
fn encoder_advanced_rows(
    g: &mut theme::ListGroup,
    ui: &mut Ui,
    app: &mut PrismCastNativeApp,
    target: EncoderTarget,
) {
    if !g.disclosure(
        ui,
        target.disclosure_id(),
        tr("Avançado"),
        Some(tr("Controle de taxa, preset, latência e opções do encoder")),
    ) {
        return;
    }
    let original = target.current(&app.settings).clone();
    let mut enc = original.clone();
    let detected = app
        .encoder_probe
        .as_ref()
        .map(|p| p.detected.clone())
        .unwrap_or_default();
    let recording = matches!(target, EncoderTarget::Recording);
    let salt = target.salt();
    // Sliders gravam ao soltar; o resto sai da diferença com a cópia original.
    let mut commits: Vec<(&'static str, Value)> = Vec::new();

    choice_row(
        g,
        ui,
        (salt, "rate"),
        tr("Controle de taxa"),
        Some(rate_hint(enc.rate_control)),
        &labels(&RATE_CHOICES),
        &mut enc.rate_control,
    );
    // Na transmissão o bitrate efetivo vem do "Bitrate máximo" e do ajuste automático.
    if recording
        && enc.rate_control != RateControl::Cqp
        && int_row(
            g,
            ui,
            tr("Bitrate de vídeo"),
            None,
            &mut enc.bitrate_kbps,
            1000.0..=100_000.0,
            " kbps",
        )
    {
        commits.push(("bitrateKbps", json!(enc.bitrate_kbps)));
    }
    if enc.rate_control == RateControl::Vbr {
        let low = if recording {
            enc.bitrate_kbps.clamp(1000, 100_000) as f32
        } else {
            1000.0
        };
        if int_row(
            g,
            ui,
            tr("Pico do VBR"),
            Some(tr("Teto que o VBR pode alcançar em cenas mais difíceis.")),
            &mut enc.max_bitrate_kbps,
            low..=150_000.0,
            " kbps",
        ) {
            commits.push(("maxBitrateKbps", json!(enc.max_bitrate_kbps)));
        }
    }
    if enc.rate_control == RateControl::Cqp
        && int_row(
            g,
            ui,
            tr("Qualidade (CQ, 0–51)"),
            Some(tr(
                "Menor = melhor qualidade e arquivo maior. 18–23 é ótimo.",
            )),
            &mut enc.cq,
            0.0..=51.0,
            "",
        )
    {
        commits.push(("cq", json!(enc.cq)));
    }

    // Depende do controle de taxa escolhido acima.
    let features = crate::encoder::encoder_features(&enc, &detected);
    if features.buffer {
        let desc = if enc.buffer_kbps == 0 {
            tr("0 = automático (duas vezes o bitrate de pico)")
        } else {
            tr("Menor evita picos de rede; maior ajuda cenas difíceis")
        };
        if int_row(
            g,
            ui,
            tr("Tamanho do buffer"),
            Some(desc),
            &mut enc.buffer_kbps,
            0.0..=100_000.0,
            " kb",
        ) {
            commits.push(("bufferKbps", json!(enc.buffer_kbps)));
        }
    }
    if int_row(
        g,
        ui,
        tr("Intervalo de keyframe"),
        Some(tr("A maioria das plataformas pede 2 s.")),
        &mut enc.keyint_sec,
        1.0..=10.0,
        " s",
    ) {
        commits.push(("keyintSec", json!(enc.keyint_sec)));
    }

    choice_row(
        g,
        ui,
        (salt, "preset"),
        "Preset",
        Some(tr("Qualidade usa mais CPU/GPU; Desempenho é mais leve")),
        &labels(&PRESET_CHOICES),
        &mut enc.preset,
    );
    if features.tunes.len() > 1 {
        let mut tunes: Vec<(EncoderTune, String)> = features
            .tunes
            .iter()
            .map(|t| (*t, tr(tune_label(*t)).to_string()))
            .collect();
        // Escolha feita com outro encoder: continua visível, marcada como sem efeito aqui.
        if !features.tunes.contains(&enc.tune) {
            tunes.push((
                enc.tune,
                format!(
                    "{} — {}",
                    tr(tune_label(enc.tune)),
                    tr("sem efeito neste encoder")
                ),
            ));
        }
        choice_row(
            g,
            ui,
            (salt, "tune"),
            tr("Ajuste (tune)"),
            Some(tr(
                "Prioriza qualidade, baixa latência ou um tipo de conteúdo",
            )),
            &tunes,
            &mut enc.tune,
        );
    }
    if features.multipass {
        choice_row(
            g,
            ui,
            (salt, "multipass"),
            tr("Passagens por quadro"),
            Some(tr(
                "Duas passagens distribuem melhor o bitrate e usam mais GPU",
            )),
            &labels(&MULTIPASS_CHOICES),
            &mut enc.multipass,
        );
    }
    choice_row(
        g,
        ui,
        (salt, "profile"),
        tr("Perfil"),
        Some(tr("Baseline só se algum aparelho antigo exigir")),
        &labels(&PROFILE_CHOICES),
        &mut enc.profile,
    );
    let mut bframes_idx = nearest_index(&BFRAME_CHOICES, enc.bframes);
    g.row(
        ui,
        tr("Quadros B"),
        Some(tr("Mais quadros comprimem melhor e somam atraso")),
        |ui| {
            let names: Vec<String> = BFRAME_CHOICES.iter().map(|b| b.to_string()).collect();
            let names: Vec<&str> = names.iter().map(String::as_str).collect();
            if theme::segmented_choice(ui, &mut bframes_idx, &names).changed() {
                enc.bframes = BFRAME_CHOICES[bframes_idx];
            }
        },
    );
    if features.lookahead {
        toggle_row(
            g,
            ui,
            tr("Análise antecipada (look-ahead)"),
            Some(tr(
                "Olha os próximos quadros para distribuir o bitrate; soma atraso",
            )),
            &mut enc.lookahead,
        );
    }
    if features.adaptive_quantization {
        toggle_row(
            g,
            ui,
            tr("Ajuste psicovisual"),
            Some(tr(
                "Gasta mais bits onde o olho percebe: rostos, céu, áreas lisas",
            )),
            &mut enc.adaptive_quantization,
        );
    }

    let mut audio_kbps = AUDIO_BITRATES[nearest_index(&AUDIO_BITRATES, enc.audio_bitrate_kbps)];
    let audio_options: Vec<(u32, String)> = AUDIO_BITRATES
        .iter()
        .map(|b| (*b, format!("{b} kbps")))
        .collect();
    if choice_row(
        g,
        ui,
        (salt, "audio_bitrate"),
        tr("Bitrate do áudio"),
        Some(tr("160 basta para voz; use 256 ou 320 para música")),
        &audio_options,
        &mut audio_kbps,
    ) {
        enc.audio_bitrate_kbps = audio_kbps;
    }
    if !recording {
        let mut track_idx = usize::from(enc.audio_track.clamp(1, 6)) - 1;
        g.row(
            ui,
            tr("Faixa de áudio da transmissão"),
            Some(tr("A faixa 1 é a mixagem padrão")),
            |ui| {
                if theme::segmented_choice(ui, &mut track_idx, &["1", "2", "3", "4", "5", "6"])
                    .changed()
                {
                    enc.audio_track = track_idx as u8 + 1;
                }
            },
        );
    }

    let mut options_done = false;
    g.row(
        ui,
        tr("Opções personalizadas"),
        Some(tr(
            "Parâmetros extras do encoder, no formato chave=valor chave=valor",
        )),
        |ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut enc.custom_options)
                    .id_salt((salt, "custom_options"))
                    .desired_width(CONTROL_W - 12.0)
                    .hint_text(tr("ex.: rc-lookahead=20")),
            );
            options_done = resp.lost_focus();
        },
    );
    if options_done {
        commits.push(("customOptions", json!(enc.custom_options)));
    } else {
        let rejected = crate::encoder::rejected_custom_options(&enc, &detected);
        if !rejected.is_empty() {
            let message = format!(
                "{} {}",
                tr("Este encoder não aceita, então serão ignoradas:"),
                rejected.join(", ")
            );
            warning_block(g, ui, &message);
        }
    }

    save_encoder(app, target, &original, enc, commits);
}

/// Guarda a cópia editada em `app.settings` e persiste só o que mudou: `commits` (sliders e texto,
/// que gravam ao terminar) mais as escolhas que diferem do original.
fn save_encoder(
    app: &mut PrismCastNativeApp,
    target: EncoderTarget,
    original: &EncoderSettings,
    enc: EncoderSettings,
    mut commits: Vec<(&'static str, Value)>,
) {
    if enc != *original {
        let c = &mut commits;
        push_if_changed(c, "kind", &original.kind, &enc.kind);
        push_if_changed(c, "codec", &original.codec, &enc.codec);
        push_if_changed(c, "rateControl", &original.rate_control, &enc.rate_control);
        push_if_changed(c, "preset", &original.preset, &enc.preset);
        push_if_changed(c, "profile", &original.profile, &enc.profile);
        push_if_changed(c, "bframes", &original.bframes, &enc.bframes);
        push_if_changed(c, "tune", &original.tune, &enc.tune);
        push_if_changed(c, "multipass", &original.multipass, &enc.multipass);
        push_if_changed(c, "lookahead", &original.lookahead, &enc.lookahead);
        push_if_changed(
            c,
            "adaptiveQuantization",
            &original.adaptive_quantization,
            &enc.adaptive_quantization,
        );
        push_if_changed(
            c,
            "audioBitrateKbps",
            &original.audio_bitrate_kbps,
            &enc.audio_bitrate_kbps,
        );
        push_if_changed(c, "audioTrack", &original.audio_track, &enc.audio_track);
        *target.current_mut(&mut app.settings) = enc;
    }
    if !commits.is_empty() {
        app.persist_settings(target.patch(commits));
    }
}

fn push_if_changed<T: PartialEq + serde::Serialize>(
    out: &mut Vec<(&'static str, Value)>,
    key: &'static str,
    before: &T,
    now: &T,
) {
    if before != now {
        out.push((key, serde_json::to_value(now).unwrap_or(Value::Null)));
    }
}

/// Abre os trechos "Avançado" (só para capturas: `PRISMCAST_DEBUG_OPEN=settings:4:advanced`).
pub(crate) fn open_advanced(ctx: &egui::Context) {
    for target in [EncoderTarget::Stream, EncoderTarget::Recording] {
        theme::open_disclosure(ctx, target.disclosure_id());
    }
}

pub(crate) fn show_output_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    if !app.encoder_probe_requested {
        app.request_encoder_list();
    }
    show_stream_group(app, ui);
    show_recording_groups(app, ui);
    show_replay_group(app, ui);
}

fn show_stream_group(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    theme::list_group(ui, Some(tr("Transmissão")), |g, ui| {
        encoder_rows(g, ui, app, EncoderTarget::Stream);

        let mut kbps = app.settings.quality.max_bitrate_kbps;
        let commit = int_row(
            g,
            ui,
            tr("Bitrate máximo"),
            Some(tr("Para 1080p, 4000–6000 kbps costuma bastar")),
            &mut kbps,
            1000.0..=40_000.0,
            " kbps",
        );
        app.settings.quality.max_bitrate_kbps = kbps;
        if commit {
            app.persist_settings(json!({ "quality": { "maxBitrateKbps": kbps } }));
        }

        let mut auto_record = app.settings.recording.auto_record_on_stream;
        if toggle_row(
            g,
            ui,
            tr("Gravar ao transmitir"),
            Some(tr("A gravação começa junto com a transmissão")),
            &mut auto_record,
        ) {
            app.settings.recording.auto_record_on_stream = auto_record;
            app.persist_settings(json!({ "recording": { "autoRecordOnStream": auto_record } }));
        }
        if auto_record {
            let mut keep = app.settings.recording.keep_recording_after_stream;
            if toggle_row(
                g,
                ui,
                tr("Continuar gravando depois"),
                Some(tr("Encerrar a transmissão não para a gravação")),
                &mut keep,
            ) {
                app.settings.recording.keep_recording_after_stream = keep;
                app.persist_settings(json!({ "recording": { "keepRecordingAfterStream": keep } }));
            }
        }

        encoder_advanced_rows(g, ui, app, EncoderTarget::Stream);

        // Codec da prévia remota (WebRTC): não muda o encoder da transmissão.
        let mut codec = app.settings.quality.codec;
        let codecs: Vec<(VideoCodec, String)> = PREVIEW_CODECS
            .iter()
            .map(|(label, _, codec)| (*codec, (*label).to_string()))
            .collect();
        if choice_row(
            g,
            ui,
            ("preview", "codec"),
            tr("Codec da prévia (WebRTC)"),
            Some(tr("Só para a prévia enviada a outros aparelhos")),
            &codecs,
            &mut codec,
        ) {
            app.settings.quality.codec = codec;
            if let Some((_, key, _)) = PREVIEW_CODECS.iter().find(|(_, _, c)| *c == codec) {
                app.persist_settings(json!({ "quality": { "codec": key } }));
            }
        }
    });
}

fn show_recording_groups(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    theme::list_group(ui, Some(tr("Gravação")), |g, ui| {
        let folder: PathBuf = app
            .settings
            .recording_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(RecorderEngine::default_output_dir);
        let folder_text = folder.display().to_string();
        g.row(ui, tr("Pasta da gravação"), Some(&folder_text), |ui| {
            // Da direita para a esquerda.
            if theme::button(
                ui,
                tr("Escolher pasta…"),
                BtnOpts::new(Btn::Secondary).small().icon(Icon::Folder),
            )
            .clicked()
            {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    let p = dir.to_string_lossy().to_string();
                    app.settings.recording_dir = Some(p.clone());
                    app.persist_settings(json!({ "recordingDir": p }));
                }
            }
            if theme::button(ui, tr("Abrir"), BtnOpts::new(Btn::Ghost).small()).clicked() {
                let _ = open::that(&folder);
            }
        });

        let name_desc = format!(
            "{} {}",
            tr("Prévia:"),
            crate::native_recorder::preview_file_name(
                &app.settings.recording.filename_pattern,
                app.settings.recording.format,
            )
        );
        g.row(ui, tr("Nome do arquivo"), Some(&name_desc), |ui| {
            let resp = ui
                .add(
                    egui::TextEdit::singleline(&mut app.settings.recording.filename_pattern)
                        .id_salt("recording_file_name")
                        .desired_width(CONTROL_W - 12.0),
                )
                .on_hover_text(tr("Padrão de data e hora: %Y ano, %m mês, %d dia, %H hora, %M minuto, %S segundo. Caracteres inválidos no Windows viram _."));
            if resp.changed() {
                let pattern = app.settings.recording.filename_pattern.clone();
                app.persist_settings(json!({ "recording": { "filenamePattern": pattern } }));
            }
        });

        let mut format = app.settings.recording.format;
        let formats: Vec<(RecordingFormat, String)> = FORMATS
            .iter()
            .map(|(label, _, format)| (*format, (*label).to_string()))
            .collect();
        if choice_row(
            g,
            ui,
            ("recording", "format"),
            tr("Formato do arquivo"),
            Some(format_hint(format)),
            &formats,
            &mut format,
        ) {
            app.settings.recording.format = format;
            if let Some((_, key, _)) = FORMATS.iter().find(|(_, _, f)| *f == format) {
                app.persist_settings(json!({ "recording": { "format": key } }));
            }
        }

        // Faixas de áudio gravadas no arquivo (pelo menos uma fica ligada).
        g.row(
            ui,
            tr("Faixas de áudio no arquivo"),
            Some(tr("Separa os sons para editar depois")),
            |ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                let mask = app.settings.recording.audio_tracks;
                for track in (0..6u8).rev() {
                    let bit = 1u8 << track;
                    if ui
                        .selectable_label(mask & bit != 0, (track + 1).to_string())
                        .clicked()
                    {
                        let next = mask ^ bit;
                        if next != 0 {
                            app.settings.recording.audio_tracks = next;
                            app.persist_settings(json!({ "recording": { "audioTracks": next } }));
                        }
                    }
                }
            },
        );

        g.row(
            ui,
            tr("Dividir a gravação"),
            Some(tr("Por tempo ou tamanho; 0 desliga")),
            |ui| {
                let mut megabytes = app.settings.recording.split_mb;
                if ui
                    .add_sized(
                        vec2(96.0, 26.0),
                        egui::DragValue::new(&mut megabytes)
                            .range(0..=100_000)
                            .suffix(" MB"),
                    )
                    .changed()
                {
                    app.settings.recording.split_mb = megabytes;
                    app.persist_settings(json!({ "recording": { "splitMb": megabytes } }));
                }
                let mut minutes = app.settings.recording.split_minutes;
                if ui
                    .add_sized(
                        vec2(96.0, 26.0),
                        egui::DragValue::new(&mut minutes)
                            .range(0..=1440)
                            .suffix(" min"),
                    )
                    .changed()
                {
                    app.settings.recording.split_minutes = minutes;
                    app.persist_settings(json!({ "recording": { "splitMinutes": minutes } }));
                }
            },
        );

        let mut use_stream = app.settings.recording.use_stream_encoder;
        if toggle_row(
            g,
            ui,
            tr("Usar o mesmo encoder da transmissão"),
            Some(tr("Desligue para gravar com outra qualidade ou codec")),
            &mut use_stream,
        ) {
            app.settings.recording.use_stream_encoder = use_stream;
            app.persist_settings(json!({ "recording": { "useStreamEncoder": use_stream } }));
        }
        if !use_stream {
            encoder_rows(g, ui, app, EncoderTarget::Recording);
            encoder_advanced_rows(g, ui, app, EncoderTarget::Recording);
        }
    });
}

fn show_replay_group(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    theme::list_group(ui, Some(tr("Replay instantâneo")), |g, ui| {
        let mut seconds = app.settings.studio.replay_buffer_seconds;
        let commit = int_row(
            g,
            ui,
            tr("Duração do buffer de replay"),
            Some(tr(
                "A tecla de replay salva os últimos segundos do programa",
            )),
            &mut seconds,
            REPLAY_RANGE,
            " s",
        );
        app.settings.studio.replay_buffer_seconds = seconds;
        if commit {
            app.persist_settings(json!({ "studio": { "replayBufferSeconds": seconds } }));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_enums_use_protocol_kebab_case() {
        assert_eq!(
            serde_json::to_value(EncoderKind::VideoToolbox).unwrap(),
            json!("video-toolbox")
        );
        assert_eq!(
            serde_json::to_value(EncoderKind::OpenH264).unwrap(),
            json!("open-h264")
        );
        assert_eq!(
            serde_json::to_value(EncoderKind::X264).unwrap(),
            json!("x264")
        );
        assert_eq!(
            serde_json::to_value(EncoderCodec::Hevc).unwrap(),
            json!("hevc")
        );
        assert_eq!(
            serde_json::to_value(RateControl::Cqp).unwrap(),
            json!("cqp")
        );
        assert_eq!(
            serde_json::to_value(EncoderPreset::Performance).unwrap(),
            json!("performance")
        );
        assert_eq!(
            serde_json::to_value(EncoderProfile::Baseline).unwrap(),
            json!("baseline")
        );
    }

    #[test]
    fn encoder_fields_use_protocol_camel_case() {
        let v = serde_json::to_value(EncoderSettings::default()).unwrap();
        for key in [
            "kind",
            "codec",
            "rateControl",
            "bitrateKbps",
            "maxBitrateKbps",
            "cq",
            "keyintSec",
            "preset",
            "profile",
            "bframes",
            "audioBitrateKbps",
            "audioTrack",
            "tune",
            "bufferKbps",
            "lookahead",
            "adaptiveQuantization",
            "multipass",
            "customOptions",
        ] {
            assert!(v.get(key).is_some(), "campo ausente: {key}");
        }
    }

    #[test]
    fn unsupported_codec_for_detected_gpu_is_flagged() {
        // Intel UHD: QSV faz H.264 e HEVC, mas não AV1; FFmpeg LGPL tem libopenh264, sem libx264.
        let probe = EncoderProbe {
            encoders: vec![
                "libsvtav1".into(),
                "libopenh264".into(),
                "h264_qsv".into(),
                "hevc_qsv".into(),
            ],
            detected: "h264_qsv".into(),
        };
        let mut enc = EncoderSettings::default();
        assert_eq!(unsupported_encoder(&enc, Some(&probe)), None);
        enc.codec = EncoderCodec::Hevc;
        assert_eq!(unsupported_encoder(&enc, Some(&probe)), None);
        enc.codec = EncoderCodec::Av1;
        assert_eq!(
            unsupported_encoder(&enc, Some(&probe)).as_deref(),
            Some("av1_qsv")
        );
        // Sem probe ainda: não acusa nada.
        assert_eq!(unsupported_encoder(&enc, None), None);
    }

    #[test]
    fn encoder_availability_matches_ffmpeg_names() {
        let probe = EncoderProbe {
            encoders: vec!["h264_nvenc".into(), "libx264".into()],
            detected: "h264_nvenc".into(),
        };
        assert!(kind_available(EncoderKind::Auto, Some(&probe)));
        assert!(kind_available(EncoderKind::Nvenc, Some(&probe)));
        assert!(kind_available(EncoderKind::X264, Some(&probe)));
        assert!(!kind_available(EncoderKind::Qsv, Some(&probe)));
        assert!(!kind_available(EncoderKind::OpenH264, Some(&probe)));
        // Sem lista do motor, todas as opções ficam disponíveis.
        assert!(kind_available(EncoderKind::Qsv, None));
    }
}

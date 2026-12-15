//! Ajustes de Saída de Transmissão, Gravação e Replay (encoder, codec, taxa, pasta, formato,
//! resolução, FPS, bitrate e tamanho do buffer de replay).
//!
//! Chamado no topo de `show_settings_screen`. Cada alteração atualiza `app.settings`
//! na hora (para a UI refletir sem esperar) e persiste um patch camelCase via `persist_settings`.
//! Os controles de encoder são compartilhados pela transmissão e pela gravação (`encoder_controls`),
//! que só mexe no encoder do alvo escolhido (`EncoderTarget`).

use super::*;
use crate::native_ui::EncoderProbe;
use crate::protocol::{
    AppSettings, EncoderCodec, EncoderKind, EncoderPreset, EncoderProfile, EncoderSettings,
    RateControl, RecordingFormat, VideoCodec,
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
        RecordingFormat::Mkv => {
            tr("MKV sobrevive a falhas: se o app ou o sistema cair no meio da gravação, o vídeo continua válido.")
        }
        RecordingFormat::Mov => tr("MOV funciona bem no macOS e em editores de vídeo."),
        RecordingFormat::Webm => tr("WebM é o arquivo bruto do gravador, sem conversão."),
    }
}

fn codec_hint(codec: EncoderCodec) -> &'static str {
    match codec {
        EncoderCodec::H264 => tr("H.264 funciona em todas as plataformas e em qualquer destino."),
        EncoderCodec::Hevc => {
            tr("HEVC comprime melhor, mas só funciona se o encoder e o destino aceitarem (nem todo serviço aceita).")
        }
        EncoderCodec::Av1 => {
            tr("AV1 é o mais eficiente, mas exige encoder recente e poucas plataformas o aceitam ao vivo.")
        }
    }
}

fn rate_hint(rate: RateControl) -> &'static str {
    match rate {
        RateControl::Cbr => tr("Bitrate fixo. É o mais previsível para transmissão ao vivo."),
        RateControl::Vbr => tr("O bitrate oscila conforme a cena, até o pico. Pode dar mais qualidade, mas varia."),
        RateControl::Cqp => {
            tr("Qualidade fixa, tamanho do arquivo varia. Ideal para gravar; ao vivo pode causar picos de banda.")
        }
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

/// Qual parte do bloco de encoder desenhar: o básico (encoder e codec) ou o tr("Avançado") recolhível.
#[derive(Clone, Copy, PartialEq)]
enum EncoderPart {
    Basic,
    Advanced,
}

impl EncoderTarget {
    fn salt(self) -> &'static str {
        match self {
            EncoderTarget::Stream => "stream_encoder",
            EncoderTarget::Recording => "recording_encoder",
        }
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

fn field_label(ui: &mut Ui, color: egui::Color32, text: &str) {
    ui.label(RichText::new(text).size(12.5).semibold().color(color));
}

fn hint(ui: &mut Ui, color: egui::Color32, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(color));
}

/// Slider de inteiro: a UI acompanha o arraste; o valor só é gravado ao soltar (ou num clique).
/// Devolve `true` quando o valor deve ser persistido nesta rodada.
fn commit_slider(ui: &mut Ui, value: &mut u32, range: RangeInclusive<f32>, suffix: &str) -> bool {
    let mut v = *value as f32;
    // O GlassSlider só desenha o valor quando tem rótulo; o título fica na linha acima,
    // então um rótulo vazio basta para mostrar o número escolhido à direita.
    let resp = ui.add(
        GlassSlider::new(&mut v, range)
            .label("")
            .suffix(suffix)
            .decimals(0),
    );
    if resp.changed() {
        *value = v.round() as u32;
    }
    resp.drag_stopped() || (resp.changed() && !resp.dragged())
}

/// Desenha os controles de encoder de `target`. Chamado duas vezes por tela: `Basic` (encoder e
/// codec) e `Advanced` (recolhível). Cada chamada lê uma cópia de `app.settings`, desenha, grava
/// a cópia de volta se algo mudou e persiste só os campos alterados.
fn encoder_controls(
    ui: &mut Ui,
    app: &mut PrismCastNativeApp,
    target: EncoderTarget,
    part: EncoderPart,
    color: egui::Color32,
) {
    let original = target.current(&app.settings).clone();
    let mut enc = original.clone();
    let probe = app.encoder_probe.clone();
    // Campos de slider (persistidos ao soltar) e campos discretos (diferença no fim).
    let mut commits: Vec<(&'static str, Value)> = Vec::new();

    if part == EncoderPart::Basic {
        field_label(ui, color, tr("Encoder de vídeo"));
        let selected = encoder_kind_label(enc.kind, probe.as_ref());
        theme::GlassCombo::from_id_salt((target.salt(), "kind"))
            .width(320.0)
            .selected_text(selected)
            .show_ui(ui, |ui| {
                for (kind, _, _) in ENCODER_KINDS {
                    let text = encoder_kind_label(kind, probe.as_ref());
                    ui.selectable_value(&mut enc.kind, kind, text);
                }
            });
        hint(
            ui,
            color,
            tr("Automático escolhe o melhor encoder deste PC. Troque só se souber que o encoder existe aqui."),
        );

        ui.add_space(10.0);
        field_label(ui, color, tr("Codec de vídeo"));
        let mut codec_idx = CODEC_CHOICES
            .iter()
            .position(|(c, _)| *c == enc.codec)
            .unwrap_or(0);
        let labels: Vec<&str> = CODEC_CHOICES.iter().map(|(_, l)| *l).collect();
        if ui
            .add(GlassSegmented::new(&mut codec_idx, &labels).height(30.0))
            .changed()
        {
            enc.codec = CODEC_CHOICES[codec_idx].0;
        }
        hint(ui, color, codec_hint(enc.codec));
        if let Some(name) = unsupported_encoder(&enc, probe.as_ref()) {
            ui.label(
                RichText::new(format!(
                    "{} ({name}). {}",
                    tr("Este PC não tem esse encoder para esse codec"),
                    tr("Escolha outro codec ou encoder; assim a gravação e a transmissão falham.")
                ))
                .size(11.5)
                .color(theme::TALLY),
            );
        }
    } else {
        egui::CollapsingHeader::new(
            RichText::new(tr("Avançado"))
                .size(12.5)
                .semibold()
                .color(color),
        )
        .id_salt((target.salt(), "advanced"))
        .default_open(false)
        .show(ui, |ui| {
            field_label(ui, color, tr("Controle de taxa"));
            let mut rate_idx = RATE_CHOICES
                .iter()
                .position(|(r, _)| *r == enc.rate_control)
                .unwrap_or(0);
            let labels: Vec<&str> = RATE_CHOICES.iter().map(|(_, l)| *l).collect();
            if ui
                .add(GlassSegmented::new(&mut rate_idx, &labels).height(30.0))
                .changed()
            {
                enc.rate_control = RATE_CHOICES[rate_idx].0;
            }
            hint(ui, color, rate_hint(enc.rate_control));

            // Bitrate do encoder: na transmissão o bitrate efetivo vem do grupo/ABR (Bitrate máximo),
            // então só a gravação mostra este controle.
            if matches!(target, EncoderTarget::Recording) && enc.rate_control != RateControl::Cqp {
                ui.add_space(8.0);
                field_label(ui, color, tr("Bitrate de vídeo"));
                if commit_slider(ui, &mut enc.bitrate_kbps, 1000.0..=100_000.0, " kbps") {
                    commits.push(("bitrateKbps", json!(enc.bitrate_kbps)));
                }
            }

            if enc.rate_control == RateControl::Vbr {
                ui.add_space(8.0);
                field_label(ui, color, tr("Pico do VBR"));
                let low = if matches!(target, EncoderTarget::Recording) {
                    enc.bitrate_kbps.clamp(1000, 100_000) as f32
                } else {
                    1000.0
                };
                let mut peak = enc.max_bitrate_kbps as f32;
                let resp = ui.add(
                    GlassSlider::new(&mut peak, low..=150_000.0)
                        .label("")
                        .suffix(" kbps")
                        .decimals(0),
                );
                if resp.changed() {
                    enc.max_bitrate_kbps = peak.round() as u32;
                }
                if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                    commits.push(("maxBitrateKbps", json!(enc.max_bitrate_kbps)));
                }
                hint(ui, color, tr("Teto que o VBR pode alcançar em cenas mais difíceis."));
            }

            if enc.rate_control == RateControl::Cqp {
                ui.add_space(8.0);
                field_label(ui, color, tr("Qualidade (CQ, 0–51)"));
                if commit_slider(ui, &mut enc.cq, 0.0..=51.0, "") {
                    commits.push(("cq", json!(enc.cq)));
                }
                hint(ui, color, tr("Menor = melhor qualidade e arquivo maior. 18–23 é ótimo."));
            }

            ui.add_space(8.0);
            field_label(ui, color, tr("Intervalo de keyframe"));
            if commit_slider(ui, &mut enc.keyint_sec, 1.0..=10.0, " s") {
                commits.push(("keyintSec", json!(enc.keyint_sec)));
            }
            hint(ui, color, tr("A maioria das plataformas pede 2 s."));

            ui.add_space(8.0);
            field_label(ui, color, "Preset");
            let mut preset_idx = PRESET_CHOICES
                .iter()
                .position(|(p, _)| *p == enc.preset)
                .unwrap_or(1);
            let labels: Vec<&str> = PRESET_CHOICES.iter().map(|(_, l)| tr(l)).collect();
            if ui
                .add(GlassSegmented::new(&mut preset_idx, &labels).height(30.0))
                .changed()
            {
                enc.preset = PRESET_CHOICES[preset_idx].0;
            }
            hint(
                ui,
                color,
                tr("Qualidade gasta mais CPU/GPU para uma imagem melhor. Desempenho é mais leve."),
            );

            ui.add_space(8.0);
            field_label(ui, color, tr("Perfil"));
            let mut profile_idx = PROFILE_CHOICES
                .iter()
                .position(|(p, _)| *p == enc.profile)
                .unwrap_or(2);
            let labels: Vec<&str> = PROFILE_CHOICES.iter().map(|(_, l)| *l).collect();
            if ui
                .add(GlassSegmented::new(&mut profile_idx, &labels).height(30.0))
                .changed()
            {
                enc.profile = PROFILE_CHOICES[profile_idx].0;
            }
            hint(
                ui,
                color,
                tr("High é o padrão atual. Baseline só se algum aparelho antigo exigir."),
            );

            ui.add_space(8.0);
            field_label(ui, color, tr("Quadros B"));
            let mut bframes_idx = nearest_index(&BFRAME_CHOICES, enc.bframes);
            let labels: Vec<String> = BFRAME_CHOICES.iter().map(|b| b.to_string()).collect();
            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            if ui
                .add(GlassSegmented::new(&mut bframes_idx, &label_refs).height(30.0))
                .changed()
            {
                enc.bframes = BFRAME_CHOICES[bframes_idx];
            }
            hint(ui, color, tr("Mais quadros B comprimem melhor, mas aumentam o atraso. 0 = menor atraso."));

            ui.add_space(8.0);
            field_label(ui, color, tr("Bitrate do áudio"));
            let mut audio_idx = nearest_index(&AUDIO_BITRATES, enc.audio_bitrate_kbps);
            let labels: Vec<String> = AUDIO_BITRATES.iter().map(|b| format!("{b}k")).collect();
            let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
            if ui
                .add(GlassSegmented::new(&mut audio_idx, &label_refs).height(30.0))
                .changed()
            {
                enc.audio_bitrate_kbps = AUDIO_BITRATES[audio_idx];
            }
            hint(ui, color, tr("160 kbps é bom para voz e música. Use 256 ou 320 para música com mais detalhe."));

            if matches!(target, EncoderTarget::Stream) {
                ui.add_space(8.0);
                field_label(ui, color, tr("Faixa de áudio da transmissão"));
                const TRACK_LABELS: [&str; 6] = ["1", "2", "3", "4", "5", "6"];
                let mut track_idx = usize::from(enc.audio_track.clamp(1, 6)) - 1;
                if ui
                    .add(GlassSegmented::new(&mut track_idx, &TRACK_LABELS).height(30.0))
                    .changed()
                {
                    enc.audio_track = track_idx as u8 + 1;
                }
                hint(
                    ui,
                    color,
                    tr("A faixa 1 é a mixagem padrão. Escolha outra para transmitir uma mix diferente."),
                );
            }
        });
    }

    // Campos discretos: o que diferir da cópia original vai no patch.
    let mut discrete: Vec<(&'static str, Value)> = Vec::new();
    if part == EncoderPart::Basic {
        push_if_changed(&mut discrete, "kind", &original.kind, &enc.kind);
        push_if_changed(&mut discrete, "codec", &original.codec, &enc.codec);
    } else {
        push_if_changed(
            &mut discrete,
            "rateControl",
            &original.rate_control,
            &enc.rate_control,
        );
        push_if_changed(&mut discrete, "preset", &original.preset, &enc.preset);
        push_if_changed(&mut discrete, "profile", &original.profile, &enc.profile);
        push_if_changed(&mut discrete, "bframes", &original.bframes, &enc.bframes);
        push_if_changed(
            &mut discrete,
            "audioBitrateKbps",
            &original.audio_bitrate_kbps,
            &enc.audio_bitrate_kbps,
        );
        push_if_changed(
            &mut discrete,
            "audioTrack",
            &original.audio_track,
            &enc.audio_track,
        );
    }
    commits.extend(discrete);

    if enc != original {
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

pub(crate) fn show_output_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    if !app.encoder_probe_requested {
        app.request_encoder_list();
    }
    let prism = ui.ctx().prism_theme();
    let color = prism.palette.text_secondary;

    // ================================================================ Transmissão
    theme::list_group(ui, Some(tr("Transmissão")), |_g, ui| {
        ui.add_space(12.0);

        encoder_controls(ui, app, EncoderTarget::Stream, EncoderPart::Basic, color);

        ui.add_space(12.0);

        // Resolução e FPS da saída vêm do cartão VÍDEO (fonte única da verdade).
        hint(
            ui,
            color,
            tr("Resolução e FPS da saída ficam na aba Vídeo."),
        );

        ui.add_space(12.0);

        // ---- Bitrate máximo (arrastar atualiza a UI; persiste ao soltar)
        field_label(ui, color, tr("Bitrate máximo"));
        let mut kbps = app.settings.quality.max_bitrate_kbps;
        let commit = commit_slider(ui, &mut kbps, 1000.0..=40000.0, " kbps");
        app.settings.quality.max_bitrate_kbps = kbps;
        if commit {
            app.persist_settings(json!({ "quality": { "maxBitrateKbps": kbps } }));
        }
        hint(
            ui,
            color,
            tr("Teto de bitrate enviado à plataforma. Para 1080p, 4000–6000 kbps costuma bastar."),
        );

        ui.add_space(12.0);
        encoder_controls(ui, app, EncoderTarget::Stream, EncoderPart::Advanced, color);

        ui.add_space(12.0);

        // ---- Codec do preview remoto (WebRTC): não muda o encoder da transmissão
        egui::CollapsingHeader::new(
                RichText::new(tr("Prévia remota"))
                    .size(12.5)
                    .semibold()
                    .color(color),
            )
            .id_salt("preview_codec")
            .default_open(false)
            .show(ui, |ui| {
                field_label(ui, color, tr("Codec da prévia (WebRTC)"));
                let mut codec_idx = PREVIEW_CODECS
                    .iter()
                    .position(|(_, _, c)| *c == app.settings.quality.codec)
                    .unwrap_or(0);
                let labels: Vec<&str> = PREVIEW_CODECS.iter().map(|(l, _, _)| *l).collect();
                if ui
                    .add(GlassSegmented::new(&mut codec_idx, &labels).height(30.0))
                    .changed()
                {
                    let (_, key, codec) = PREVIEW_CODECS[codec_idx];
                    app.settings.quality.codec = codec;
                    app.persist_settings(json!({ "quality": { "codec": key } }));
                }
                hint(
                    ui,
                    color,
                    tr("Só afeta a prévia enviada a outros aparelhos. A transmissão usa o encoder acima."),
                );
            });
    });

    ui.add_space(14.0);

    // ================================================================ Gravação
    theme::list_group(ui, Some(tr("Gravação")), |_g, ui| {
        ui.add_space(12.0);

        // ---- Pasta da gravação
        let folder: PathBuf = app
            .settings
            .recording_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(RecorderEngine::default_output_dir);
        field_label(ui, color, tr("Pasta da gravação"));
        ui.label(
            RichText::new(folder.display().to_string())
                .monospace()
                .size(12.0)
                .color(prism.palette.text_primary),
        );
        ui.horizontal(|ui| {
            // Sem isto os dois botões ficam colados (espaçamento zero herdado do cartão).
            ui.spacing_mut().item_spacing.x = 8.0;
            if theme::button(
                ui,
                tr("Escolher pasta…"),
                BtnOpts::new(Btn::Accent).icon(Icon::Folder),
            )
            .clicked()
            {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    let p = dir.to_string_lossy().to_string();
                    app.settings.recording_dir = Some(p.clone());
                    app.persist_settings(json!({ "recordingDir": p }));
                }
            }
            if theme::button(
                ui,
                tr("Abrir pasta"),
                BtnOpts::new(Btn::Secondary).icon(Icon::Folder),
            )
            .clicked()
            {
                let _ = open::that(&folder);
            }
        });

        ui.add_space(12.0);

        // ---- Formato do arquivo
        field_label(ui, color, tr("Formato do arquivo"));
        let mut fmt_idx = FORMATS
            .iter()
            .position(|(_, _, f)| *f == app.settings.recording.format)
            .unwrap_or(0);
        let fmt_labels: Vec<&str> = FORMATS.iter().map(|(l, _, _)| *l).collect();
        if ui
            .add(GlassSegmented::new(&mut fmt_idx, &fmt_labels).height(30.0))
            .changed()
        {
            let (_, key, format) = FORMATS[fmt_idx];
            app.settings.recording.format = format;
            app.persist_settings(json!({ "recording": { "format": key } }));
        }
        hint(ui, color, format_hint(app.settings.recording.format));

        ui.add_space(12.0);

        // ---- Nome do arquivo (padrão strftime) com prévia ao vivo
        field_label(ui, color, tr("Nome do arquivo"));
        let name_resp = ui.add(
            egui::TextEdit::singleline(&mut app.settings.recording.filename_pattern)
                .desired_width(f32::INFINITY),
        );
        if name_resp.changed() {
            let pattern = app.settings.recording.filename_pattern.clone();
            app.persist_settings(json!({ "recording": { "filenamePattern": pattern } }));
        }
        let preview = crate::native_recorder::preview_file_name(
            &app.settings.recording.filename_pattern,
            app.settings.recording.format,
        );
        hint(
                ui,
                color,
                tr("Padrão de data e hora: %Y ano, %m mês, %d dia, %H hora, %M minuto, %S segundo. Caracteres inválidos no Windows viram _."),
            );
        hint(ui, color, &format!("{} {preview}", tr("Prévia:")));

        ui.add_space(12.0);

        // ---- Divisão da gravação por tempo e/ou por tamanho
        field_label(ui, color, tr("Dividir a gravação"));
        ui.horizontal(|ui| {
            ui.label(tr("Dividir a cada"));
            let mut minutes = app.settings.recording.split_minutes;
            if ui
                .add(
                    egui::DragValue::new(&mut minutes)
                        .range(0..=1440)
                        .suffix(" min"),
                )
                .changed()
            {
                app.settings.recording.split_minutes = minutes;
                app.persist_settings(json!({ "recording": { "splitMinutes": minutes } }));
            }
            ui.label(tr("ou a cada"));
            let mut megabytes = app.settings.recording.split_mb;
            if ui
                .add(
                    egui::DragValue::new(&mut megabytes)
                        .range(0..=100_000)
                        .suffix(" MB"),
                )
                .changed()
            {
                app.settings.recording.split_mb = megabytes;
                app.persist_settings(json!({ "recording": { "splitMb": megabytes } }));
            }
        });
        hint(
                ui,
                color,
                tr("0 desliga a divisão. Cada trecho é um arquivo; a divisão acontece em quadros-chave."),
            );

        ui.add_space(12.0);

        // ---- Faixas de áudio gravadas no arquivo (pelo menos uma fica ligada)
        field_label(ui, color, tr("Faixas de áudio no arquivo"));
        ui.horizontal(|ui| {
            let mask = app.settings.recording.audio_tracks;
            for track in 0..6u8 {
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
        });
        hint(
            ui,
            color,
            tr("Útil para editar depois: ex. faixa 1 = tudo, faixa 2 = só o microfone"),
        );

        ui.add_space(12.0);

        // ---- Encoder da gravação (ou o mesmo da transmissão)
        let mut use_stream = app.settings.recording.use_stream_encoder;
        if ui
            .add(GlassToggle::new(&mut use_stream).label(tr("Usar o mesmo encoder da transmissão")))
            .changed()
        {
            app.settings.recording.use_stream_encoder = use_stream;
            app.persist_settings(json!({ "recording": { "useStreamEncoder": use_stream } }));
        }
        if use_stream {
            hint(
                ui,
                color,
                tr("A gravação usa as mesmas configurações de encoder da transmissão."),
            );
        } else {
            ui.add_space(10.0);
            encoder_controls(ui, app, EncoderTarget::Recording, EncoderPart::Basic, color);
            ui.add_space(12.0);
            encoder_controls(
                ui,
                app,
                EncoderTarget::Recording,
                EncoderPart::Advanced,
                color,
            );
        }
    });

    ui.add_space(14.0);

    // ================================================================ Replay
    theme::list_group(ui, Some(tr("Replay instantâneo")), |_g, ui| {
        ui.add_space(12.0);

        field_label(ui, color, tr("Duração do buffer de replay"));
        let mut seconds = app.settings.studio.replay_buffer_seconds;
        let commit = commit_slider(ui, &mut seconds, REPLAY_RANGE, " s");
        app.settings.studio.replay_buffer_seconds = seconds;
        if commit {
            app.persist_settings(json!({ "studio": { "replayBufferSeconds": seconds } }));
        }
        hint(
                ui,
                color,
                tr("A tecla de replay salva os últimos segundos indicados acima, mesmo depois do momento."),
            );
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

//! Ajustes de Saída & Gravação (pasta, formato, resolução, FPS, codec, bitrate).
//!
//! Chamado no topo de `show_settings_screen`. Cada alteração atualiza `app.settings`
//! na hora (para a UI refletir sem esperar) e persiste um patch camelCase via `persist_settings`.

use super::*;
use crate::protocol::{RecordingFormat, VideoCodec};
use crate::recorder::RecorderEngine;
use std::path::PathBuf;

/// (rótulo, chave no patch, valor)
const FORMATS: [(&str, &str, RecordingFormat); 4] = [
    ("MP4", "mp4", RecordingFormat::Mp4),
    ("MKV", "mkv", RecordingFormat::Mkv),
    ("MOV", "mov", RecordingFormat::Mov),
    ("WebM", "webm", RecordingFormat::Webm),
];

const RESOLUTIONS: [(&str, u32); 4] = [
    ("720p", 720),
    ("1080p", 1080),
    ("1440p", 1440),
    ("2160p", 2160),
];

const FPS_OPTIONS: [u32; 4] = [24, 30, 48, 60];

const CODECS: [(&str, &str, VideoCodec); 4] = [
    ("Auto", "auto", VideoCodec::Auto),
    ("H.264", "h264", VideoCodec::H264),
    ("VP9", "vp9", VideoCodec::Vp9),
    ("AV1", "av1", VideoCodec::Av1),
];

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
        RecordingFormat::Mp4 => "MP4 abre em qualquer player e celular.",
        RecordingFormat::Mkv => {
            "MKV sobrevive a falhas: se o app ou o sistema cair no meio da gravação, o vídeo continua válido."
        }
        RecordingFormat::Mov => "MOV funciona bem no macOS e em editores de vídeo.",
        RecordingFormat::Webm => "WebM é o arquivo bruto do gravador, sem conversão.",
    }
}

pub(crate) fn show_output_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();

    GlassCard::new()
        .elevation(GlassElevation::Elevated)
        .padding(Margin::same(16))
        .fill_width(true)
        .show(ui, |ui| {
            theme::section_heading(ui, "SAÍDA & GRAVAÇÃO", &prism);
            ui.add_space(10.0);

            // ---- Pasta da gravação
            let folder: PathBuf = app
                .settings
                .recording_dir
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_else(RecorderEngine::default_output_dir);
            ui.label(
                RichText::new("Pasta da gravação")
                    .size(12.5)
                    .semibold()
                    .color(prism.palette.text_secondary),
            );
            ui.label(
                RichText::new(folder.display().to_string())
                    .monospace()
                    .size(12.0)
                    .color(prism.palette.text_primary),
            );
            ui.horizontal(|ui| {
                if theme::button(
                    ui,
                    "Escolher pasta…",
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
                    "Abrir pasta",
                    BtnOpts::new(Btn::Secondary).icon(Icon::Folder),
                )
                .clicked()
                {
                    let _ = open::that(&folder);
                }
            });

            ui.add_space(12.0);

            // ---- Formato do arquivo
            ui.label(
                RichText::new("Formato do arquivo")
                    .size(12.5)
                    .semibold()
                    .color(prism.palette.text_secondary),
            );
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
            ui.label(
                RichText::new(format_hint(app.settings.recording.format))
                    .size(11.5)
                    .color(prism.palette.text_secondary),
            );

            ui.add_space(12.0);

            // ---- Resolução
            ui.label(
                RichText::new("Resolução")
                    .size(12.5)
                    .semibold()
                    .color(prism.palette.text_secondary),
            );
            let heights: Vec<u32> = RESOLUTIONS.iter().map(|(_, h)| *h).collect();
            let res_labels: Vec<&str> = RESOLUTIONS.iter().map(|(l, _)| *l).collect();
            let mut res_idx = nearest_index(
                &heights,
                app.settings.quality.max_height.unwrap_or(1080),
            );
            if ui
                .add(GlassSegmented::new(&mut res_idx, &res_labels).height(30.0))
                .changed()
            {
                let h = RESOLUTIONS[res_idx].1;
                app.settings.quality.max_height = Some(h);
                app.persist_settings(json!({ "quality": { "maxHeight": h } }));
            }

            ui.add_space(12.0);

            // ---- FPS
            ui.label(
                RichText::new("Quadros por segundo")
                    .size(12.5)
                    .semibold()
                    .color(prism.palette.text_secondary),
            );
            let fps_labels: Vec<String> = FPS_OPTIONS.iter().map(|f| f.to_string()).collect();
            let fps_refs: Vec<&str> = fps_labels.iter().map(String::as_str).collect();
            let mut fps_idx = nearest_index(&FPS_OPTIONS, app.settings.quality.fps);
            if ui
                .add(GlassSegmented::new(&mut fps_idx, &fps_refs).height(30.0))
                .changed()
            {
                let fps = FPS_OPTIONS[fps_idx];
                app.settings.quality.fps = fps;
                app.persist_settings(json!({ "quality": { "fps": fps } }));
            }

            ui.add_space(12.0);

            // ---- Bitrate máximo (arrastar atualiza a UI; persiste ao soltar)
            ui.label(
                RichText::new("Bitrate máximo")
                    .size(12.5)
                    .semibold()
                    .color(prism.palette.text_secondary),
            );
            let mut kbps = app.settings.quality.max_bitrate_kbps as f32;
            let resp = ui.add(
                GlassSlider::new(&mut kbps, 1000.0..=40000.0)
                    .suffix(" kbps")
                    .decimals(0),
            );
            if resp.changed() {
                app.settings.quality.max_bitrate_kbps = kbps.round() as u32;
            }
            if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                app.persist_settings(json!({
                    "quality": { "maxBitrateKbps": app.settings.quality.max_bitrate_kbps }
                }));
            }

            ui.add_space(12.0);

            // ---- Codec de vídeo
            ui.label(
                RichText::new("Codec de vídeo")
                    .size(12.5)
                    .semibold()
                    .color(prism.palette.text_secondary),
            );
            let mut codec_idx = CODECS
                .iter()
                .position(|(_, _, c)| *c == app.settings.quality.codec)
                .unwrap_or(0);
            let codec_labels: Vec<&str> = CODECS.iter().map(|(l, _, _)| *l).collect();
            if ui
                .add(GlassSegmented::new(&mut codec_idx, &codec_labels).height(30.0))
                .changed()
            {
                let (_, key, codec) = CODECS[codec_idx];
                app.settings.quality.codec = codec;
                app.persist_settings(json!({ "quality": { "codec": key } }));
            }
        });
}

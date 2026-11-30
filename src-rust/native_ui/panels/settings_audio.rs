//! Ajustes de Áudio (equivalente a Ajustes → Áudio do OBS, na parte de saída): taxa de
//! amostragem (44,1 ou 48 kHz) e layout de canais (Mono até 7.1).
//!
//! Dono: subagente "Áudio de saída". Chamado logo após Ajustes → Vídeo. Mesmo padrão dos outros
//! painéis: a UI atualiza `app.settings.audio_output` na hora e persiste um patch camelCase via
//! `persist_settings`. Vale para a próxima transmissão ou gravação; nada muda no que já está no ar.
//! A transmissão fica em estéreo no máximo (RTMP/FLV, SRT e WHIP); a gravação recebe o layout todo.

use super::*;
use crate::protocol::ChannelLayout;

/// Taxas oferecidas (Hz, rótulo). 48 kHz é o padrão do mixer.
const SAMPLE_RATES: [(u32, &str); 2] = [(44_100, "44,1 kHz"), (48_000, "48 kHz — padrão")];

/// Layouts oferecidos (valor, rótulo). Estéreo é o padrão.
const LAYOUTS: [(ChannelLayout, &str); 7] = [
    (ChannelLayout::Mono, "Mono"),
    (ChannelLayout::Stereo, "Estéreo — padrão"),
    (ChannelLayout::TwoPointOne, "2.1"),
    (ChannelLayout::Quad, "4.0"),
    (ChannelLayout::FourPointOne, "4.1"),
    (ChannelLayout::FivePointOne, "5.1"),
    (ChannelLayout::SevenPointOne, "7.1"),
];

fn field_label(ui: &mut Ui, color: egui::Color32, text: &str) {
    ui.label(RichText::new(text).size(12.5).semibold().color(color));
}

fn hint(ui: &mut Ui, color: egui::Color32, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(color));
}

pub(crate) fn show_audio_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let color = prism.palette.text_secondary;
    let audio = app.settings.audio_output.clone();

    GlassCard::new()
        .elevation(GlassElevation::Elevated)
        .padding(Margin::same(16))
        .fill_width(true)
        .show(ui, |ui| {
            theme::section_heading(ui, tr("ÁUDIO"), &prism);
            ui.add_space(10.0);
            hint(
                ui,
                prism.palette.accent,
                tr("Mudanças valem na próxima transmissão/gravação."),
            );
            ui.add_space(8.0);

            // ---- Taxa de amostragem
            field_label(ui, color, tr("Taxa de amostragem"));
            let mut rate_idx = SAMPLE_RATES
                .iter()
                .position(|(hz, _)| *hz == audio.sample_rate)
                .unwrap_or(1);
            let rate_labels: Vec<&str> = SAMPLE_RATES.iter().map(|(_, l)| tr(l)).collect();
            theme::GlassCombo::from_id_salt("audio_sample_rate")
                .selected_text(rate_labels[rate_idx])
                .width(200.0)
                .show_ui(ui, |ui| {
                    for (i, label) in rate_labels.iter().enumerate() {
                        if ui.selectable_value(&mut rate_idx, i, *label).changed() {
                            let hz = SAMPLE_RATES[i].0;
                            app.settings.audio_output.sample_rate = hz;
                            persist_audio(app, json!({ "sampleRate": hz }));
                        }
                    }
                });
            hint(
                ui,
                color,
                tr("Taxa do áudio enviado ao encoder. Opus (WebM e WHIP) usa sempre 48 kHz."),
            );

            ui.add_space(12.0);

            // ---- Canais
            field_label(ui, color, tr("Canais"));
            let mut layout_idx = LAYOUTS
                .iter()
                .position(|(l, _)| *l == audio.channel_layout)
                .unwrap_or(1);
            let layout_labels: Vec<&str> = LAYOUTS.iter().map(|(_, l)| tr(l)).collect();
            theme::GlassCombo::from_id_salt("audio_channel_layout")
                .selected_text(layout_labels[layout_idx])
                .width(200.0)
                .show_ui(ui, |ui| {
                    for (i, label) in layout_labels.iter().enumerate() {
                        if ui.selectable_value(&mut layout_idx, i, *label).changed() {
                            let layout = LAYOUTS[i].0;
                            app.settings.audio_output.channel_layout = layout;
                            persist_audio(
                                app,
                                json!({ "channelLayout": serde_json::to_value(layout).unwrap_or(Value::Null) }),
                            );
                        }
                    }
                });
            hint(
                ui,
                color,
                tr("A transmissão usa no máximo estéreo; gravações recebem o layout completo"),
            );
        });
}

fn persist_audio(app: &mut PrismCastNativeApp, patch: Value) {
    app.persist_settings(json!({ "audioOutput": patch }));
}

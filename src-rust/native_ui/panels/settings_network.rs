//! Ajustes de Rede da transmissão: reconexão automática e atraso da transmissão.
//!
//! Chamado logo depois de `show_output_settings` em Ajustes. Mesmo padrão de `settings_output`:
//! a UI atualiza `app.settings` na hora e persiste só o trecho alterado via `persist_settings`.
//! As mudanças valem na próxima transmissão (o motor lê a política ao iniciar).

use super::*;
use std::ops::RangeInclusive;

const RECONNECT_DELAY_RANGE: RangeInclusive<f32> = 1.0..=120.0;
const RECONNECT_MAX_RANGE: RangeInclusive<f32> = 0.0..=100.0;
const STREAM_DELAY_RANGE: RangeInclusive<f32> = 0.0..=1800.0;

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
    let resp = ui.add(GlassSlider::new(&mut v, range).suffix(suffix).decimals(0));
    if resp.changed() {
        *value = v.round() as u32;
    }
    resp.drag_stopped() || (resp.changed() && !resp.dragged())
}

/// Rótulo do máximo de tentativas: `0` significa sem limite.
fn max_retries_label(max: u32) -> String {
    if max == 0 {
        tr("sem limite").to_string()
    } else {
        max.to_string()
    }
}

pub(crate) fn show_network_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let color = prism.palette.text_secondary;

    GlassCard::new()
        .elevation(GlassElevation::Elevated)
        .padding(Margin::same(16))
        .fill_width(true)
        .show(ui, |ui| {
            theme::section_heading(ui, tr("REDE"), &prism);
            ui.add_space(10.0);

            // ---- Reconexão automática
            let mut enabled = app.settings.network.reconnect_enabled;
            if ui
                .add(GlassToggle::new(&mut enabled).label(tr("Reconectar automaticamente")))
                .changed()
            {
                app.settings.network.reconnect_enabled = enabled;
                app.persist_settings(json!({ "network": { "reconnectEnabled": enabled } }));
            }
            hint(
                ui,
                color,
                tr("Se a conexão cair, o PrismCast tenta de novo sozinho enquanto a transmissão estiver ligada."),
            );

            ui.add_space(12.0);

            // ---- Espera entre tentativas
            field_label(ui, color, tr("Esperar entre tentativas"));
            let mut delay = app.settings.network.reconnect_delay_sec;
            let commit = commit_slider(ui, &mut delay, RECONNECT_DELAY_RANGE, " s");
            app.settings.network.reconnect_delay_sec = delay;
            if commit {
                app.persist_settings(json!({ "network": { "reconnectDelaySec": delay } }));
            }

            ui.add_space(12.0);

            // ---- Máximo de tentativas (0 = sem limite)
            field_label(ui, color, tr("Máximo de tentativas"));
            ui.horizontal(|ui| {
                let mut max = app.settings.network.reconnect_max_retries;
                let commit = commit_slider(ui, &mut max, RECONNECT_MAX_RANGE, "");
                app.settings.network.reconnect_max_retries = max;
                if commit {
                    app.persist_settings(json!({ "network": { "reconnectMaxRetries": max } }));
                }
                ui.label(
                    RichText::new(max_retries_label(app.settings.network.reconnect_max_retries))
                        .size(12.5)
                        .color(color),
                );
            });

            ui.add_space(12.0);

            // ---- Atraso da transmissão
            field_label(ui, color, tr("Atraso da transmissão"));
            let mut stream_delay = app.settings.network.stream_delay_sec;
            let commit = commit_slider(ui, &mut stream_delay, STREAM_DELAY_RANGE, " s");
            app.settings.network.stream_delay_sec = stream_delay;
            if commit {
                app.persist_settings(json!({ "network": { "streamDelaySec": stream_delay } }));
            }
            hint(
                ui,
                color,
                tr("Útil para evitar stream sniping; o chat fica atrasado em relação ao vídeo."),
            );
            hint(
                ui,
                color,
                tr("O atraso vale na próxima transmissão e só no caminho Zero-Disconnect (RTMP persistente, ativo por padrão). No modo FFmpeg direto ele é ignorado."),
            );

            ui.add_space(12.0);
            hint(
                ui,
                color,
                tr("Destinos personalizados aceitam srt://host:porta (a chave vira streamid), rist://host:porta (a chave vira secret), whip:// ou https:// para WHIP (a chave é o token) e hls+file:///pasta ou hls+https://host/caminho para HLS (a chave vai como Bearer). WHIP exige FFmpeg 7.1 ou mais novo; RIST exige FFmpeg com librist."),
            );
            hint(ui, color, tr("Mudanças de rede valem na próxima transmissão."));
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_retries_reads_as_no_limit() {
        // O texto pode estar em inglês se outro teste trocou o idioma; o que importa é não ser "0".
        assert_ne!(max_retries_label(0), "0");
        assert_eq!(max_retries_label(20), "20");
    }
}

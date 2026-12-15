//! Ajustes de Rede da transmissão: reconexão automática e atraso da transmissão.
//!
//! Fase 2c: listas agrupadas (Reconexão, Atraso). Mesmo padrão de `settings_output`: a UI atualiza
//! `app.settings` na hora e persiste só o trecho alterado via `persist_settings`. As mudanças valem
//! na próxima transmissão (o motor lê a política ao iniciar).

use super::*;
use std::ops::RangeInclusive;

const RECONNECT_DELAY_RANGE: RangeInclusive<f32> = 1.0..=120.0;
const RECONNECT_MAX_RANGE: RangeInclusive<f32> = 0.0..=100.0;
const STREAM_DELAY_RANGE: RangeInclusive<f32> = 0.0..=1800.0;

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

/// Rótulo do máximo de tentativas: `0` significa sem limite.
fn max_retries_label(max: u32) -> String {
    if max == 0 {
        tr("sem limite").to_string()
    } else {
        max.to_string()
    }
}

pub(crate) fn show_network_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);

    theme::list_group(ui, Some(tr("Reconexão")), |g, ui| {
        let mut enabled = app.settings.network.reconnect_enabled;
        g.row(
            ui,
            tr("Reconectar automaticamente"),
            Some(tr("Se a conexão cair, o PrismCast tenta de novo sozinho enquanto a transmissão estiver ligada.")),
            |ui| {
                if theme::toggle(ui, &mut enabled).changed() {
                    app.settings.network.reconnect_enabled = enabled;
                    app.persist_settings(json!({ "network": { "reconnectEnabled": enabled } }));
                }
            },
        );

        g.block(ui, |ui| {
            ui.label(theme::text(
                ui,
                tr("Esperar entre tentativas"),
                13.5,
                FontWeight::Medium,
                p.fg,
            ));
            let mut delay = app.settings.network.reconnect_delay_sec;
            let commit = commit_slider(ui, &mut delay, RECONNECT_DELAY_RANGE, " s");
            app.settings.network.reconnect_delay_sec = delay;
            if commit {
                app.persist_settings(json!({ "network": { "reconnectDelaySec": delay } }));
            }
        });

        // Máximo de tentativas (0 = sem limite)
        g.block(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(theme::text(
                    ui,
                    tr("Máximo de tentativas"),
                    13.5,
                    FontWeight::Medium,
                    p.fg,
                ));
                ui.add_space(8.0);
                ui.label(theme::num_text(
                    ui,
                    max_retries_label(app.settings.network.reconnect_max_retries),
                    12.0,
                    FontWeight::Medium,
                    p.fg_2,
                ));
            });
            let mut max = app.settings.network.reconnect_max_retries;
            let commit = commit_slider(ui, &mut max, RECONNECT_MAX_RANGE, "");
            app.settings.network.reconnect_max_retries = max;
            if commit {
                app.persist_settings(json!({ "network": { "reconnectMaxRetries": max } }));
            }
        });
    });

    theme::list_group(ui, Some(tr("Atraso")), |g, ui| {
        g.block(ui, |ui| {
            ui.label(theme::text(ui, tr("Atraso da transmissão"), 13.5, FontWeight::Medium, p.fg));
            ui.label(theme::text(
                ui,
                tr("Útil para evitar stream sniping; o chat fica atrasado em relação ao vídeo."),
                12.0,
                FontWeight::Regular,
                p.fg_3,
            ));
            let mut stream_delay = app.settings.network.stream_delay_sec;
            let commit = commit_slider(ui, &mut stream_delay, STREAM_DELAY_RANGE, " s");
            app.settings.network.stream_delay_sec = stream_delay;
            if commit {
                app.persist_settings(json!({ "network": { "streamDelaySec": stream_delay } }));
            }
            ui.label(theme::text(
                ui,
                tr("O atraso vale na próxima transmissão e só no caminho Zero-Disconnect (RTMP persistente, ativo por padrão). No modo FFmpeg direto ele é ignorado."),
                11.5,
                FontWeight::Regular,
                p.fg_3,
            ));
        });
    });

    ui.label(theme::text(
        ui,
        tr("Destinos personalizados aceitam srt://host:porta (a chave vira streamid), rist://host:porta (a chave vira secret), whip:// ou https:// para WHIP (a chave é o token) e hls+file:///pasta ou hls+https://host/caminho para HLS (a chave vai como Bearer). WHIP exige FFmpeg 7.1 ou mais novo; RIST exige FFmpeg com librist."),
        11.5,
        FontWeight::Regular,
        p.fg_3,
    ));
    ui.add_space(6.0);
    ui.label(theme::text(
        ui,
        tr("Mudanças de rede valem na próxima transmissão."),
        11.5,
        FontWeight::Regular,
        theme::SPEC_YELLOW,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_retries_reads_as_no_limit() {
        assert_eq!(max_retries_label(0), tr("sem limite"));
        assert_eq!(max_retries_label(3), "3");
    }
}

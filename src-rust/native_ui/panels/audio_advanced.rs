//! Janela "Propriedades avançadas de áudio" (paridade com o OBS): uma linha por canal com
//! nome, volume, mono, balanço, sincronia, monitoramento e faixas 1–6.

use super::*;
use crate::protocol::{AudioMonitorMode, MAX_DB, MIN_DB};

/// Faixa de sincronia aceita pelo motor (`AudioChannel::normalize`, limitada pelo tamanho do
/// atraso de 2 s da linha de atraso do mixer).
const SYNC_MS_MIN: i32 = -2000;
const SYNC_MS_MAX: i32 = 2000;
const BALANCE_WIDTH: f32 = 150.0;

/// Desenha a janela de propriedades avançadas enquanto `app.audio_advanced_open` estiver ativo.
pub(crate) fn show_audio_advanced_window(app: &mut PrismCastNativeApp, ctx: &Context) {
    let prism = ctx.prism_theme();
    let mut open = app.audio_advanced_open;
    let mut dirty = false;
    let audio_before = app.settings.audio_mixer.channels.clone();

    egui::Window::new(tr("Propriedades avançadas de áudio"))
        .open(&mut open)
        .resizable(true)
        .collapsible(false)
        .default_width(820.0)
        .default_height(420.0)
        .show(ctx, |ui| {
            if app.settings.audio_mixer.channels.is_empty() {
                theme::empty_state(
                    ui,
                    Icon::Volume,
                    tr("Sem canais de áudio"),
                    tr("Adicione um canal de aplicativo."),
                );
                return;
            }

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Grid::new("audio_advanced_grid")
                        .num_columns(7)
                        .spacing([14.0, 8.0])
                        .striped(true)
                        .show(ui, |ui| {
                            for head in [
                                tr("Nome"),
                                tr("Volume"),
                                tr("Mono"),
                                tr("Balanço"),
                                tr("Sincronia"),
                                tr("Monitoramento"),
                                tr("Faixas 1–6"),
                            ] {
                                ui.label(theme::text(
                                    ui,
                                    head,
                                    11.0,
                                    FontWeight::Semibold,
                                    prism.palette.text_muted,
                                ));
                            }
                            ui.end_row();

                            for ch in app.settings.audio_mixer.channels.iter_mut() {
                                ui.add(
                                    egui::Label::new(theme::text(
                                        ui,
                                        &ch.name,
                                        12.5,
                                        FontWeight::Medium,
                                        if ch.muted {
                                            prism.palette.text_muted
                                        } else {
                                            prism.palette.text_primary
                                        },
                                    ))
                                    .truncate(),
                                );

                                if ui
                                    .add(
                                        egui::DragValue::new(&mut ch.volume_db)
                                            .range(MIN_DB..=MAX_DB)
                                            .speed(0.1)
                                            .fixed_decimals(1)
                                            .suffix(" dB"),
                                    )
                                    .changed()
                                {
                                    dirty = true;
                                }

                                if ui.add(GlassToggle::new(&mut ch.mono)).changed() {
                                    dirty = true;
                                }

                                ui.vertical(|ui| {
                                    let resp = ui.add_sized(
                                        [BALANCE_WIDTH, 22.0],
                                        GlassSlider::new(&mut ch.balance, -1.0..=1.0).decimals(2),
                                    );
                                    if resp.double_clicked() {
                                        ch.balance = 0.0;
                                        dirty = true;
                                    } else if resp.changed() {
                                        dirty = true;
                                    }
                                    balance_ticks(ui, prism.palette.text_muted);
                                });

                                let mut sync = ch.sync_offset_ms;
                                if ui
                                    .add(
                                        egui::DragValue::new(&mut sync)
                                            .range(SYNC_MS_MIN..=SYNC_MS_MAX)
                                            .speed(1.0)
                                            .suffix(" ms"),
                                    )
                                    .changed()
                                {
                                    ch.sync_offset_ms = sync;
                                    dirty = true;
                                }

                                let mon_label = |m: AudioMonitorMode| match m {
                                    AudioMonitorMode::Off => tr("Desligado"),
                                    AudioMonitorMode::Monitor => tr("Monitorar e enviar"),
                                    AudioMonitorMode::MonitorOnly => tr("Apenas monitorar"),
                                };
                                egui::ComboBox::from_id_salt(("audio_adv_monitor", &ch.id))
                                    .width(170.0)
                                    .selected_text(mon_label(ch.monitor))
                                    .show_ui(ui, |ui| {
                                        for m in [
                                            AudioMonitorMode::Off,
                                            AudioMonitorMode::Monitor,
                                            AudioMonitorMode::MonitorOnly,
                                        ] {
                                            if ui
                                                .selectable_value(&mut ch.monitor, m, mon_label(m))
                                                .clicked()
                                            {
                                                dirty = true;
                                            }
                                        }
                                    });

                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 3.0;
                                    for track in 0..6u8 {
                                        let bit = 1u8 << track;
                                        let on = ch.tracks & bit != 0;
                                        if ui
                                            .selectable_label(on, (track + 1).to_string())
                                            .on_hover_text(format!(
                                                "{} {}",
                                                tr("Incluir na faixa"),
                                                track + 1
                                            ))
                                            .clicked()
                                        {
                                            ch.tracks ^= bit;
                                            dirty = true;
                                        }
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });
        });

    app.audio_advanced_open = open;
    app.commit_audio_undo(&audio_before);
    if dirty {
        app.persist_audio();
    }
}

/// Marcas E / C / D sob o balanço (esquerda, centro, direita).
fn balance_ticks(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(BALANCE_WIDTH, 12.0), egui::Sense::hover());
    let font = egui::FontId::proportional(9.5);
    let p = ui.painter();
    p.text(
        rect.left_top(),
        egui::Align2::LEFT_TOP,
        tr("E"),
        font.clone(),
        color,
    );
    p.text(
        rect.center_top(),
        egui::Align2::CENTER_TOP,
        tr("C"),
        font.clone(),
        color,
    );
    p.text(
        rect.right_top(),
        egui::Align2::RIGHT_TOP,
        tr("D"),
        font,
        color,
    );
}

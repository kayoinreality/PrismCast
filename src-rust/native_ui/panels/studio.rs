//! Workspace do Estúdio: inspetor, docks inferiores e palco central.

#[allow(unused_imports)]
use super::*;

// ------------------------------------------------------------------ Workspace do Estúdio

pub(crate) fn show_studio_workspace(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let h_aspect =
        app.settings.video.base_width as f32 / app.settings.video.base_height.max(1) as f32;
    let ctx = ui.ctx().clone();
    let prism = ctx.prism_theme();
    // Modo ao vivo: durante a transmissão só Palco, Cenas e Chat ficam à vista.
    let focus = app.motion.settings_hidden(
        app.multistream.active,
        app.settings.live_mode.hide_settings_when_live,
    );

    // 1. Inspetor à direita (Propriedades / Multichat)
    egui::Panel::right("studio_right_panel")
        .default_size(320.0)
        .size_range(276.0..=440.0)
        .show_separator_line(false)
        .frame(Frame::NONE.inner_margin(Margin {
            left: 2,
            right: GUTTER,
            top: 2,
            bottom: 2,
        }))
        .show(ui, |ui| {
            let panel_h = ui.available_height();
            GlassPanel::new()
                .padding(Margin::same(12))
                .min_height((panel_h - 24.0).max(180.0))
                .show(ui, |ui| {
                    if focus {
                        show_chat_panel(app, ui);
                        return;
                    }
                    let mut idx = match app.right_tab {
                        RightTab::Properties => 0usize,
                        RightTab::Chat => 1usize,
                    };
                    let chat_label = if app.chat_messages.is_empty() {
                        tr("Chat").to_string()
                    } else {
                        format!("Chat · {}", app.chat_messages.len().min(999))
                    };
                    if ui
                        .add(
                            GlassSegmented::new(
                                &mut idx,
                                &[tr("Propriedades"), chat_label.as_str()],
                            )
                            .fill_width(true)
                            .height(30.0),
                        )
                        .changed()
                    {
                        app.right_tab = if idx == 0 {
                            RightTab::Properties
                        } else {
                            RightTab::Chat
                        };
                    }
                    ui.add_space(12.0);
                    match app.right_tab {
                        RightTab::Properties => show_properties_panel(app, ui),
                        RightTab::Chat => show_chat_panel(app, ui),
                    }
                });
        });

    // 2. Dock inferior (Cenas | Fontes | Mixer de Áudio)
    egui::Panel::bottom("studio_bottom_dock")
        .default_size(262.0)
        .size_range(200.0..=400.0)
        .resizable(true)
        .show_separator_line(false)
        .frame(Frame::NONE.inner_margin(Margin {
            left: 2,
            right: 2,
            top: 4,
            bottom: 2,
        }))
        .show(ui, |ui| {
            let total_w = ui.available_width();
            let gap = 8.0;
            let col_scenes_w = (total_w * 0.26).clamp(200.0, 300.0);
            let col_sources_w = (total_w * 0.34).clamp(240.0, 400.0);
            let col_mixer_w = (total_w - col_scenes_w - col_sources_w - gap * 2.0).max(240.0);
            let dock_h = ui.available_height();

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                let cols: Vec<(f32, fn(&mut PrismCastNativeApp, &mut Ui))> = if focus {
                    vec![(total_w, show_scenes_dock)]
                } else {
                    vec![
                        (col_scenes_w, show_scenes_dock),
                        (col_sources_w, show_sources_dock),
                        (col_mixer_w, show_mixer_dock),
                    ]
                };
                for (w, f) in cols {
                    ui.allocate_ui_with_layout(
                        Vec2::new(w, dock_h),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            GlassPanel::new()
                                .padding(Margin::symmetric(10, 10))
                                .min_height((dock_h - 20.0).max(140.0))
                                .show(ui, |ui| f(app, ui));
                        },
                    );
                }
            });
        });

    // 3. Palco central
    egui::CentralPanel::default()
        .frame(Frame::NONE.inner_margin(Margin::symmetric(6, 4)))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height(30.0);
                let scene_name = app
                    .editing_scene()
                    .map(|s| s.name.clone())
                    .unwrap_or_else(|| tr("Cena principal").into());
                let studio_mode = app.settings.scenes.studio_mode;
                theme::chip(
                    ui,
                    if studio_mode {
                        tr("Prévia")
                    } else {
                        tr("Cena")
                    },
                    if studio_mode {
                        theme::SPEC_TEAL
                    } else {
                        prism.palette.text_secondary
                    },
                );
                ui.label(theme::text(
                    ui,
                    truncate(&scene_name, 32),
                    14.0,
                    FontWeight::Semibold,
                    prism.palette.text_primary,
                ));
                let n_items = app.editing_scene().map(|s| s.items.len()).unwrap_or(0);
                ui.label(theme::num_text(
                    ui,
                    format!("{n_items} {}", tr("fontes")),
                    12.0,
                    FontWeight::Regular,
                    prism.palette.text_muted,
                ));

                if app.settings.studio.dual_output_enabled && !studio_mode {
                    ui.add_space(10.0);
                    let mut idx = usize::from(app.edit_vertical);
                    if ui
                        .add(
                            GlassSegmented::new(&mut idx, &[tr("Editar 16:9"), tr("Editar 9:16")])
                                .height(26.0),
                        )
                        .changed()
                    {
                        app.edit_vertical = idx == 1;
                    }
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // Modo ao vivo: preferência persistida + revelação temporária dos ajustes.
                    let mut hide = app.settings.live_mode.hide_settings_when_live;
                    if ui
                        .checkbox(&mut hide, tr("Ocultar ajustes durante a live"))
                        .changed()
                    {
                        app.settings.live_mode.hide_settings_when_live = hide;
                        app.persist_settings(
                            json!({ "liveMode": { "hideSettingsWhenLive": hide } }),
                        );
                    }
                    if app.multistream.active
                        && app.settings.live_mode.hide_settings_when_live
                        && theme::button(
                            ui,
                            if app.motion.settings_revealed() {
                                tr("Ocultar ajustes")
                            } else {
                                tr("Mostrar ajustes")
                            },
                            BtnOpts::new(Btn::Ghost).icon(Icon::Settings).small(),
                        )
                        .clicked()
                    {
                        app.motion.toggle_settings_reveal();
                    }
                    if studio_mode
                        && theme::button(
                            ui,
                            &format!(
                                "Transição · {}",
                                transition_label(app.settings.scenes.transition_type)
                            ),
                            BtnOpts::new(Btn::Tally).icon(Icon::Swap).small(),
                        )
                        .on_hover_text(tr("Leva a prévia para o programa"))
                        .clicked()
                        && !app.settings.scenes.preview_scene_id.is_empty()
                    {
                        app.settings.scenes.active_scene_id =
                            app.settings.scenes.preview_scene_id.clone();
                        app.persist_scenes();
                    }
                    let can_undo = app.undo_history.undo_len() > 0;
                    if theme::button(
                        ui,
                        tr("Desfazer"),
                        BtnOpts::new(Btn::Ghost)
                            .icon(Icon::Undo)
                            .small()
                            .enabled(can_undo),
                    )
                    .on_hover_text(format!(
                        "Ctrl+Z · {} passos no histórico",
                        app.undo_history.undo_len()
                    ))
                    .clicked()
                    {
                        app.undo();
                    }
                });
            });

            ui.add_space(4.0);

            let stage_area_h = (ui.available_height() - 26.0).max(160.0);
            let mut stage_actions: Vec<StageAction> = Vec::new();
            let editing_scene = app.editing_scene().cloned();
            let program_scene = app.program_scene().cloned();
            let selected_id = app.selected_item_id.clone();
            let dual = app.settings.studio.dual_output_enabled;
            let studio_mode = app.settings.scenes.studio_mode;
            let live = app.multistream.active;

            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), stage_area_h),
                Layout::left_to_right(Align::Center),
                |ui| {
                    if studio_mode {
                        let half_w = (ui.available_width() - 8.0) * 0.5;
                        ui.allocate_ui(Vec2::new(half_w, stage_area_h), |ui| {
                            show_stage_viewport(
                                ui,
                                "stage_preview",
                                tr("PRÉVIA · EDITÁVEL"),
                                theme::SPEC_TEAL,
                                app.tex_studio_preview
                                    .as_ref()
                                    .or(app.tex_program_h.as_ref()),
                                editing_scene.as_ref(),
                                h_aspect,
                                false,
                                true,
                                selected_id.as_deref(),
                                &app.capture_statuses,
                                &mut app.stage_interaction,
                                &mut stage_actions,
                            );
                        });
                        ui.add_space(8.0);
                        ui.allocate_ui(Vec2::new(half_w, stage_area_h), |ui| {
                            let mut dummy = StageInteraction::default();
                            let mut ignored = Vec::new();
                            show_stage_viewport(
                                ui,
                                "stage_program_ro",
                                if live {
                                    tr("PROGRAMA · NO AR")
                                } else {
                                    tr("PROGRAMA")
                                },
                                theme::TALLY,
                                app.tex_program_h.as_ref(),
                                program_scene.as_ref(),
                                h_aspect,
                                false,
                                false,
                                None,
                                &app.capture_statuses,
                                &mut dummy,
                                &mut ignored,
                            );
                        });
                    } else if dual {
                        let vert_w = (stage_area_h * 9.0 / 16.0 + 22.0).clamp(184.0, 340.0);
                        let horiz_w = (ui.available_width() - vert_w - 8.0).max(240.0);
                        ui.allocate_ui(Vec2::new(horiz_w, stage_area_h), |ui| {
                            show_stage_viewport(
                                ui,
                                "stage_h",
                                if live {
                                    tr("NO AR · 16:9")
                                } else {
                                    tr("16:9 · HORIZONTAL")
                                },
                                if live {
                                    theme::TALLY
                                } else if !app.edit_vertical {
                                    prism.palette.accent
                                } else {
                                    prism.palette.text_muted
                                },
                                app.tex_program_h.as_ref(),
                                editing_scene.as_ref(),
                                h_aspect,
                                false,
                                !app.edit_vertical,
                                selected_id.as_deref(),
                                &app.capture_statuses,
                                &mut app.stage_interaction,
                                &mut stage_actions,
                            );
                        });
                        ui.add_space(8.0);
                        ui.allocate_ui(Vec2::new(vert_w, stage_area_h), |ui| {
                            show_stage_viewport(
                                ui,
                                "stage_v",
                                tr("9:16 · VERTICAL"),
                                if app.edit_vertical {
                                    prism.palette.accent
                                } else {
                                    prism.palette.text_muted
                                },
                                app.tex_program_v.as_ref(),
                                editing_scene.as_ref(),
                                h_aspect,
                                true,
                                app.edit_vertical,
                                selected_id.as_deref(),
                                &app.capture_statuses,
                                &mut app.stage_interaction,
                                &mut stage_actions,
                            );
                        });
                    } else {
                        show_stage_viewport(
                            ui,
                            "stage_main",
                            if live {
                                tr("NO AR · 16:9")
                            } else {
                                tr("PALCO · 16:9")
                            },
                            if live {
                                theme::TALLY
                            } else {
                                prism.palette.accent
                            },
                            app.tex_program_h.as_ref(),
                            editing_scene.as_ref(),
                            h_aspect,
                            false,
                            true,
                            selected_id.as_deref(),
                            &app.capture_statuses,
                            &mut app.stage_interaction,
                            &mut stage_actions,
                        );
                    }
                },
            );

            if !stage_actions.is_empty() {
                app.apply_stage_actions(stage_actions);
            }

            // Dicas de atalho em capas de tecla
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let muted = prism.palette.text_muted;
                let hint = |ui: &mut Ui, s: &str| {
                    ui.label(theme::text(ui, s, 11.0, FontWeight::Regular, muted));
                };
                let avail = ui.available_width();
                let start = ((avail - 600.0) * 0.5).max(0.0);
                ui.add_space(start);
                hint(ui, tr("Arraste para mover ·"));
                theme::kbd(ui, "Shift");
                hint(ui, tr("solta proporção ·"));
                theme::kbd(ui, "Alt");
                hint(ui, tr("recorta ·"));
                theme::kbd(ui, "←↑↓→");
                hint(ui, tr("ajuste fino ·"));
                theme::kbd(ui, "Del");
                hint(ui, tr("remove ·"));
                theme::kbd(ui, "Ctrl Z");
                hint(ui, tr("desfaz"));
            });
        });

    if let Some(ch_id) = app.filter_channel_id.clone() {
        show_audio_filters_modal(app, &ctx, &ch_id);
    }
    if app.audio_advanced_open {
        show_audio_advanced_window(app, &ctx);
    }
}

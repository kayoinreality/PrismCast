//! Workspace do Estúdio: docks reorganizáveis (faixa inferior e barra lateral) e palco central.

#[allow(unused_imports)]
use super::*;
use crate::native_ui::layout::{self, DockArea, DOCK_GAP};
use crate::native_ui::motion::fade_scale_in;
use crate::protocol::DockId;
use egui::{Id, Rect, Sense, Stroke, StrokeKind};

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

    let layout_now = app.settings.ui_appearance.dock_layout.clone();
    // Docks ocultos mantêm a animação zerada, para fazer fade ao reaparecer.
    for id in &layout_now.hidden {
        let _ = fade_scale_in(&ctx, reveal_id(*id), false);
    }

    let metrics = layout::LayoutMetrics::from_ctx(&ctx);
    let avail_w = ui.available_width();
    let avail_h = ui.available_height();

    // 1. Docks da barra lateral direita (abas), montados a partir do layout salvo.
    let mut right_docks: Vec<DockId> = layout_now
        .right
        .iter()
        .copied()
        .filter(|d| !focus || *d == DockId::Chat)
        .collect();
    let mut bottom_docks: Vec<DockId> = layout_now
        .bottom
        .iter()
        .copied()
        .filter(|d| !focus || *d == DockId::Scenes)
        .collect();
    let right_max_w = (avail_w - 480.0).max(layout::RIGHT_MIN_W);
    let right_w = layout::right_panel_width(layout_now.right_width, &metrics, avail_w);

    // Reflow responsivo (só apresentação, o layout salvo não muda): em janelas estreitas o Mixer
    // vira aba do painel direito; em janelas baixas a faixa inferior vira uma coluna com abas.
    let right_reserved = if right_docks.is_empty() { 0.0 } else { right_w };
    let plan = layout::bottom_plan(&metrics, &bottom_docks, avail_w - right_reserved - 4.0);
    if plan.mixer_to_right {
        bottom_docks.retain(|d| *d != DockId::Mixer);
        if !right_docks.contains(&DockId::Mixer) {
            right_docks.push(DockId::Mixer);
        }
    }

    let mut right_rect: Option<Rect> = None;
    if !right_docks.is_empty() {
        let right_resp = egui::Panel::right("studio_right_panel")
            .exact_size(right_w)
            .show_separator_line(false)
            .frame(Frame::NONE.inner_margin(Margin {
                left: 2,
                right: GUTTER,
                top: 2,
                bottom: 2,
            }))
            .show(ui, |ui| {
                // Alça de redimensionamento na borda esquerda da barra.
                let full = ui.max_rect();
                let handle = Rect::from_min_size(full.min, Vec2::new(6.0, full.height()));
                let hr = ui
                    .interact(handle, Id::unique("studio_right_splitter"), Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                if hr.dragged() {
                    app.settings.ui_appearance.dock_layout.right_width = (right_w
                        - hr.drag_delta().x)
                        .min(right_max_w)
                        .max(layout::RIGHT_MIN_W);
                }
                if hr.drag_stopped() {
                    app.persist_appearance();
                }

                // O conteúdo mora num Ui filho preso à área do painel: se ele for mais largo (ou
                // mais alto) que o painel, só é recortado. Crescer o Ui do próprio painel faria o
                // egui deslocar o retângulo reservado e os vizinhos passariam por cima dele.
                let body = ui.available_rect_before_wrap();
                show_in_rect(ui, body, body, "studio_right_body", |ui| {
                    let panel_h = ui.available_height();
                    flat_dock(ui, Margin::same(12), (panel_h - 24.0).max(180.0), |ui| {
                        if focus {
                            // Modo ao vivo: só o chat, sem abas.
                            show_dock_body(app, ui, DockId::Chat);
                            return;
                        }
                        // Ao vivo sem seleção, o painel vira o chat automaticamente (SPEC §3.3).
                        let live_no_sel = app.multistream.active
                            && app.selected_item_id.is_none()
                            && right_docks.contains(&DockId::Chat);
                        let active = if live_no_sel {
                            DockId::Chat
                        } else {
                            active_right_dock(app, &right_docks)
                        };
                        let mut idx = right_docks.iter().position(|d| *d == active).unwrap_or(0);
                        let labels: Vec<String> =
                            right_docks.iter().map(|d| tab_label(app, *d)).collect();
                        let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                        // Scenes/Fontes/Mixer já trazem o próprio cabeçalho com as ações.
                        let own_header =
                            matches!(active, DockId::Scenes | DockId::Sources | DockId::Mixer);
                        ui.horizontal(|ui| {
                            let actions_w = if own_header { 0.0 } else { 40.0 };
                            let seg_w = (ui.available_width() - actions_w).max(120.0);
                            ui.allocate_ui(Vec2::new(seg_w, 30.0), |ui| {
                                if let Some(i) =
                                    theme::segmented(ui, &seg_items(&refs), idx, true, 30.0)
                                {
                                    idx = i;
                                    app.right_tab = RightTab::from_dock(right_docks[idx]);
                                }
                            });
                            if !own_header {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    dock_actions(app, ui, active);
                                });
                            }
                        });
                        // Abas inativas zeram a animação: a aba que entra faz fade ao ser escolhida.
                        for d in right_docks.iter().filter(|d| **d != active) {
                            let _ = fade_scale_in(&ctx, reveal_id(*d), false);
                        }
                        ui.add_space(12.0);
                        ui.scope(|ui| {
                            ui.set_opacity(reveal(&ctx, active));
                            show_dock_body(app, ui, active);
                        });
                    });
                });
            });
        right_rect = Some(right_resp.response.rect);
    }

    // 2. Faixa inferior: docks lado a lado, com splitters entre eles e na borda superior.
    let bottom_max_h = layout::bottom_panel_max_height(avail_h);
    let bottom_h = layout::bottom_panel_height(layout_now.bottom_height, &metrics, avail_h);
    let mut bottom_rect: Option<Rect> = None;
    let mut col_rects: Vec<(DockId, Rect)> = Vec::new();
    if !bottom_docks.is_empty() {
        let bottom_resp = egui::Panel::bottom("studio_bottom_dock")
            .exact_size(bottom_h)
            .show_separator_line(false)
            .frame(Frame::NONE.inner_margin(Margin {
                left: 2,
                right: 2,
                top: 4,
                bottom: 2,
            }))
            .show(ui, |ui| {
                let full = ui.max_rect();
                let handle = Rect::from_min_size(full.min, Vec2::new(full.width(), 6.0));
                let hr = ui
                    .interact(handle, Id::unique("studio_bottom_splitter"), Sense::drag())
                    .on_hover_cursor(egui::CursorIcon::ResizeVertical);
                if hr.dragged() {
                    app.settings.ui_appearance.dock_layout.bottom_height = (bottom_h
                        - hr.drag_delta().y)
                        .min(bottom_max_h)
                        .max(layout::BOTTOM_MIN_H);
                }
                if hr.drag_stopped() {
                    app.persist_appearance();
                }

                // Cada coluna é um Ui filho preso ao próprio retângulo (ver o painel direito).
                let body = ui.available_rect_before_wrap();
                let total_w = body.width();
                let dock_h = body.height();
                let n = bottom_docks.len();
                if plan.tabbed {
                    // Janela baixa: uma única coluna com abas, para devolver altura ao palco.
                    for id in &bottom_docks {
                        col_rects.push((*id, body));
                    }
                    let active = bottom_active_tab(&ctx, &bottom_docks);
                    show_in_rect(ui, body, body, "studio_bottom_tabs", |ui| {
                        flat_dock(
                            ui,
                            Margin::symmetric(10, 10),
                            (dock_h - 20.0).max(140.0),
                            |ui| {
                                let mut idx =
                                    bottom_docks.iter().position(|d| *d == active).unwrap_or(0);
                                let labels: Vec<String> =
                                    bottom_docks.iter().map(|d| tab_label(app, *d)).collect();
                                let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                                ui.allocate_ui(Vec2::new(ui.available_width(), 30.0), |ui| {
                                    if let Some(i) =
                                        theme::segmented(ui, &seg_items(&refs), idx, true, 30.0)
                                    {
                                        idx = i;
                                        ctx.data_mut(|d| {
                                            d.insert_temp(bottom_tab_id(), bottom_docks[idx]);
                                        });
                                    }
                                });
                                // Abas inativas zeram a animação: a que entra faz fade ao ser escolhida.
                                for d in bottom_docks.iter().filter(|d| **d != active) {
                                    let _ = fade_scale_in(&ctx, reveal_id(*d), false);
                                }
                                ui.add_space(8.0);
                                ui.scope(|ui| {
                                    ui.set_opacity(reveal(&ctx, active));
                                    show_dock_with_header(app, ui, active);
                                });
                            },
                        );
                    });
                } else {
                    let widths = layout::bottom_column_widths(&layout_now, &bottom_docks, total_w);
                    let mut x = body.min.x;
                    for (i, id) in bottom_docks.iter().copied().enumerate() {
                        let col = Rect::from_min_size(
                            egui::pos2(x, body.min.y),
                            Vec2::new(widths[i], dock_h),
                        );
                        // O recorte tem meia folga de cada lado só para não cortar a sombra do vidro.
                        let clip = col.expand2(Vec2::new(DOCK_GAP * 0.5, 0.0));
                        show_in_rect(ui, col, clip, ("studio_bottom_col", id), |ui| {
                            ui.set_opacity(reveal(&ctx, id));
                            flat_dock(
                                ui,
                                Margin::symmetric(10, 10),
                                (dock_h - 20.0).max(140.0),
                                |ui| show_dock_with_header(app, ui, id),
                            );
                        });
                        col_rects.push((id, col));
                        x += widths[i];
                        if i + 1 < n {
                            let gap_rect = Rect::from_min_size(
                                egui::pos2(x, body.min.y),
                                Vec2::new(DOCK_GAP, dock_h),
                            );
                            let gap = ui
                                .interact(
                                    gap_rect,
                                    Id::unique(("studio_bottom_gap", i)),
                                    Sense::drag(),
                                )
                                .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                            // Hairline entre as colunas da doca (SPEC §3.3); mais clara ao arrastar.
                            let p = theme::pal(ui);
                            let line = if gap.hovered() || gap.dragged() {
                                p.line_2
                            } else {
                                p.line
                            };
                            let cx = gap_rect.center().x.round() + 0.5;
                            ui.painter().vline(
                                cx,
                                gap_rect.y_range(),
                                egui::Stroke::new(1.0, line),
                            );
                            if gap.dragged() {
                                layout::drag_column_splitter(
                                    &mut app.settings.ui_appearance.dock_layout,
                                    &bottom_docks,
                                    total_w,
                                    i,
                                    gap.drag_delta().x,
                                );
                            }
                            if gap.drag_stopped() {
                                app.persist_appearance();
                            }
                            x += DOCK_GAP;
                        }
                    }
                }
            });
        bottom_rect = Some(bottom_resp.response.rect);
    }

    // 3. Palco central
    egui::CentralPanel::default()
        .frame(Frame::NONE.inner_margin(Margin::symmetric(6, 4)))
        .show(ui, |ui| {
            // Barra do palco (SPEC §3.3): 40 px. À esquerda, o modo de saída (16:9 | 9:16 | Ambos);
            // à direita, o estado ao vivo (saúde por destino) e as ações da cena.
            let studio_mode = app.settings.scenes.studio_mode;
            let live = app.multistream.active;
            let header_w = ui.available_width();
            ui.allocate_ui_with_layout(
                Vec2::new(header_w, 40.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_max_width(header_w);
                    ui.set_min_height(40.0);
                    ui.set_max_height(40.0);
                    ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                    if studio_mode {
                        theme::chip(ui, tr("Prévia"), theme::SPEC_TEAL);
                    } else {
                        stage_mode_segmented(app, ui);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !studio_mode {
                            ui.label(theme::text(
                                ui,
                                tr("Ajustar à janela"),
                                11.5,
                                FontWeight::Regular,
                                prism.palette.text_muted,
                            ));
                            ui.add_space(12.0);
                        }
                        if live {
                            // Saúde por destino, em ordem da esquerda para a direita. Os chips usam no
                            // máximo metade da barra: os que não cabem viram "+N" (não empurram o palco).
                            let dests: Vec<crate::protocol::DestinationStatus> =
                                app.multistream.destinations.clone();
                            let budget = (header_w * 0.5 - 24.0).max(0.0);
                            let mut used = 0.0_f32;
                            let mut chips: Vec<(String, String, Color32)> = Vec::new();
                            let mut hidden = 0usize;
                            for d in dests.iter().rev() {
                                let name = app
                                    .settings
                                    .destinations
                                    .iter()
                                    .find(|x| x.id == d.id)
                                    .map(|x| x.name.clone())
                                    .unwrap_or_else(|| d.id.clone());
                                let level = crate::native_ui::motion::health_level(
                                    &d.state,
                                    d.error.is_some(),
                                    d.bitrate_kbps,
                                );
                                let col = match level {
                                    crate::native_ui::motion::HealthLevel::Good => theme::METER_OK,
                                    crate::native_ui::motion::HealthLevel::Warning => {
                                        theme::METER_WARN
                                    }
                                    crate::native_ui::motion::HealthLevel::Critical => {
                                        theme::METER_CLIP
                                    }
                                };
                                let mbps = format!("{:.1} Mbps", d.bitrate_kbps as f32 / 1000.0);
                                let w = theme::health_chip_width(ui, &name, &mbps) + 6.0;
                                if used + w <= budget {
                                    used += w;
                                    chips.push((name, mbps, col));
                                } else {
                                    hidden += 1;
                                }
                            }
                            // `chips` está da direita para a esquerda (layout right_to_left).
                            if hidden > 0 {
                                ui.label(theme::num_text(
                                    ui,
                                    format!("+{hidden}"),
                                    11.0,
                                    FontWeight::Regular,
                                    prism.palette.text_muted,
                                ));
                                ui.add_space(6.0);
                            }
                            for (name, mbps, col) in &chips {
                                theme::health_chip(ui, name, mbps, *col);
                                ui.add_space(6.0);
                            }
                        }
                        {
                            // Revelação temporária dos ajustes durante a live (a preferência fica em Configurações).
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
                                        "{} · {}",
                                        tr("Transição"),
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
                        }
                    });
                },
            );

            ui.add_space(4.0);
            show_stage_banners(app, ui);

            let stage_area_h = (ui.available_height() - 26.0).max(160.0);
            let mut stage_actions: Vec<StageAction> = Vec::new();
            let editing_scene = app.editing_scene().cloned();
            let program_scene = app.program_scene().cloned();
            let selected_id = app.selected_item_id.clone();
            let dual = app.settings.studio.dual_output_enabled;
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
                    } else if dual && stage_view(&ctx, dual) == 1 {
                        // 9:16 (SPEC §3.3): o palco mostra só a saída vertical.
                        ui.allocate_ui(Vec2::new(ui.available_width(), stage_area_h), |ui| {
                            show_stage_viewport(
                                ui,
                                "stage_v_only",
                                tr("9:16 · VERTICAL"),
                                prism.palette.accent,
                                app.tex_program_v.as_ref(),
                                editing_scene.as_ref(),
                                h_aspect,
                                true,
                                true,
                                selected_id.as_deref(),
                                &app.capture_statuses,
                                &mut app.stage_interaction,
                                &mut stage_actions,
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

            // Dica de atalhos abaixo do palco, em `FG_4` com teclas (SPEC §3.3).
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let faint = theme::palette(ui.ctx()).fg_4;
                let hint = |ui: &mut Ui, s: &str| {
                    ui.label(theme::text(ui, s, 11.0, FontWeight::Regular, faint));
                };
                let avail = ui.available_width();
                let start = ((avail - 330.0) * 0.5).max(0.0);
                ui.add_space(start);
                theme::kbd(ui, "Shift");
                hint(ui, tr("proporção livre"));
                ui.add_space(6.0);
                theme::kbd(ui, "Alt");
                hint(ui, tr("recortar"));
                ui.add_space(6.0);
                theme::kbd(ui, "Tab");
                hint(ui, tr("só o palco"));
            });
        });

    // Arraste de dock: destaca as áreas válidas e encaixa o dock ao soltar a alça.
    if let Some(drag) = layout::drag_get(&ctx) {
        let pointer_down = ctx.input(|i| i.pointer.any_down());
        let pos = ctx.input(|i| i.pointer.latest_pos()).or(drag.pos);
        if pointer_down {
            let accent = prism.palette.accent;
            let hot_bottom = bottom_rect.zip(pos).is_some_and(|(r, p)| r.contains(p));
            let hot_right = right_rect.zip(pos).is_some_and(|(r, p)| r.contains(p));
            for (rect, hot) in [(bottom_rect, hot_bottom), (right_rect, hot_right)] {
                if let Some(r) = rect {
                    let fill = accent.gamma_multiply(if hot { 0.18 } else { 0.06 });
                    let edge = Stroke::new(
                        if hot { 2.0 } else { 1.0 },
                        accent.gamma_multiply(if hot { 0.9 } else { 0.45 }),
                    );
                    ui.painter().rect_filled(r, 10.0, fill);
                    ui.painter().rect_stroke(r, 10.0, edge, StrokeKind::Inside);
                }
            }
            ctx.request_repaint();
        } else {
            layout::drag_set(&ctx, None);
            if let Some(p) = pos {
                if bottom_rect.is_some_and(|r| r.contains(p)) {
                    // Posição = quantos docks da faixa (sem o arrastado) ficam à esquerda do ponteiro.
                    let mut index = 0;
                    for d in layout_now.bottom.iter().filter(|d| **d != drag.id) {
                        match col_rects.iter().find(|(c, _)| c == d) {
                            Some((_, r)) if r.center().x < p.x => index += 1,
                            _ => break,
                        }
                    }
                    let dl = &mut app.settings.ui_appearance.dock_layout;
                    dl.insert_at(drag.id, DockArea::Bottom, index);
                    app.persist_appearance();
                } else if right_rect.is_some_and(|r| r.contains(p)) {
                    let dl = &mut app.settings.ui_appearance.dock_layout;
                    dl.insert_at(drag.id, DockArea::Right, usize::MAX);
                    app.persist_appearance();
                }
            }
        }
    }

    if let Some(ch_id) = app.filter_channel_id.clone() {
        show_audio_filters_modal(app, &ctx, &ch_id);
    }
    if app.audio_advanced_open {
        show_audio_advanced_window(app, &ctx);
    }
}

// ------------------------------------------------------------------ Docks: auxiliares

/// Rótulos de abas em itens de segmentado (sem ícone).
fn seg_items<'a>(labels: &[&'a str]) -> Vec<(Option<Icon>, &'a str)> {
    labels.iter().map(|l| (None, *l)).collect()
}

/// Coluna de dock sem moldura de vidro (SPEC §3.3): fundo preto, colunas separadas por hairline.
fn flat_dock<R>(ui: &mut Ui, pad: Margin, min_h: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::NONE
        .inner_margin(pad)
        .show(ui, |ui| {
            ui.set_min_height(min_h);
            add(ui)
        })
        .inner
}

/// Visão do palco com saída dupla: 0 = só 16:9 (saída dupla desligada), 1 = só 9:16, 2 = ambas.
/// Guardada só na memória do egui; sem saída dupla vale sempre 0.
fn stage_view(ctx: &egui::Context, dual: bool) -> usize {
    if !dual {
        return 0;
    }
    ctx.data(|d| d.get_temp::<usize>(stage_view_id()))
        .unwrap_or(2)
}

fn stage_view_id() -> Id {
    Id::NULL.with("stage_view_mode")
}

/// Segmentado 16:9 | 9:16 | Ambos da barra do palco (SPEC §3.3). Liga às ações existentes:
/// saída dupla vertical (`dual_output_enabled`) e alvo de edição (`edit_vertical`). Em "Ambos",
/// aparece o alternador "Editar 16:9 | 9:16", que escolhe a saída que recebe as edições.
/// Tempo sem sinal de microfone, ao vivo, até o aviso aparecer (SPEC §3.6: "há 30 s").
const MIC_SILENT_WARN_SECS: u64 = 30;
/// Abaixo deste nível (dB) o microfone conta como sem sinal.
const MIC_SILENT_DB: f32 = -66.0;

/// Avisos fixos no topo do palco (SPEC §3.6): problemas contínuos que o app já detecta — destino
/// que não conectou, bitrate reduzido pelo ABR e microfone sem sinal ao vivo. Somem quando a
/// condição acaba. Usa só dados que o motor já envia (status de destinos, telemetria, níveis).
fn show_stage_banners(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let live = app.multistream.active;
    let now = std::time::Instant::now();

    // Microfone: quanto tempo ao vivo ele está abaixo do limiar de sinal.
    let mic = app
        .settings
        .audio_mixer
        .channels
        .iter()
        .find(|c| c.kind == AudioChannelKind::Mic && !c.muted)
        .and_then(|c| app.audio_levels.get(&c.id).map(|l| l.peak_db));
    let mic_silent = live && mic.is_some_and(|db| db < MIC_SILENT_DB);
    if mic_silent {
        app.mic_silent_since.get_or_insert(now);
    } else {
        app.mic_silent_since = None;
    }
    let mic_silent_long = app
        .mic_silent_since
        .is_some_and(|t| now.duration_since(t).as_secs() >= MIC_SILENT_WARN_SECS);

    let mut banners: Vec<(theme::BannerTone, String, String, Vec<&'static str>, u8)> = Vec::new();

    if live {
        // Destinos que falharam ao conectar (um aviso por destino, no máximo dois).
        for st in app
            .multistream
            .destinations
            .iter()
            .filter(|d| d.state == "error")
            .take(2)
        {
            let name = app
                .settings
                .destinations
                .iter()
                .find(|d| d.id == st.id)
                .map(|d| d.name.clone())
                .unwrap_or_else(|| st.id.clone());
            let raw = st.error.as_deref().unwrap_or("");
            let friendly = crate::native_ui::errors::humanize(raw);
            // Sem tradução conhecida, o detalhe bruto do motor diz mais do que o título genérico.
            let reason = if friendly.detail.trim().is_empty() {
                friendly.title.clone()
            } else {
                friendly.detail.clone()
            };
            let others_live = app
                .multistream
                .destinations
                .iter()
                .any(|d| d.state == "live");
            let tail = if others_live {
                tr("As outras plataformas continuam no ar.")
            } else {
                ""
            };
            let detail = format!("{reason} {tail}").trim().to_string();
            banners.push((
                theme::BannerTone::Error,
                format!("{name} {}", tr("não conectou.")),
                detail,
                vec![tr("Abrir Destinos")],
                1,
            ));
        }

        // ABR: bitrate agregado reduzido em relação ao configurado.
        let t = &app.telemetry;
        let configured: u32 = app
            .settings
            .destinations
            .iter()
            .filter(|d| d.enabled && d.has_key)
            .map(|d| d.bitrate_kbps)
            .sum();
        if t.abr_active && configured > 0 && t.abr_target_bitrate_kbps > 0 {
            let target = t.abr_target_bitrate_kbps;
            if f64::from(target) < f64::from(configured) * 0.9 {
                banners.push((
                    theme::BannerTone::Warn,
                    tr("Upload instável.").to_string(),
                    tr("Bitrate reduzido de {a} para {b} kbps. Ele volta sozinho quando a rede estabilizar.")
                        .replace("{a}", &theme::format_thousands(configured))
                        .replace("{b}", &theme::format_thousands(target)),
                    vec![tr("Detalhes")],
                    2,
                ));
            }
        }
    }

    if mic_silent_long {
        banners.push((
            theme::BannerTone::Warn,
            format!("{} {MIC_SILENT_WARN_SECS} s.", tr("Microfone sem sinal há")),
            tr("Confira se ele está silenciado no sistema.").to_string(),
            vec![tr("Abrir áudio")],
            3,
        ));
    }

    if banners.is_empty() {
        return;
    }
    let mut clicked: Option<(u8, usize)> = None;
    for (tone, title, detail, actions, id) in &banners {
        let acts: Vec<&str> = actions.iter().map(|a| a.as_ref()).collect();
        if let Some(i) = theme::banner(ui, *tone, title, detail, &acts) {
            clicked = Some((*id, i));
        }
        ui.add_space(8.0);
    }
    match clicked {
        Some((1, _)) => app.active_tab = NavTab::Destinations,
        Some((2, _)) => app.active_tab = NavTab::Destinations,
        Some((3, _)) => app.audio_advanced_open = true,
        _ => {}
    }
}

fn stage_mode_segmented(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let dual = app.settings.studio.dual_output_enabled;
    let view = stage_view(ui.ctx(), dual);
    let items = [(None, "16:9"), (None, "9:16"), (None, tr("Ambos"))];
    if let Some(i) = theme::segmented(ui, &items, view, false, 28.0) {
        match i {
            0 => {
                app.settings.studio.dual_output_enabled = false;
                app.edit_vertical = false;
            }
            1 => {
                app.settings.studio.dual_output_enabled = true;
                app.edit_vertical = true;
            }
            _ => app.settings.studio.dual_output_enabled = true,
        }
        ui.ctx().data_mut(|d| d.insert_temp(stage_view_id(), i));
        app.persist_studio();
    }
    if dual && view == 2 {
        ui.add_space(8.0);
        let edit = [(None, tr("Editar 16:9")), (None, tr("Editar 9:16"))];
        if let Some(i) = theme::segmented(ui, &edit, usize::from(app.edit_vertical), false, 24.0) {
            app.edit_vertical = i == 1;
        }
    }
}

fn reveal_id(id: DockId) -> egui::Id {
    egui::Id::unique(("dock_reveal", id))
}

/// Progresso 0..1 da entrada de um dock (fade, com o helper de movimento do app).
fn reveal(ctx: &egui::Context, id: DockId) -> f32 {
    fade_scale_in(ctx, reveal_id(id), true)
}

/// Executa `add` num Ui filho preso a `rect`, com o desenho recortado em `clip`.
///
/// Crescer o conteúdo não altera o Ui pai nem o retângulo reservado: o excedente é só recortado,
/// então um dock largo demais nunca invade o vizinho nem desloca o painel que o contém.
fn show_in_rect<R>(
    ui: &mut Ui,
    rect: Rect,
    clip: Rect,
    salt: impl egui::AsIdSalt,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(salt)
            .max_rect(rect)
            .layout(Layout::top_down(Align::LEFT)),
    );
    child.shrink_clip_rect(clip);
    add(&mut child)
}

fn bottom_tab_id() -> Id {
    Id::unique("studio_bottom_tab")
}

/// Aba ativa da faixa inferior em modo de abas (janela baixa); não é persistida.
fn bottom_active_tab(ctx: &egui::Context, docks: &[DockId]) -> DockId {
    let wanted = ctx.data(|d| d.get_temp::<DockId>(bottom_tab_id()));
    match wanted {
        Some(w) if docks.contains(&w) => w,
        _ => docks[0],
    }
}

/// Aba ativa da barra lateral; cai no primeiro dock se a aba salva não estiver mais nela.
fn active_right_dock(app: &PrismCastNativeApp, right: &[DockId]) -> DockId {
    let wanted = app.right_tab.dock();
    if right.contains(&wanted) {
        wanted
    } else {
        right[0]
    }
}

fn tab_label(app: &PrismCastNativeApp, id: DockId) -> String {
    match id {
        DockId::Chat if !app.chat_messages.is_empty() => format!(
            "{} · {}",
            layout::dock_title(id),
            app.chat_messages.len().min(999)
        ),
        _ => layout::dock_title(id).to_string(),
    }
}

/// Conteúdo de um dock, sem cabeçalho próprio.
fn show_dock_body(app: &mut PrismCastNativeApp, ui: &mut Ui, id: DockId) {
    match id {
        DockId::Scenes => show_scenes_dock(app, ui),
        DockId::Sources => show_sources_dock(app, ui),
        DockId::Mixer => show_mixer_dock(app, ui),
        DockId::Properties => show_properties_panel(app, ui),
        DockId::Chat => show_chat_panel(app, ui),
    }
}

/// Dock da faixa inferior. Cenas, Fontes e Mixer já trazem o cabeçalho com as ações; Propriedades
/// e Chat ganham um cabeçalho com o título e o menu aqui.
fn show_dock_with_header(app: &mut PrismCastNativeApp, ui: &mut Ui, id: DockId) {
    if matches!(id, DockId::Scenes | DockId::Sources | DockId::Mixer) {
        show_dock_body(app, ui, id);
        return;
    }
    let prism = ui.ctx().prism_theme();
    theme::dock_header(ui, layout::dock_title(id), None, &prism, |ui| {
        dock_actions(app, ui, id);
    });
    show_dock_body(app, ui, id);
}

//! Moldura do app: barra superior, barra de status, trilho lateral, modal de saída e toast.

#[allow(unused_imports)]
use super::*;
use crate::native_ui::layout;
use crate::protocol::{DockLayout, SpectrumLevel, ALL_DOCKS};
use egui::{pos2, vec2, Rect, Sense, Stroke, StrokeKind};
use egui_prismglass::PrismTheme;

// ------------------------------------------------------------------ Barra Superior

/// Altura da barra superior (SPEC §3.1).
const TOP_BAR_H: f32 = 44.0;
/// Espaço entre os grupos e botões da barra.
const BAR_GAP: f32 = 8.0;
/// Altura dos controles da barra superior.
const BAR_CTRL_H: f32 = 28.0;
/// Largura do campo de busca central (SPEC §3.1).
const BAR_SEARCH_W: f32 = 340.0;
/// Largura estimada da pílula ao vivo (usada só para centralizá-la).
const BAR_LIVE_PILL_W: f32 = 236.0;
/// Menor largura que o centro precisa para não se sobrepor aos grupos laterais.
const BAR_CENTER_MIN_W: f32 = 40.0;

/// Liga/desliga a tela de pausa ("Volto já").
fn toggle_privacy_shield(app: &mut PrismCastNativeApp) {
    app.settings.studio.privacy_shield_active = !app.settings.studio.privacy_shield_active;
    app.persist_studio();
}

/// Liga/desliga o Modo Estúdio (prévia editável + programa).
fn toggle_studio_mode(app: &mut PrismCastNativeApp) {
    app.settings.scenes.studio_mode = !app.settings.scenes.studio_mode;
    if app.settings.scenes.studio_mode && app.settings.scenes.preview_scene_id.is_empty() {
        app.settings.scenes.preview_scene_id = app.settings.scenes.active_scene_id.clone();
    }
    app.persist_scenes();
}

/// Botão só de ícone da barra superior (ghost, 28 px).
fn bar_icon_button(ui: &mut Ui, icon: Icon, tooltip: &str, active: bool) -> egui::Response {
    theme::button(
        ui,
        "",
        BtnOpts::new(Btn::Ghost)
            .icon(icon)
            .selected(active)
            .height(BAR_CTRL_H),
    )
    .on_hover_text(tooltip)
}

pub(crate) fn show_top_bar(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let p = theme::palette(ui.ctx());
    let metrics = layout::LayoutMetrics::from_ctx(ui.ctx());
    let compact = metrics.wclass == layout::WidthClass::S;
    let live = app.multistream.active;
    let reduce = app.settings.ui_appearance.reduce_motion;
    let beam_on = live
        && app.settings.ui_appearance.live_beam
        && app.settings.ui_appearance.spectrum != SpectrumLevel::Off;

    egui::Panel::top("prismcast_top_bar")
        .exact_size(TOP_BAR_H)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(p.black).inner_margin(Margin {
            left: 12,
            right: 12,
            top: 0,
            bottom: 0,
        }))
        .show(ui, |ui| {
            let inner = ui.max_rect();
            // Hairline da base, a largura total da janela (a margem lateral fica de fora).
            let outer = inner.expand2(vec2(12.0, 0.0));
            ui.painter().hline(
                outer.x_range(),
                outer.bottom() - 0.5,
                Stroke::new(1.0, p.line),
            );

            // Três zonas medidas em sequência: ações (direita) primeiro, depois o contexto
            // (esquerda) no vão restante, e o centro (busca ou pílula ao vivo) por último.
            let right_rect = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(inner)
                        .layout(Layout::right_to_left(Align::Center)),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = BAR_GAP;
                        show_bar_actions(app, ui, compact, &prism);
                    },
                )
                .response
                .rect;

            let left_limit = right_rect.left() - BAR_GAP * 2.0 - BAR_CENTER_MIN_W;
            let left_clip = Rect::from_min_max(
                inner.min,
                pos2(left_limit.max(inner.left()), inner.bottom()),
            );
            let left_rect = ui
                .scope_builder(
                    egui::UiBuilder::new()
                        .max_rect(left_clip)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        ui.set_clip_rect(ui.clip_rect().intersect(left_clip));
                        ui.spacing_mut().item_spacing.x = BAR_GAP;
                        show_context_group(app, ui, metrics.wclass, &prism);
                    },
                )
                .response
                .rect;

            let avail_l = left_rect.right().min(left_clip.right()) + BAR_GAP;
            let avail_r = right_rect.left() - BAR_GAP;
            let want = if live {
                BAR_LIVE_PILL_W
            } else if compact {
                BAR_CTRL_H
            } else {
                BAR_SEARCH_W
            };
            let w = want.min((avail_r - avail_l).max(0.0));
            let x = (inner.center().x - w * 0.5).min(avail_r - w).max(avail_l);
            let center_rect = Rect::from_min_size(pos2(x, inner.top()), vec2(w, inner.height()));
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(center_rect)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(center_rect));
                    show_center_group(app, ui, compact, live, reduce);
                },
            );

            if beam_on {
                let beam = Rect::from_min_max(
                    pos2(outer.left(), outer.bottom() - 2.0),
                    outer.right_bottom(),
                );
                theme::paint_live_beam(ui, beam, !reduce);
            }
            // Ocupa a área toda para que o painel não encolha ao conteúdo.
            ui.allocate_rect(inner, Sense::hover());
        });
}

/// Grupo esquerdo: marca, separador e o seletor de cena (ou o título da aba fora do estúdio).
fn show_context_group(
    app: &mut PrismCastNativeApp,
    ui: &mut Ui,
    wclass: layout::WidthClass,
    prism: &PrismTheme,
) {
    let (mark, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
    theme::paint_prism_logo(ui.painter(), mark, prism);
    ui.add_space(4.0);
    theme::vsep(ui, prism, 16.0);

    if app.active_tab != NavTab::Studio {
        ui.add_space(4.0);
        ui.label(theme::text(
            ui,
            tab_title(app.active_tab),
            13.0,
            FontWeight::Medium,
            prism.palette.text_secondary,
        ));
        return;
    }

    let scene_name = app
        .program_scene()
        .map(|s| s.name.clone())
        .unwrap_or_else(|| tr("Cena principal").into());
    let max_chars = match wclass {
        layout::WidthClass::S => 10,
        layout::WidthClass::M => 18,
        _ => 26,
    };
    let shown = truncate(&scene_name, max_chars);
    let font = theme::font(ui, 13.0, FontWeight::Medium);
    let galley =
        ui.painter()
            .layout_no_wrap(shown.clone(), font.clone(), prism.palette.text_primary);
    let w = 8.0 + 14.0 + 6.0 + galley.size().x + 6.0 + 12.0 + 8.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, BAR_CTRL_H), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = theme::palette(ui.ctx());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.ink_2);
    }
    let icon_rect = Rect::from_center_size(
        pos2(rect.left() + 8.0 + 7.0, rect.center().y),
        Vec2::splat(14.0),
    );
    crate::native_ui::icons::paint_icon(ui.painter(), icon_rect, Icon::Layers, p.fg_3);
    let text_x = rect.left() + 8.0 + 14.0 + 6.0;
    ui.painter().galley(
        pos2(text_x, rect.center().y - galley.size().y * 0.5),
        galley,
        p.fg,
    );
    let chev = Rect::from_center_size(
        pos2(rect.right() - 8.0 - 6.0, rect.center().y),
        Vec2::splat(12.0),
    );
    crate::native_ui::icons::paint_icon(ui.painter(), chev, Icon::ChevronDown, p.fg_3);
    if shown != scene_name {
        resp.clone().on_hover_text(&scene_name);
    }

    // Lista de cenas: escolher uma troca a cena editada (prévia no Modo Estúdio).
    let active_id = app.editing_scene_id();
    let scenes: Vec<(String, String)> = app
        .settings
        .scenes
        .scenes
        .iter()
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect();
    let mut chosen: Option<String> = None;
    theme::show_glass_popup(&resp, |ui| {
        ui.set_min_width(220.0);
        ui.label(theme::text(
            ui,
            tr("Trocar de cena"),
            11.5,
            FontWeight::Medium,
            prism.palette.text_muted,
        ));
        for (id, name) in &scenes {
            let on = *id == active_id;
            if ui
                .add(egui::Button::selectable(on, name.as_str()))
                .clicked()
            {
                chosen = Some(id.clone());
                ui.close();
            }
        }
    });
    if let Some(id) = chosen {
        app.select_scene(id);
    }
}

/// Centro da barra: pílula ao vivo, ou o campo de busca (que abre a paleta de comandos).
/// Em faixa `S` a busca vira só o ícone de lupa.
fn show_center_group(
    app: &mut PrismCastNativeApp,
    ui: &mut Ui,
    compact: bool,
    live: bool,
    reduce: bool,
) {
    if live {
        let lw = BAR_LIVE_PILL_W - 40.0;
        let pad = ((ui.available_width() - lw) * 0.5).max(0.0);
        ui.add_space(pad);
        theme::live_pill(ui, live_uptime(app), None, reduce);
        return;
    }
    let hint = tr("Paleta de comandos: cenas, fontes, abas e ações ao vivo");
    let open = if compact {
        bar_icon_button(ui, Icon::Search, hint, false).clicked()
    } else {
        let p = theme::palette(ui.ctx());
        let (rect, resp) = ui.allocate_exact_size(
            vec2(ui.available_width().min(BAR_SEARCH_W), BAR_CTRL_H),
            Sense::click(),
        );
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if ui.is_rect_visible(rect) {
            let painter = ui.painter().clone();
            painter.rect_filled(rect, 8.0, p.ink_1);
            painter.rect_stroke(rect, 8.0, Stroke::new(1.0, p.line), StrokeKind::Inside);
            crate::native_ui::icons::paint_icon(
                &painter,
                Rect::from_center_size(
                    pos2(rect.left() + 17.0, rect.center().y),
                    Vec2::splat(14.0),
                ),
                Icon::Search,
                p.fg_3,
            );
            let label = truncate(
                tr("Buscar ou executar um comando"),
                ((rect.width() - 90.0) / 7.0).max(4.0) as usize,
            );
            let lg =
                painter.layout_no_wrap(label, theme::font(ui, 12.5, FontWeight::Regular), p.fg_3);
            painter.galley(
                pos2(rect.left() + 32.0, rect.center().y - lg.size().y * 0.5),
                lg,
                p.fg_3,
            );
            let kbd_w = 56.0;
            if rect.width() > 180.0 {
                let kr = Rect::from_min_size(
                    pos2(rect.right() - kbd_w - 8.0, rect.top() + 5.0),
                    vec2(kbd_w, 18.0),
                );
                let mut kb = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(kr)
                        .layout(Layout::left_to_right(Align::Center)),
                );
                theme::kbd(&mut kb, "Ctrl K");
            }
        }
        resp.on_hover_text(hint).clicked()
    };
    if open {
        let cmds = app.palette_commands();
        app.palette.open_with(cmds);
    }
}

/// Grupo direito (desenhado em `right_to_left`). Fora do ar: Transmitir · Gravar · mais · estado.
/// Ao vivo: Encerrar · Gravar · mais.
fn show_bar_actions(app: &mut PrismCastNativeApp, ui: &mut Ui, compact: bool, prism: &PrismTheme) {
    let live = app.multistream.active;
    let reduce = app.settings.ui_appearance.reduce_motion;

    if live {
        // CTA de encerrar: borda espectral animada (estática com "Reduzir movimento").
        let cta = theme::spectrum_button(ui, tr("Encerrar"), BAR_CTRL_H, !reduce);
        if cta.clicked() {
            app.request_end_live();
        }
    } else {
        let cta = theme::button(
            ui,
            tr("Transmitir"),
            BtnOpts::new(Btn::Accent)
                .icon(Icon::Broadcast)
                .height(BAR_CTRL_H),
        );
        app.go_live_anchor = Some(cta.rect);
        if cta.clicked() {
            app.request_go_live();
        }
        // Transição do CTA: brilho pulsante + flash da cor nova que se dissolve.
        let now = std::time::Instant::now();
        let lt = &app.motion.live_transition;
        if lt.is_active(now) {
            let glow = lt.pulse(now);
            let fade_out = 1.0 - lt.progress(now);
            let col = prism.palette.accent;
            let radius = egui::CornerRadius::same(8);
            ui.painter().rect_stroke(
                cta.rect.expand(2.0 + glow * 6.0),
                radius,
                egui::Stroke::new(2.0, col.gamma_multiply(0.9 * glow)),
                egui::StrokeKind::Outside,
            );
            ui.painter()
                .rect_filled(cta.rect, radius, col.gamma_multiply(0.3 * fade_out));
            ui.ctx().request_repaint();
        }
    }

    let recording = app.recorder.recording;
    let rec_label = if recording {
        let time = theme::format_hms(app.recorder.recordingDurationSec);
        if app.recorder.paused {
            format!("{} {time}", tr("PAUSADO"))
        } else {
            time
        }
    } else {
        tr("Gravar").to_string()
    };
    if theme::record_button(ui, &rec_label, recording, BAR_CTRL_H)
        .on_hover_text(tr("Gravação local MP4"))
        .clicked()
    {
        app.toggle_recording();
    }

    if recording {
        let (pause_label, pause_icon, pause_hint) = if app.recorder.paused {
            (
                tr("Retomar"),
                Icon::Record,
                tr("Retoma a gravação em um arquivo novo."),
            )
        } else {
            (
                tr("Pausar"),
                Icon::Pause,
                tr("Pausa a gravação; cada trecho vira um arquivo novo."),
            )
        };
        let label = if compact { "" } else { pause_label };
        if theme::button(
            ui,
            label,
            BtnOpts::new(Btn::Secondary)
                .icon(pause_icon)
                .selected(app.recorder.paused)
                .height(BAR_CTRL_H),
        )
        .on_hover_text(pause_hint)
        .clicked()
        {
            app.toggle_recording_pause();
        }
    }

    // Botão "mais": privacidade, modo estúdio, Replay e o menu principal.
    let more = bar_icon_button(ui, Icon::More, tr("Mais opções"), false);
    theme::glass_popup_show(
        egui::Popup::menu(&more).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
        |ui| show_more_menu(app, ui),
    );

    if !live {
        // Estado fora do ar, à esquerda dos botões.
        let p = theme::palette(ui.ctx());
        let label = tr("Fora do ar");
        let g = ui.painter().layout_no_wrap(
            label.to_owned(),
            theme::font(ui, 12.0, FontWeight::Regular),
            p.fg_3,
        );
        let w = 7.0 + 7.0 + g.size().x + 4.0;
        let (rect, _) = ui.allocate_exact_size(vec2(w, BAR_CTRL_H), Sense::hover());
        let cy = rect.center().y;
        ui.painter()
            .circle_filled(pos2(rect.left() + 3.5, cy), 3.5, p.fg_4);
        ui.painter()
            .galley(pos2(rect.left() + 14.0, cy - g.size().y * 0.5), g, p.fg_3);
    }
}

/// Conteúdo do botão "mais": privacidade, modo estúdio, Replay e o menu principal (Editar,
/// Projetores, Perfil, Coleção de cenas e Painéis).
fn show_more_menu(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    ui.set_min_width(230.0);
    let shield = app.settings.studio.privacy_shield_active;
    let studio = app.settings.scenes.studio_mode;
    let (mut s, mut m) = (shield, studio);
    if ui
        .checkbox(&mut s, tr("Tela de pausa (Volto já)"))
        .changed()
    {
        toggle_privacy_shield(app);
    }
    if ui
        .checkbox(&mut m, tr("Modo estúdio: prévia editável + programa"))
        .changed()
    {
        toggle_studio_mode(app);
    }
    if ui
        .button(tr("Replay"))
        .on_hover_text(tr("Salvar os últimos segundos do Replay Buffer"))
        .clicked()
    {
        app.save_replay();
        ui.close();
    }
    ui.separator();
    show_main_menu(app, ui);
}

/// Conteúdo do menu principal: cada item abre o submenu correspondente.
fn show_main_menu(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    ui.menu_button(tr("Editar"), |ui| {
        show_edit_menu(app, ui);
    });
    ui.menu_button(tr("Projetores"), |ui| {
        projectors::show_projector_menu(app, ui);
    });
    ui.menu_button(tr("Perfil"), |ui| {
        profiles_menu::show_library_menu(app, ui, profiles_menu::LibraryTarget::Profile);
    });
    ui.menu_button(tr("Coleção de cenas"), |ui| {
        profiles_menu::show_library_menu(app, ui, profiles_menu::LibraryTarget::Collection);
    });
    ui.menu_button(tr("Painéis"), |ui| {
        show_panels_menu(app, ui);
    });
}

/// Submenu "Editar": desfazer / refazer com o rótulo da última ação.
fn show_edit_menu(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let undo_text = app
        .undo_history
        .undo_label()
        .map(|l| format!("{}: {}", tr("Desfazer"), l));
    if ui
        .add_enabled(
            undo_text.is_some(),
            egui::Button::new(undo_text.unwrap_or_else(|| tr("Desfazer").into()))
                .shortcut_text("Ctrl Z"),
        )
        .clicked()
    {
        app.undo();
        ui.close();
    }
    let redo_text = app
        .undo_history
        .redo_label()
        .map(|l| format!("{}: {}", tr("Refazer"), l));
    if ui
        .add_enabled(
            redo_text.is_some(),
            egui::Button::new(redo_text.unwrap_or_else(|| tr("Refazer").into()))
                .shortcut_text("Ctrl Shift Z"),
        )
        .clicked()
    {
        app.redo();
        ui.close();
    }
}

// ------------------------------------------------------------------ Barra de Status

/// Altura da barra de status (SPEC §3.4).
const STATUS_BAR_H: f32 = 26.0;

/// Item de telemetria da barra de status: rótulo em `FG_3`, valor em `FG_2`, tudo em mono 11.
fn status_stat(ui: &mut Ui, label: &str, value: &str) {
    let p = theme::palette(ui.ctx());
    if !label.is_empty() {
        ui.label(theme::num_text(
            ui,
            label,
            11.0,
            FontWeight::Regular,
            p.fg_3,
        ));
    }
    ui.label(theme::num_text(
        ui,
        value,
        11.0,
        FontWeight::Regular,
        p.fg_2,
    ));
}

pub(crate) fn show_status_bar(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    if !app.settings.ui_appearance.show_status_bar {
        return;
    }
    // Amostras de bitrate por destino (1 Hz); sem live, o histórico é descartado.
    if app.multistream.active {
        let samples: Vec<(String, u32)> = app
            .multistream
            .destinations
            .iter()
            .map(|d| (d.id.clone(), d.bitrate_kbps))
            .collect();
        app.motion.record_bitrates(
            std::time::Instant::now(),
            samples.iter().map(|(id, k)| (id.as_str(), *k)),
        );
    } else {
        app.motion.clear_history();
    }
    let p = theme::palette(ui.ctx());
    egui::Panel::bottom("prismcast_status_bar")
        .exact_size(STATUS_BAR_H)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(p.black).inner_margin(Margin {
            left: 14,
            right: 14,
            top: 0,
            bottom: 0,
        }))
        .show(ui, |ui| {
            let full = ui.max_rect().expand2(vec2(14.0, 0.0));
            ui.painter()
                .hline(full.x_range(), full.top() + 0.5, Stroke::new(1.0, p.line));
            let t = &app.telemetry;
            let fps = if t.compositor_fps > 0.1 {
                t.compositor_fps
            } else {
                app.settings.studio.fps as f32
            };
            let fps_ok = t.target_fps == 0 || fps >= t.target_fps as f32 * 0.95;
            let failing = app
                .multistream
                .destinations
                .iter()
                .any(|d| d.error.is_some());
            let dot = if failing {
                theme::SPEC_RED
            } else if !fps_ok || t.dropped_frames > 0 {
                theme::SPEC_YELLOW
            } else {
                theme::SPEC_GREEN
            };
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                theme::status_dot(ui, dot, false);
                ui.spacing_mut().item_spacing.x = 16.0;
                status_stat(ui, "", &format!("{fps:.0} fps"));
                status_stat(ui, tr("render"), &format!("{:.1} ms", t.render_ms_p95));
                status_stat(ui, tr("perdidos"), &t.dropped_frames.to_string());
                if app.multistream.active && app.multistream.destinations.is_empty() {
                    let kbps = t.encode_bitrate_kbps;
                    status_stat(ui, tr("saída"), &format!("{kbps} kbps"));
                }
                let encoder = if !t.encoder.is_empty() {
                    t.encoder.clone()
                } else {
                    app.multistream.encoder.clone()
                };
                if !encoder.is_empty() {
                    status_stat(ui, tr("encoder"), &encoder);
                }
                let backend = if app.gpu_status.compositor_backend.is_empty() {
                    "wgpu".to_string()
                } else {
                    app.gpu_status.compositor_backend.clone()
                };
                let zero_copy = app.gpu_status.zero_copy_active || t.zero_copy_active;
                let gpu = if zero_copy {
                    format!("{backend} · {}", tr("zero-copy"))
                } else {
                    backend
                };
                status_stat(ui, tr("GPU"), &gpu);
                if t.external_clients > 0 {
                    status_stat(ui, "Stream Deck", &t.external_clients.to_string());
                }
                if app.lan_hosting {
                    status_stat(ui, "", tr("host LAN"));
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(theme::num_text(
                        ui,
                        format!("v{}", env!("CARGO_PKG_VERSION")),
                        11.0,
                        FontWeight::Regular,
                        p.fg_3,
                    ));
                    if app.virtual_cam.active {
                        ui.add_space(16.0);
                        status_stat(ui, "", tr("câmera virtual ligada"));
                    }
                });
            });
        });
}

// ------------------------------------------------------------------ Trilho Lateral (SPEC §3.2)

/// Largura fixa do trilho de ícones (SPEC §1.6).
const NAV_RAIL_W: f32 = 52.0;
/// Lado do item do trilho (SPEC §3.2).
const RAIL_ITEM: f32 = 36.0;

/// Item do trilho: 36×36, raio 10. Ativo `INK_3` com ícone `FG`; hover `INK_2`.
/// `live_dot` mostra o ponto vermelho de 6 px do "ao vivo".
fn rail_item(
    ui: &mut Ui,
    ic: Icon,
    label: &str,
    active: bool,
    live_dot: Option<Color32>,
) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(RAIL_ITEM), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let cr = egui::CornerRadius::same(10);
        if active {
            painter.rect_filled(rect, cr, p.ink_3);
        } else if resp.hovered() {
            painter.rect_filled(rect, cr, p.ink_2);
        }
        let col = if active {
            p.fg
        } else if resp.hovered() {
            p.fg_2
        } else {
            p.fg_3
        };
        crate::native_ui::icons::paint_icon(
            painter,
            Rect::from_center_size(rect.center(), Vec2::splat(18.0)),
            ic,
            col,
        );
        if let Some(c) = live_dot {
            painter.circle_filled(pos2(rect.right() - 7.0, rect.top() + 7.0), 3.0, c);
        }
    }
    resp.on_hover_text(label)
}

pub(crate) fn show_nav_rail(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = theme::palette(ui.ctx());
    let live = app.multistream.active;
    let has_update = matches!(
        app.updater.state,
        UpdateState::Available | UpdateState::Ready
    );

    egui::Panel::left("prismcast_nav_rail")
        .exact_size(NAV_RAIL_W)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::NONE.fill(p.black).inner_margin(Margin {
            left: 0,
            right: 0,
            top: 10,
            bottom: 10,
        }))
        .show(ui, |ui| {
            let full = ui.max_rect().expand2(vec2(0.0, 10.0));
            ui.painter()
                .vline(full.right() - 0.5, full.y_range(), Stroke::new(1.0, p.line));
            ui.vertical_centered(|ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                for tab in [
                    NavTab::Studio,
                    NavTab::Destinations,
                    NavTab::Widgets,
                    NavTab::Lan,
                ] {
                    let dot = (tab == NavTab::Destinations && live).then_some(theme::SPEC_RED);
                    if rail_item(
                        ui,
                        tab_icon(tab),
                        tab_title(tab),
                        app.active_tab == tab,
                        dot,
                    )
                    .clicked()
                    {
                        app.active_tab = tab;
                    }
                }
            });

            // Base do trilho, de baixo para cima: avatar, Ajustes e (se houver) o aviso de atualização.
            ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                let (av, _) = ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::hover());
                ui.painter().circle_filled(av.center(), 13.0, p.ink_3);
                ui.painter()
                    .circle_stroke(av.center(), 13.0, Stroke::new(1.0, p.line_2));
                ui.painter().text(
                    av.center(),
                    egui::Align2::CENTER_CENTER,
                    "P",
                    theme::font(ui, 11.0, FontWeight::Medium),
                    p.fg_2,
                );
                ui.add_space(6.0);
                let settings_tip = if has_update {
                    tr("Atualização disponível")
                } else {
                    tab_title(NavTab::Settings)
                };
                let settings_dot = has_update.then_some(theme::SPEC_BLUE);
                if rail_item(
                    ui,
                    tab_icon(NavTab::Settings),
                    settings_tip,
                    app.active_tab == NavTab::Settings,
                    settings_dot,
                )
                .clicked()
                {
                    app.active_tab = NavTab::Settings;
                }
            });
        });
}

// ------------------------------------------------------------------ Modais Auxiliares

/// Diálogo "Encerrar a transmissão?" (SPEC §3.6): 420 px, tempo no ar e destinos. Esc cancela;
/// Enter não confirma. O botão Encerrar é destrutivo e fica à direita.
pub(crate) fn show_end_live_confirm(app: &mut PrismCastNativeApp, ctx: &Context) {
    if !app.end_live_confirm_open {
        return;
    }
    if !app.multistream.active {
        app.end_live_confirm_open = false;
        return;
    }
    let p = theme::palette(ctx);
    let screen = ctx.content_rect();
    let fade =
        crate::native_ui::motion::fade_scale_in(ctx, egui::Id::NULL.with("end_live_fade"), true);
    let scrim_clicked = theme::glass_modal_scrim(ctx, "end_live");
    let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    let mut cancel = esc || scrim_clicked;
    let mut stop = false;

    let elapsed = live_uptime(app).unwrap_or(0);
    let n = app.multistream.destinations.len();
    let recording = app.recorder.recording;
    let template = match (n == 1, recording) {
        (true, true) => {
            tr("Você está ao vivo há {t} em 1 destino. A gravação continua até você pará-la.")
        }
        (false, true) => {
            tr("Você está ao vivo há {t} em {n} destinos. A gravação continua até você pará-la.")
        }
        (true, false) => tr("Você está ao vivo há {t} em 1 destino."),
        (false, false) => tr("Você está ao vivo há {t} em {n} destinos."),
    };
    let body = template
        .replace("{t}", &theme::format_hms(elapsed))
        .replace("{n}", &n.to_string());

    egui::Area::new(egui::Id::NULL.with("end_live_confirm"))
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_opacity(fade);
            ui.set_width(420.0_f32.min(screen.width() * 0.92));
            theme::glass_frame_show(ui, theme::GlassKind::Modal, Margin::same(22), |ui| {
                ui.set_width(420.0_f32.min(screen.width() * 0.92) - 44.0);
                ui.label(theme::text(
                    ui,
                    tr("Encerrar a transmissão?"),
                    16.0,
                    egui_prismglass::FontWeight::Semibold,
                    p.fg,
                ));
                ui.add_space(8.0);
                ui.label(theme::text(
                    ui,
                    &body,
                    13.0,
                    egui_prismglass::FontWeight::Regular,
                    p.fg_2,
                ));
                ui.add_space(18.0);
                // Largura exata do conteúdo do cartão: num `Area`, um layout da direita para a
                // esquerda ancorava no retângulo máximo da área e o "Encerrar" saía do cartão.
                let inner_w = 420.0_f32.min(screen.width() * 0.92) - 44.0;
                ui.allocate_ui_with_layout(
                    Vec2::new(inner_w, 30.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        if theme::button(ui, tr("Encerrar"), BtnOpts::new(Btn::Danger).small())
                            .clicked()
                        {
                            stop = true;
                        }
                        if theme::button(
                            ui,
                            tr("Continuar ao vivo"),
                            BtnOpts::new(Btn::Secondary).small(),
                        )
                        .clicked()
                        {
                            cancel = true;
                        }
                    },
                );
            });
        });

    if stop {
        app.end_live_confirm_open = false;
        app.toggle_live();
    } else if cancel {
        app.end_live_confirm_open = false;
    }
}

pub(crate) fn show_confirm_quit_modal(app: &mut PrismCastNativeApp, ctx: &Context) {
    let prism = ctx.prism_theme();

    // Scrim translúcido atrás do modal
    let screen_rect = ctx.content_rect();
    egui::Area::new(egui::Id::unique("confirm_quit_backdrop"))
        .fixed_pos(screen_rect.min)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let _ = ui.allocate_exact_size(screen_rect.size(), egui::Sense::click());
            let scrim = match prism.mode {
                ThemeMode::Dark => Color32::from_black_alpha(138),
                ThemeMode::Light => Color32::from_rgba_unmultiplied(15, 18, 26, 82),
            };
            ui.painter().rect_filled(screen_rect, 0.0, scrim);
        });

    egui::Window::new("confirm_quit_modal")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .order(egui::Order::Foreground)
        .default_width(400.0)
        .frame(Frame::NONE.inner_margin(Margin::same(20)))
        .show(ctx, |ui| {
            let modal_bg = ui.painter().add(egui::Shape::Noop);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(tr("Encerrar PrismCast Studio?"))
                        .size(16.5)
                        .semibold()
                        .color(prism.palette.text_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button_ex(ui, crate::native_ui::icons::Icon::Close, tr("Fechar (Esc)"), false, 30.0).clicked()
                    {
                        app.confirm_quit_open = false;
                    }
                });
            });
            ui.add_space(6.0);
            ui.add(
                GlassBadge::new(tr("TRANSMISSÃO / GRAVAÇÃO ATIVA"))
                    .variant(BadgeVariant::Warning)
                    .dot(true),
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    tr("Você está transmitindo ou gravando no momento. Deseja realmente encerrar o estúdio?"),
                )
                .color(prism.palette.text_secondary),
            );
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        GlassButton::secondary(tr("Continuar no ar"))
                            .pill(true)
                            .min_size(Vec2::new(0.0, 32.0)),
                    )
                    .clicked()
                {
                    app.confirm_quit_open = false;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::tally_button(ui, tr("Encerrar agora")).clicked() {
                        app.force_close = true;
                        app.confirm_quit_open = false;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                });
            });
            let card = ui.min_rect().expand(20.0);
            ui.painter().set(
                modal_bg,
                egui::Shape::Vec(theme::glass_shapes_ui(
                    ui,
                    card,
                    &prism.surface(GlassElevation::Floating),
                    false,
                    1.0,
                )),
            );
        });
}

/// Largura de um toast (SPEC §3.6).
const TOAST_W: f32 = 380.0;

/// Pilha de toasts no canto inferior direito, acima da barra de status, com 12 px entre eles.
/// Cada um: 380 px, raio 14, ícone em quadrado 30 px `ink_3` (verde sucesso, vermelho erro),
/// título 600 13 e detalhe `fg_3` 12, e no máximo uma ação à direita. Devolve o índice e a ação do
/// botão clicado, se houver.
pub(crate) fn show_toast_overlay(
    ctx: &Context,
    toasts: &[ToastNotice],
) -> Option<(usize, crate::native_ui::errors::FriendlyAction)> {
    if toasts.is_empty() {
        return None;
    }
    let p = theme::palette(ctx);
    let mut clicked = None;
    egui::Area::new(egui::Id::NULL.with("prismcast_toasts"))
        .anchor(
            Align2::RIGHT_BOTTOM,
            Vec2::new(-16.0, -(STATUS_BAR_H + 12.0)),
        )
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            ui.set_width(TOAST_W);
            ui.spacing_mut().item_spacing.y = 12.0;
            for (i, toast) in toasts.iter().enumerate() {
                if let Some(action) = toast_card(ui, toast, &p) {
                    clicked = Some((i, action));
                }
            }
        });
    clicked
}

/// Um toast: fundo de vidro com raio 14, conteúdo e a ação opcional.
fn toast_card(
    ui: &mut egui::Ui,
    toast: &ToastNotice,
    p: &theme::Palette,
) -> Option<crate::native_ui::errors::FriendlyAction> {
    let prism = ui.ctx().prism_theme();
    let tokens = prism
        .surface(GlassElevation::Floating)
        .with_corner_radius(14.0);
    let bg = ui.painter().add(egui::Shape::Noop);
    let mut clicked = None;
    let resp = Frame::NONE
        .inner_margin(Margin {
            left: 14,
            right: 12,
            top: 12,
            bottom: 12,
        })
        .show(ui, |ui| {
            ui.set_width(TOAST_W - 26.0);
            ui.horizontal(|ui| {
                let (sq, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                ui.painter()
                    .rect_filled(sq, egui::CornerRadius::same(9), p.ink_3);
                let (icon, tone) = if toast.is_error {
                    (Icon::Warn, theme::SPEC_RED)
                } else {
                    (Icon::Check, theme::SPEC_GREEN)
                };
                paint_icon(
                    ui.painter(),
                    Rect::from_center_size(sq.center(), Vec2::splat(16.0)),
                    icon,
                    tone,
                );
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.label(theme::text(
                        ui,
                        &toast.message,
                        13.0,
                        FontWeight::Semibold,
                        p.fg,
                    ));
                    if let Some(detail) = toast.detail.as_deref().filter(|d| !d.is_empty()) {
                        ui.label(theme::text(ui, detail, 12.0, FontWeight::Regular, p.fg_3));
                    }
                });
                if let (Some(label), Some(action)) =
                    (toast.action_label.as_deref(), toast.action.as_ref())
                {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if theme::button(
                            ui,
                            label,
                            theme::BtnOpts::new(theme::Btn::Secondary).small(),
                        )
                        .clicked()
                        {
                            clicked = Some(action.clone());
                        }
                    });
                }
            });
        })
        .response;
    ui.painter().set(
        bg,
        egui::Shape::Vec(theme::glass_shapes_ui(ui, resp.rect, &tokens, true, 1.0)),
    );
    clicked
}

/// Ícone de cada dock no menu "Painéis".
fn dock_menu_icon(id: crate::protocol::DockId) -> Icon {
    use crate::protocol::DockId;
    match id {
        DockId::Scenes => Icon::Layers,
        DockId::Sources => Icon::Monitor,
        DockId::Mixer => Icon::Volume,
        DockId::Properties => Icon::Sliders,
        DockId::Chat => Icon::Chat,
    }
}

/// Menu "Painéis": mostra ou oculta cada dock do Estúdio (ícone + interruptor) e, no rodapé
/// separado, restaura o layout padrão.
fn show_panels_menu(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    ui.set_min_width(220.0);
    let hidden = app.settings.ui_appearance.dock_layout.hidden.clone();
    let mut changed = false;
    for id in ALL_DOCKS {
        let shown = !hidden.contains(&id);
        let item = theme::MenuItem::new(layout::dock_title(id))
            .icon(dock_menu_icon(id))
            .switch(shown);
        if theme::menu_item(ui, item).clicked() {
            let action = if shown {
                layout::DockAction::Hide
            } else {
                layout::DockAction::Show
            };
            app.settings.ui_appearance.dock_layout.apply(id, action);
            changed = true;
        }
    }
    theme::menu_separator(ui);
    let reset = theme::MenuItem::new(tr("Restaurar layout padrão")).icon(Icon::Undo);
    if theme::menu_item(ui, reset).clicked() {
        app.settings.ui_appearance.dock_layout = DockLayout::default();
        changed = true;
    }
    if changed {
        app.persist_appearance();
    }
}

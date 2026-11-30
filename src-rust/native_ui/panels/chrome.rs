//! Moldura do app: barra superior, barra de status, trilho lateral, modal de saída e toast.

#[allow(unused_imports)]
use super::*;
use crate::native_ui::layout;
use crate::protocol::{DockLayout, ALL_DOCKS};
use egui::{pos2, vec2, Rect, Sense};
use egui_prismglass::PrismTheme;

// ------------------------------------------------------------------ Barra Superior

/// Altura comum de todos os botões da barra superior.
const BAR_BTN_H: f32 = 32.0;
/// Espaço entre botões irmãos dentro de um grupo da barra.
const BAR_GAP: f32 = 6.0;
/// Largura do campo de busca (botão com rótulo); o atalho `Ctrl K` vem logo depois.
const BAR_SEARCH_W: f32 = 190.0;
/// Largura reservada para a capa de teclado `Ctrl K` (estimativa conservadora).
const BAR_KBD_W: f32 = 50.0;
/// Centro completo: busca + atalho + separador + 3 alternadores.
const BAR_CENTER_FULL_W: f32 =
    BAR_SEARCH_W + BAR_GAP + BAR_KBD_W + BAR_GAP + 9.0 + 3.0 * (BAR_BTN_H + BAR_GAP);
/// Centro médio: busca + atalho + overflow "⋯".
const BAR_CENTER_MID_W: f32 = BAR_SEARCH_W + BAR_GAP + BAR_KBD_W + BAR_GAP + BAR_BTN_H;
/// Centro mínimo: busca só ícone + overflow "⋯" (nunca é cortado: o grupo esquerdo cede).
const BAR_CENTER_MIN_W: f32 = BAR_BTN_H + BAR_GAP + BAR_BTN_H;

/// Quanto do centro da barra cabe entre o contexto (esquerda) e as ações (direita).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CenterFit {
    /// Busca com rótulo + atalho + alternadores inline.
    Full,
    /// Busca com rótulo + atalho; alternadores no menu "⋯".
    Mid,
    /// Busca só ícone; alternadores no menu "⋯".
    Min,
}

impl CenterFit {
    /// Escolhe o maior nível que cabe em `avail` pontos (faixa `S` sempre usa o mínimo).
    fn pick(avail: f32, compact: bool) -> Self {
        if compact {
            Self::Min
        } else if avail >= BAR_CENTER_FULL_W {
            Self::Full
        } else if avail >= BAR_CENTER_MID_W {
            Self::Mid
        } else {
            Self::Min
        }
    }

    fn width(self) -> f32 {
        match self {
            Self::Full => BAR_CENTER_FULL_W,
            Self::Mid => BAR_CENTER_MID_W,
            Self::Min => BAR_CENTER_MIN_W,
        }
    }
}

/// Liga/desliga a tela de pausa ("Volto já").
fn toggle_privacy_shield(app: &mut PrismCastNativeApp) {
    app.settings.studio.privacy_shield_active = !app.settings.studio.privacy_shield_active;
    app.persist_studio();
}

/// Liga/desliga a saída dupla vertical 9:16.
fn toggle_dual_output(app: &mut PrismCastNativeApp) {
    app.settings.studio.dual_output_enabled = !app.settings.studio.dual_output_enabled;
    if !app.settings.studio.dual_output_enabled {
        app.edit_vertical = false;
    }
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

/// Botão só de ícone da barra superior (mesmo estilo/altura/raio dos demais botões do tema).
fn bar_icon_button(ui: &mut Ui, icon: Icon, tooltip: &str, active: bool) -> egui::Response {
    theme::button(
        ui,
        "",
        BtnOpts::new(Btn::Ghost)
            .icon(icon)
            .selected(active)
            .height(BAR_BTN_H),
    )
    .on_hover_text(tooltip)
}

pub(crate) fn show_top_bar(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let metrics = layout::LayoutMetrics::from_ctx(ui.ctx());
    let compact = metrics.wclass == layout::WidthClass::S;

    egui::Panel::top("prismcast_top_bar")
        .exact_size(60.0)
        .show_separator_line(false)
        .frame(Frame::NONE.inner_margin(Margin {
            left: GUTTER,
            right: GUTTER,
            top: GUTTER + 2,
            bottom: 2,
        }))
        .show(ui, |ui| {
            GlassPanel::new()
                .padding(Margin::symmetric(12, 7))
                .show(ui, |ui| {
                    // Três grupos medidos em sequência, de modo que nunca se sobreponham:
                    // 1) ações de transmissão (direita) -> largura real;
                    // 2) contexto (esquerda), com o vão restante menos o mínimo do centro;
                    // 3) busca (+ modos) no centro, no maior nível que couber no vão sobrante.
                    let full = ui.available_rect_before_wrap();

                    let right_rect = ui
                        .scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(full)
                                .layout(Layout::right_to_left(Align::Center)),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = BAR_GAP;
                                show_broadcast_actions(app, ui, compact, &prism);
                            },
                        )
                        .response
                        .rect;

                    let left_limit = right_rect.left() - BAR_GAP * 2.0 - BAR_CENTER_MIN_W;
                    let left_clip = Rect::from_min_max(
                        full.min,
                        pos2(left_limit.max(full.left()), full.bottom()),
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
                    let fit = CenterFit::pick(avail_r - avail_l, compact);
                    let w = fit.width();
                    let x = (full.center().x - w * 0.5).min(avail_r - w).max(avail_l);
                    let center_rect =
                        Rect::from_min_size(pos2(x, full.top()), vec2(w, full.height()));
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(center_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = BAR_GAP;
                            show_center_group(app, ui, fit, &prism);
                        },
                    );
                    // Ocupa a área toda para que o painel não encolha ao conteúdo.
                    ui.allocate_rect(full, Sense::hover());
                });
        });
}

/// Grupo esquerdo: botão "☰ Menu", breadcrumb (aba › cena) e pílula Tally.
fn show_context_group(
    app: &mut PrismCastNativeApp,
    ui: &mut Ui,
    wclass: layout::WidthClass,
    prism: &PrismTheme,
) {
    // Menu único: reúne Editar, Projetores, Perfil, Coleção de cenas e Painéis.
    let menu = theme::button(
        ui,
        tr("Menu"),
        BtnOpts::new(Btn::Secondary)
            .icon(Icon::Menu)
            .height(BAR_BTN_H),
    )
    .on_hover_text(tr("Editar, projetores, perfil, coleção de cenas e painéis"));
    theme::show_glass_popup(&menu, |ui| {
        ui.set_min_width(190.0);
        show_main_menu(app, ui);
    });
    ui.add_space(4.0);

    // Contexto: aba ativa › cena em edição
    theme::icon(
        ui,
        tab_icon(app.active_tab),
        16.0,
        prism.palette.text_secondary,
    );
    ui.label(theme::text(
        ui,
        tab_title(app.active_tab),
        14.0,
        FontWeight::Semibold,
        prism.palette.text_primary,
    ));
    if app.active_tab == NavTab::Studio {
        theme::icon(ui, Icon::ChevronRight, 12.0, prism.palette.text_muted);
        let scene = app
            .program_scene()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| tr("Cena principal").into());
        let max_chars = match wclass {
            layout::WidthClass::S => 14,
            layout::WidthClass::M => 20,
            _ => 26,
        };
        let shown = truncate(&scene, max_chars);
        let truncated = shown != scene;
        let label = ui.label(theme::text(
            ui,
            &shown,
            13.0,
            FontWeight::Medium,
            prism.palette.text_secondary,
        ));
        if truncated {
            label.on_hover_text(scene);
        }
    }
    ui.add_space(4.0);
    // Ao iniciar/parar live ou gravação, a pílula e o cronômetro entram com fade.
    let now = std::time::Instant::now();
    let fade = app
        .motion
        .live_transition
        .progress(now)
        .min(app.motion.record_transition.progress(now));
    ui.scope(|ui| {
        ui.set_opacity(0.35 + 0.65 * fade);
        theme::paint_tally_pill(
            ui,
            app.multistream.active,
            app.recorder.recording,
            live_uptime(app),
        );
    });
}

/// Grupo central: busca (abre a paleta) e, se couber, os alternadores de modo.
/// Sem espaço, os alternadores vão para o menu de overflow "⋯" (com caixas de seleção).
fn show_center_group(
    app: &mut PrismCastNativeApp,
    ui: &mut Ui,
    fit: CenterFit,
    prism: &PrismTheme,
) {
    let hint = tr("Paleta de comandos: cenas, fontes, abas e ações ao vivo");
    let search = if fit == CenterFit::Min {
        bar_icon_button(ui, Icon::Search, hint, false)
    } else {
        let r = theme::button(
            ui,
            tr("Buscar"),
            BtnOpts::new(Btn::Secondary)
                .icon(Icon::Search)
                .height(BAR_BTN_H)
                .min_width(BAR_SEARCH_W),
        )
        .on_hover_text(hint);
        theme::kbd(ui, "Ctrl K");
        r
    };
    if search.clicked() {
        let cmds = app.palette_commands();
        app.palette.open_with(cmds);
    }

    let shield = app.settings.studio.privacy_shield_active;
    let dual = app.settings.studio.dual_output_enabled;
    let studio = app.settings.scenes.studio_mode;
    let shield_hint = tr("Tela de pausa (Volto já)");
    let dual_hint = tr("Saída dupla vertical 9:16 (TikTok / Shorts)");
    let studio_hint = tr("Modo estúdio: prévia editável + programa");

    if fit == CenterFit::Full {
        theme::vsep(ui, prism, 22.0);
        // Tela de pausa usa olho cortado (distinto de "Pausar" da gravação).
        if bar_icon_button(ui, Icon::EyeOff, shield_hint, shield).clicked() {
            toggle_privacy_shield(app);
        }
        if bar_icon_button(ui, Icon::Vertical, dual_hint, dual).clicked() {
            toggle_dual_output(app);
        }
        if bar_icon_button(ui, Icon::Columns, studio_hint, studio).clicked() {
            toggle_studio_mode(app);
        }
    } else {
        let more = bar_icon_button(ui, Icon::More, tr("Mais opções"), shield || dual || studio);
        // Fica aberto entre cliques para marcar mais de um modo; fecha ao clicar fora.
        theme::glass_popup_show(
            egui::Popup::menu(&more).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
            |ui| {
                ui.set_min_width(250.0);
                let (mut s, mut d, mut m) = (shield, dual, studio);
                if ui.checkbox(&mut s, shield_hint).changed() {
                    toggle_privacy_shield(app);
                }
                if ui.checkbox(&mut d, dual_hint).changed() {
                    toggle_dual_output(app);
                }
                if ui.checkbox(&mut m, studio_hint).changed() {
                    toggle_studio_mode(app);
                }
            },
        );
    }
}

/// Grupo direito (desenhado em `right_to_left`): só ações de transmissão.
/// Visualmente: Replay · Pausar (gravando) · Gravar · Entrar ao vivo.
fn show_broadcast_actions(
    app: &mut PrismCastNativeApp,
    ui: &mut Ui,
    compact: bool,
    prism: &PrismTheme,
) {
    // CTA principal
    let cta = if app.multistream.active {
        theme::button(
            ui,
            tr("Encerrar live"),
            BtnOpts::new(Btn::Danger).icon(Icon::Stop).height(BAR_BTN_H),
        )
    } else {
        theme::button(
            ui,
            tr("Entrar ao vivo"),
            BtnOpts::new(Btn::Tally)
                .icon(Icon::Broadcast)
                .height(BAR_BTN_H),
        )
    };
    if cta.clicked() {
        app.toggle_live();
    }

    // Transição do CTA: brilho pulsante + flash da cor nova que se dissolve.
    let now = std::time::Instant::now();
    let lt = &app.motion.live_transition;
    if lt.is_active(now) {
        let glow = lt.pulse(now);
        let fade_out = 1.0 - lt.progress(now);
        let col = if app.multistream.active {
            theme::TALLY
        } else {
            prism.palette.accent
        };
        let radius = egui::CornerRadius::same(10);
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

    let rec_label = if app.recorder.recording {
        let time = theme::format_hms(app.recorder.recordingDurationSec);
        if app.recorder.paused {
            format!("{} {time}", tr("PAUSADO"))
        } else {
            time
        }
    } else {
        tr("Gravar").to_string()
    };
    if theme::button(
        ui,
        &rec_label,
        BtnOpts::new(Btn::Secondary)
            .icon(if app.recorder.recording {
                Icon::Stop
            } else {
                Icon::Record
            })
            .selected(app.recorder.recording)
            .height(BAR_BTN_H),
    )
    .on_hover_text(tr("Gravação local MP4"))
    .clicked()
    {
        app.toggle_recording();
    }

    if app.recorder.recording {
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
        // Faixa S: só ícone (o tooltip carrega o texto).
        let label = if compact { "" } else { pause_label };
        if theme::button(
            ui,
            label,
            BtnOpts::new(Btn::Secondary)
                .icon(pause_icon)
                .selected(app.recorder.paused)
                .height(BAR_BTN_H),
        )
        .on_hover_text(pause_hint)
        .clicked()
        {
            app.toggle_recording_pause();
        }
    }

    // Replay: só ícone com tooltip na faixa S.
    if theme::button(
        ui,
        if compact { "" } else { tr("Replay") },
        BtnOpts::new(Btn::Ghost)
            .icon(Icon::Replay)
            .height(BAR_BTN_H),
    )
    .on_hover_text(tr("Salvar os últimos segundos do Replay Buffer"))
    .clicked()
    {
        app.save_replay();
    }
}

/// Conteúdo do botão "☰ Menu": cada item abre o submenu correspondente.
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

/// Ponto de saúde, nome, kbps e sparkline de um destino na barra de status (durante a live).
fn paint_destination_health(
    ui: &mut Ui,
    app: &PrismCastNativeApp,
    d: &crate::protocol::DestinationStatus,
) {
    let prism = ui.ctx().prism_theme();
    let name = app
        .settings
        .destinations
        .iter()
        .find(|x| x.id == d.id)
        .map(|x| x.name.clone())
        .unwrap_or_else(|| d.id.clone());
    use crate::native_ui::motion::{health_level, HealthLevel};
    let color = match health_level(&d.state, d.error.is_some(), d.bitrate_kbps) {
        HealthLevel::Good => theme::METER_OK,
        HealthLevel::Warning => theme::METER_WARN,
        HealthLevel::Critical => theme::METER_CLIP,
    };
    theme::status_dot(ui, color, false);
    ui.label(theme::text(
        ui,
        truncate(&name, 16),
        11.0,
        FontWeight::Medium,
        prism.palette.text_primary,
    ));
    if d.reconnect_attempt > 0 {
        // Reconectando: o texto substitui o bitrate (que está em zero durante a tentativa).
        ui.label(theme::text(
            ui,
            crate::multistream::reconnect_label(d.reconnect_attempt, d.reconnect_max_retries),
            11.0,
            FontWeight::Medium,
            theme::METER_WARN,
        ));
    } else {
        ui.label(theme::num_text(
            ui,
            format!("{} kbps", d.bitrate_kbps),
            11.0,
            FontWeight::Regular,
            prism.palette.text_secondary,
        ));
    }
    let (rect, _) = ui.allocate_exact_size(egui::vec2(40.0, 14.0), egui::Sense::hover());
    let pts = crate::native_ui::motion::sparkline_points(&app.motion.history(&d.id), rect);
    if pts.len() >= 2 {
        ui.painter()
            .add(egui::Shape::line(pts, egui::Stroke::new(1.2, color)));
    }
    ui.add_space(6.0);
}

pub(crate) fn show_status_bar(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    if !app.settings.ui_appearance.show_status_bar {
        return;
    }
    // Amostras de bitrate por destino para as sparklines (1 Hz); sem live, o histórico é descartado.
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
    let prism = ui.ctx().prism_theme();
    egui::Panel::bottom("prismcast_status_bar")
        .exact_size(30.0)
        .show_separator_line(false)
        .frame(Frame::NONE.inner_margin(Margin {
            left: GUTTER + 4,
            right: GUTTER + 4,
            top: 2,
            bottom: 6,
        }))
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let t = &app.telemetry;
                let fps = if t.compositor_fps > 0.1 {
                    t.compositor_fps
                } else {
                    app.settings.studio.fps as f32
                };
                let fps_ok = t.target_fps == 0 || fps >= t.target_fps as f32 * 0.95;
                theme::status_dot(
                    ui,
                    if fps_ok {
                        theme::METER_OK
                    } else {
                        theme::METER_WARN
                    },
                    false,
                );
                theme::stat(ui, "", &format!("{fps:.0} fps"), prism.palette.text_primary);
                ui.add_space(8.0);
                theme::stat(
                    ui,
                    tr("Render"),
                    &format!("{:.1} ms", t.render_ms_p95),
                    prism.palette.text_secondary,
                );
                ui.add_space(8.0);
                theme::stat(
                    ui,
                    tr("Perdidos"),
                    &t.dropped_frames.to_string(),
                    if t.dropped_frames > 0 {
                        theme::METER_WARN
                    } else {
                        prism.palette.text_secondary
                    },
                );
                if app.multistream.active {
                    ui.add_space(8.0);
                    if app.multistream.destinations.is_empty() {
                        let kbps = if t.encode_bitrate_kbps > 0 {
                            t.encode_bitrate_kbps
                        } else {
                            0
                        };
                        theme::stat(
                            ui,
                            tr("Bitrate"),
                            &format!("{kbps} kbps"),
                            prism.palette.text_secondary,
                        );
                    } else {
                        for d in &app.multistream.destinations {
                            paint_destination_health(ui, app, d);
                        }
                    }
                    if t.abr_active {
                        theme::chip(ui, "ABR", prism.palette.accent);
                    }
                }
                let encoder = if !t.encoder.is_empty() {
                    t.encoder.clone()
                } else {
                    app.multistream.encoder.clone()
                };
                if !encoder.is_empty() {
                    ui.add_space(8.0);
                    theme::stat(
                        ui,
                        tr("Encoder"),
                        &encoder.to_uppercase(),
                        prism.palette.text_secondary,
                    );
                }
                ui.add_space(8.0);
                let backend = if app.gpu_status.compositor_backend.is_empty() {
                    "wgpu".to_string()
                } else {
                    app.gpu_status.compositor_backend.clone()
                };
                theme::stat(ui, "GPU", &backend, prism.palette.text_secondary);
                if app.gpu_status.zero_copy_active || t.zero_copy_active {
                    theme::chip(ui, "ZERO-COPY", theme::METER_OK);
                }
                if let Some(prog) = app.audio_levels.get(PROGRAM_BUS_LEVEL_ID) {
                    ui.add_space(8.0);
                    ui.label(theme::text(
                        ui,
                        tr("Saída"),
                        11.0,
                        FontWeight::Regular,
                        prism.palette.text_muted,
                    ));
                    theme::paint_vu_meter_ex(ui, prog.peak_db, None, false, 64.0, 5.0);
                    let lufs = prog.lufs_short_term;
                    let col = match lufs {
                        Some(l) if l > -9.0 => theme::METER_CLIP,
                        Some(l) if l > -13.0 => theme::METER_WARN,
                        _ => prism.palette.text_secondary,
                    };
                    ui.label(theme::num_text(
                        ui,
                        format!("{} LUFS", theme::format_lufs(lufs)),
                        11.0,
                        FontWeight::Medium,
                        col,
                    ));
                } else if t.audio_runtime_active {
                    ui.add_space(8.0);
                    theme::stat(ui, tr("Áudio"), "48 kHz", prism.palette.text_secondary);
                }
                if app.virtual_cam.active {
                    theme::chip(ui, "VCam", prism.palette.accent);
                }
                if t.external_clients > 0 {
                    ui.add_space(8.0);
                    theme::stat(
                        ui,
                        "Stream Deck",
                        &t.external_clients.to_string(),
                        prism.palette.text_secondary,
                    );
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(theme::num_text(
                        ui,
                        format!("v{}", env!("CARGO_PKG_VERSION")),
                        11.0,
                        FontWeight::Regular,
                        prism.palette.text_muted,
                    ));
                    if app.lan_hosting {
                        ui.add_space(8.0);
                        theme::chip(ui, "LAN host", theme::SPEC_BLUE);
                    }
                });
            });
        });
}

// ------------------------------------------------------------------ Trilho Lateral (GlassSidebar)

/// Item de navegação com ícone vetorial, rótulo Inter e badge opcional.
pub(crate) fn nav_item(
    ui: &mut Ui,
    ic: Icon,
    label: &str,
    selected: bool,
    badge: Option<&str>,
    collapsed: bool,
) -> egui::Response {
    let prism = ui.ctx().prism_theme();
    let h = 34.0;
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), h), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let cr =
        egui::CornerRadius::same((prism.radius.md * prism.radius_scale).clamp(4.0, 12.0) as u8);
    if selected {
        let fill = if prism.surface_style.is_prism() {
            prism.neutrals.selected
        } else {
            theme::selected_card_tint(&prism)
        };
        p.rect_filled(rect, cr, fill);
    } else if resp.hovered() {
        p.rect_filled(rect, cr, theme::hover_fill(&prism));
    }
    let icon_col = if selected {
        prism.palette.accent
    } else {
        prism.palette.text_secondary
    };
    let icon_x = if collapsed {
        rect.center().x - 8.0
    } else {
        rect.left() + 10.0
    };
    let ir =
        egui::Rect::from_min_size(egui::pos2(icon_x, rect.center().y - 8.0), Vec2::splat(16.0));
    crate::native_ui::icons::paint_icon(p, ir, ic, icon_col);
    if !collapsed {
        let f = theme::font(ui, 13.0, FontWeight::Medium);
        p.text(
            egui::pos2(rect.left() + 36.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            f,
            if selected {
                prism.palette.text_primary
            } else {
                prism.palette.text_secondary
            },
        );
        if let Some(b) = badge {
            let bf = theme::num_font(ui, 10.5, FontWeight::Semibold);
            let g = p.layout_no_wrap(b.to_owned(), bf, prism.palette.text_secondary);
            let br = egui::Rect::from_min_size(
                egui::pos2(rect.right() - g.size().x - 18.0, rect.center().y - 9.0),
                Vec2::new(g.size().x + 10.0, 18.0),
            );
            let live = b == "AR";
            let (bg, fg) = if live {
                (theme::TALLY, Color32::WHITE)
            } else {
                (
                    theme::hover_fill(&prism).gamma_multiply(2.0),
                    prism.palette.text_secondary,
                )
            };
            p.rect_filled(br, 9.0, bg);
            p.galley_with_override_text_color(br.center() - g.size() * 0.5, g, fg);
        }
    } else if let Some(b) = badge {
        let dot = egui::pos2(ir.right() + 2.0, ir.top());
        p.circle_filled(
            dot,
            3.5,
            if b == "AR" {
                theme::TALLY
            } else {
                prism.palette.accent
            },
        );
    }
    if collapsed {
        resp.on_hover_text(label)
    } else {
        resp
    }
}

/// Largura do trilho de ícones (barra lateral recolhida).
const NAV_RAIL_W: f32 = 56.0;

/// Memória por janela do recolhimento automático da barra lateral.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct SidebarAutoState {
    /// Faixa de largura vista no frame anterior (`LayoutMetrics::sidebar_rail`).
    in_rail_band: bool,
    /// O usuário expandiu a barra manualmente enquanto a faixa pede o trilho.
    expanded_in_rail: bool,
}

/// Decide se a barra lateral aparece recolhida neste frame.
///
/// Em faixas estreitas (`sidebar_rail`) ela vira trilho sozinha, sem tocar na preferência salva;
/// se o usuário a expandir ali, a escolha vale até a faixa mudar. Fora dessas faixas vale a
/// preferência (`sidebar_collapsed`).
fn resolve_sidebar_collapsed(
    rail_band: bool,
    pref_collapsed: bool,
    mut st: SidebarAutoState,
) -> (bool, SidebarAutoState) {
    if st.in_rail_band != rail_band {
        st = SidebarAutoState {
            in_rail_band: rail_band,
            expanded_in_rail: false,
        };
    }
    let collapsed = if rail_band {
        !st.expanded_in_rail
    } else {
        pref_collapsed
    };
    (collapsed, st)
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod sidebar_auto_tests {
    use super::*;

    #[test]
    fn narrow_band_collapses_without_touching_preference() {
        let (collapsed, st) = resolve_sidebar_collapsed(true, false, SidebarAutoState::default());
        assert!(collapsed);
        assert!(st.in_rail_band && !st.expanded_in_rail);
    }

    #[test]
    fn manual_expand_holds_until_band_changes() {
        let (_, mut st) = resolve_sidebar_collapsed(true, false, SidebarAutoState::default());
        st.expanded_in_rail = true;
        let (collapsed, st) = resolve_sidebar_collapsed(true, false, st);
        assert!(!collapsed);
        // Faixa larga: vale a preferência e o override zera.
        let (collapsed, st) = resolve_sidebar_collapsed(false, true, st);
        assert!(collapsed);
        assert!(!st.expanded_in_rail);
        // Voltou para a faixa estreita: recolhe de novo.
        let (collapsed, _) = resolve_sidebar_collapsed(true, false, st);
        assert!(collapsed);
    }
}

pub(crate) fn show_nav_rail(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let rail_band = layout::LayoutMetrics::from_ctx(ui.ctx()).sidebar_rail();
    let state_id = egui::Id::unique("prismcast_sidebar_auto");
    let prev_state: SidebarAutoState = ui
        .ctx()
        .data_mut(|d| d.get_temp(state_id))
        .unwrap_or_default();
    let (collapsed, auto_state) = resolve_sidebar_collapsed(
        rail_band,
        app.settings.ui_appearance.sidebar_collapsed,
        prev_state,
    );
    ui.ctx().data_mut(|d| d.insert_temp(state_id, auto_state));
    // Expandir/recolher no trilho automático só mexe no estado temporário, não na preferência.
    let mut set_expanded_in_rail: Option<bool> = None;

    let target_w = if collapsed { NAV_RAIL_W } else { 204.0 };
    let anim_w = animate_spring(
        ui.ctx(),
        egui::Id::unique("prismcast_sidebar_width"),
        target_w,
        SpringConfig::smooth(),
    );
    let compact = collapsed || anim_w < 150.0;

    let enabled_dests = app
        .settings
        .destinations
        .iter()
        .filter(|d| d.enabled)
        .count();
    let widget_count = app
        .loaded_kit
        .as_ref()
        .map(|k| k.widgets.len())
        .unwrap_or(0);
    let has_update = matches!(
        app.updater.state,
        UpdateState::Available | UpdateState::Ready
    );

    let dest_badge = (enabled_dests > 0).then(|| enabled_dests.to_string());
    let widget_badge = (widget_count > 0).then(|| widget_count.to_string());
    let lan_badge = if app.lan_hosting {
        Some("HOST".to_string())
    } else if !app.lan_hosts.is_empty() {
        Some(app.lan_hosts.len().to_string())
    } else {
        None
    };

    egui::Panel::left("prismcast_nav_rail")
        .exact_size(anim_w + f32::from(GUTTER) + 2.0)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::NONE.inner_margin(Margin {
            left: GUTTER,
            right: 2,
            top: 2,
            bottom: 2,
        }))
        .show(ui, |ui| {
            GlassSidebar::new()
                .width(anim_w)
                .padding(Margin::symmetric(if compact { 8 } else { 10 }, 12))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    // Marca
                    ui.horizontal(|ui| {
                        let (logo_rect, logo_resp) =
                            ui.allocate_exact_size(Vec2::new(30.0, 26.0), egui::Sense::click());
                        theme::paint_prism_logo(ui.painter(), logo_rect, &prism);
                        if compact {
                            if logo_resp
                                .on_hover_text(tr("Expandir barra lateral"))
                                .clicked()
                            {
                                if rail_band {
                                    set_expanded_in_rail = Some(true);
                                } else {
                                    app.settings.ui_appearance.sidebar_collapsed = false;
                                    app.persist_appearance();
                                }
                            }
                        } else {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.label(theme::text(
                                    ui,
                                    "PrismCast",
                                    14.0,
                                    FontWeight::Semibold,
                                    prism.palette.text_primary,
                                ));
                                ui.label(theme::text(
                                    ui,
                                    "Studio",
                                    11.0,
                                    FontWeight::Regular,
                                    prism.palette.text_muted,
                                ));
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::icon_button(
                                    ui,
                                    Icon::ChevronLeft,
                                    tr("Recolher barra lateral"),
                                )
                                .clicked()
                                {
                                    if rail_band {
                                        set_expanded_in_rail = Some(false);
                                    } else {
                                        app.settings.ui_appearance.sidebar_collapsed = true;
                                        app.persist_appearance();
                                    }
                                }
                            });
                        }
                    });
                    ui.add_space(14.0);

                    let section = |ui: &mut Ui, title: &str| {
                        if compact {
                            ui.add_space(6.0);
                            theme::hairline(ui, &prism);
                            ui.add_space(6.0);
                        } else {
                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                theme::section_heading(ui, title, &prism);
                            });
                            ui.add_space(2.0);
                        }
                    };

                    section(ui, tr("Produção"));
                    let items = [
                        (
                            NavTab::Studio,
                            app.multistream.active.then(|| "AR".to_string()),
                        ),
                        (NavTab::Widgets, widget_badge),
                        (NavTab::Destinations, dest_badge),
                    ];
                    for (tab, badge) in items {
                        if nav_item(
                            ui,
                            tab_icon(tab),
                            tab_title(tab),
                            app.active_tab == tab,
                            badge.as_deref(),
                            compact,
                        )
                        .clicked()
                        {
                            app.active_tab = tab;
                        }
                    }
                    ui.add_space(8.0);
                    section(ui, tr("Sistema"));
                    let items = [
                        (NavTab::Lan, lan_badge),
                        (NavTab::Settings, has_update.then(|| "1".to_string())),
                    ];
                    for (tab, badge) in items {
                        if nav_item(
                            ui,
                            tab_icon(tab),
                            tab_title(tab),
                            app.active_tab == tab,
                            badge.as_deref(),
                            compact,
                        )
                        .clicked()
                        {
                            app.active_tab = tab;
                        }
                    }

                    // Rodapé: atualização + alternador claro/escuro
                    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                        let preset = app.settings.ui_appearance.preset;
                        let next = preset.toggled_polarity();
                        let ic = if preset.is_dark() {
                            Icon::Sun
                        } else {
                            Icon::Moon
                        };
                        let tip = format!(
                            "Mudar para {} ({})",
                            next.label(),
                            if next.is_dark() {
                                tr("escuro")
                            } else {
                                tr("claro")
                            }
                        );
                        if compact {
                            ui.vertical_centered(|ui| {
                                if theme::icon_button_ex(ui, ic, &tip, false, 32.0).clicked() {
                                    app.settings.ui_appearance.preset = next;
                                    app.persist_appearance();
                                }
                            });
                        } else {
                            ui.horizontal(|ui| {
                                if theme::icon_button_ex(ui, ic, &tip, false, 28.0).clicked() {
                                    app.settings.ui_appearance.preset = next;
                                    app.persist_appearance();
                                }
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui.label(theme::text(
                                        ui,
                                        tr("Tema"),
                                        10.5,
                                        FontWeight::Regular,
                                        prism.palette.text_muted,
                                    ));
                                    ui.label(theme::text(
                                        ui,
                                        preset.label(),
                                        12.0,
                                        FontWeight::Medium,
                                        prism.palette.text_secondary,
                                    ));
                                });
                            });
                        }
                        if has_update {
                            ui.add_space(6.0);
                            let resp = if compact {
                                theme::icon_button_ex(
                                    ui,
                                    Icon::Download,
                                    tr("Atualização disponível"),
                                    true,
                                    32.0,
                                )
                            } else {
                                theme::button(
                                    ui,
                                    tr("Atualização disponível"),
                                    BtnOpts::new(Btn::Accent)
                                        .icon(Icon::Download)
                                        .small()
                                        .min_width(ui.available_width()),
                                )
                            };
                            if resp.clicked() {
                                app.active_tab = NavTab::Settings;
                            }
                        }
                    });
                });
        });

    if let Some(expanded) = set_expanded_in_rail {
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                state_id,
                SidebarAutoState {
                    expanded_in_rail: expanded,
                    ..auto_state
                },
            )
        });
        ui.ctx().request_repaint();
    }
}

// ------------------------------------------------------------------ Modais Auxiliares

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

/// Desenha o toast flutuante. Devolve a ação escolhida pelo usuário, se o botão foi clicado.
pub(crate) fn show_toast_overlay(
    ctx: &Context,
    toast: &ToastNotice,
) -> Option<crate::native_ui::errors::FriendlyAction> {
    let prism = ctx.prism_theme();
    let mut clicked = None;

    egui::Area::new(egui::Id::unique("prismcast_toast"))
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -48.0))
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            let tokens = prism
                .surface(GlassElevation::Floating)
                .with_corner_radius(12.0);
            let accent = if toast.is_error {
                prism.palette.danger
            } else {
                theme::METER_OK
            };

            let bg_idx = ui.painter().add(egui::Shape::Noop);
            let resp = Frame::NONE
                .inner_margin(Margin {
                    left: 14,
                    right: 18,
                    top: 10,
                    bottom: 10,
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let (r, _) =
                            ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::hover());
                        ui.painter()
                            .circle_filled(r.center(), 11.0, accent.gamma_multiply(0.18));
                        crate::native_ui::icons::paint_icon(
                            ui.painter(),
                            egui::Rect::from_center_size(r.center(), Vec2::splat(11.0)),
                            if toast.is_error {
                                Icon::Close
                            } else {
                                Icon::Check
                            },
                            accent,
                        );
                        ui.add_space(2.0);
                        ui.vertical(|ui| {
                            ui.label(theme::text(
                                ui,
                                &toast.message,
                                13.0,
                                FontWeight::Medium,
                                prism.palette.text_primary,
                            ));
                            if let Some(detail) = toast.detail.as_deref().filter(|d| !d.is_empty())
                            {
                                ui.label(theme::text(
                                    ui,
                                    detail,
                                    12.0,
                                    FontWeight::Regular,
                                    prism.palette.text_secondary,
                                ));
                            }
                            if let (Some(label), Some(action)) =
                                (toast.action_label.as_deref(), toast.action.as_ref())
                            {
                                ui.add_space(4.0);
                                if theme::tally_button_compact(ui, label).clicked() {
                                    clicked = Some(action.clone());
                                }
                            }
                        });
                    });
                });

            let mut shapes = egui_prismglass::glass_surface_shapes(resp.response.rect, &tokens);
            let r = resp.response.rect;
            shapes.push(egui::Shape::rect_filled(
                egui::Rect::from_min_size(
                    r.min + Vec2::new(0.0, 10.0),
                    Vec2::new(3.0, r.height() - 20.0),
                ),
                2.0,
                accent,
            ));
            ui.painter().set(bg_idx, egui::Shape::Vec(shapes));
        });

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

//! Telas de página (Fase 2c, SPEC §3.5): Destinos, Widgets, Rede local e Ajustes.
//!
//! Cada página usa a coluna central de `page` (680 px; Widgets 900) com listas agrupadas de
//! `theme::list_group`. Os painéis de cada categoria de Ajustes ficam nos `settings_*.rs`.

#[allow(unused_imports)]
use super::*;
use crate::native_ui::layout::{LayoutMetrics, WidthClass};
use crate::native_ui::theme::Palette;
use crate::protocol::{KitOverlay, ProcessPriority, SpectrumLevel};
use egui::{pos2, vec2, CornerRadius, Id, Painter, Rect, Sense, Stroke, StrokeKind, UiBuilder};

/// Cor de fundo das prévias de widget (quase preto).
const PREVIEW_FILL: Color32 = Color32::from_rgb(0x05, 0x05, 0x06);

// ------------------------------------------------------------------ Tela: Destinos

/// Marca de plataforma: letra do selo e cor do ponto.
fn platform_look(platform: PlatformId) -> (&'static str, Option<Color32>) {
    match platform {
        PlatformId::Twitch => ("T", Some(theme::TWITCH)),
        PlatformId::Youtube => ("Y", Some(theme::YOUTUBE)),
        PlatformId::Kick => ("K", Some(theme::KICK)),
        PlatformId::Tiktok => ("TK", Some(theme::TIKTOK)),
        _ => ("R", None),
    }
}

/// `true` quando o destino já tem como transmitir (chave no cofre, ou RTMP com servidor).
fn destination_connected(dest: &Destination, twitch_linked: bool) -> bool {
    match dest.platform {
        PlatformId::Twitch => twitch_linked || dest.has_key,
        PlatformId::Custom => dest.has_key || !dest.server.trim().is_empty(),
        _ => dest.has_key,
    }
}

/// Página da plataforma onde o usuário encontra a stream key (sem OAuth no PrismCast).
fn platform_key_url(platform: PlatformId) -> Option<&'static str> {
    match platform {
        PlatformId::Youtube => Some("https://studio.youtube.com/channel/UC/livestreaming"),
        PlatformId::Kick => Some("https://kick.com/dashboard/settings/stream"),
        PlatformId::Tiktok => Some("https://livecenter.tiktok.com/producer"),
        _ => None,
    }
}

fn open_external(url: &str) {
    if let Err(e) = open::that(url) {
        crate::startup_log::log_line("native-ui", &format!("Não foi possível abrir {url}: {e}"));
    }
}

pub(crate) fn show_destinations_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);
    let add_id = Id::unique("destinations_adding");
    let mut adding: bool = ui.data(|d| d.get_temp(add_id)).unwrap_or(false);
    let active_count = app
        .settings
        .destinations
        .iter()
        .filter(|d| d.enabled)
        .count();
    let total = app.settings.destinations.len();
    let twitch_linked = app.twitch_caps.linked;
    let twitch_login = app
        .twitch_caps
        .login
        .clone()
        .unwrap_or_else(|| "twitch".to_string());

    let mut dirty = false;
    let mut save_key_req: Option<(String, String)> = None;
    let mut twitch_start = false;
    let mut twitch_cancel = false;
    let mut add_request = false;
    let mut remove_req: Option<String> = None;
    let mut unlink_req: Option<String> = None;
    let twitch_busy = matches!(app.twitch_login, TwitchLoginState::Code { .. });

    egui::CentralPanel::default()
        .frame(Frame::NONE)
        .show(ui, |ui| {
            page(ui, 680.0, |ui| {
                let subtitle = pick(
                    format!("{active_count} de {total} ligados · transmissão simultânea em 16:9 e 9:16"),
                    format!("{active_count} of {total} enabled · simultaneous streaming in 16:9 and 9:16"),
                );
                theme::page_title(ui, tr("Destinos"), &subtitle, |ui| {
                    if theme::button(
                        ui,
                        tr("Adicionar destino"),
                        BtnOpts::new(Btn::Secondary).icon(Icon::Plus).height(28.0),
                    )
                    .clicked()
                    {
                        adding = !adding;
                    }
                });

                theme::list_group(ui, Some(tr("Plataformas")), |g, ui| {
                    for dest in app.settings.destinations.iter_mut() {
                        let open_id = Id::unique(("dest_open", dest.id.clone()));
                        let mut open: bool = ui.data(|d| d.get_temp(open_id)).unwrap_or(false);
                        let connected = destination_connected(dest, twitch_linked);
                        let (letter, dot) = platform_look(dest.platform);
                        let desc = if dest.platform == PlatformId::Twitch && twitch_linked {
                            format!("@{twitch_login} · {}", tr("conectado"))
                        } else if dest.has_key {
                            tr("Chave no cofre").to_string()
                        } else if dest.platform == PlatformId::Custom && !dest.server.trim().is_empty() {
                            dest.server.clone()
                        } else {
                            tr("Não conectado").to_string()
                        };
                        let name = dest.name.clone();
                        g.row_lead(ui, |ui| theme::platform_badge(ui, letter, dot, false), &name, Some(&desc), |ui| {
                            if theme::toggle(ui, &mut dest.enabled).changed() {
                                dirty = true;
                            }
                            let mut idx = usize::from(dest.orientation == CanvasOrientation::Vertical);
                            if theme::segmented_choice(ui, &mut idx, &["16:9", "9:16"]).changed() {
                                dest.orientation = if idx == 1 {
                                    CanvasOrientation::Vertical
                                } else {
                                    CanvasOrientation::Horizontal
                                };
                                dirty = true;
                            }
                            let needs_login = dest.platform == PlatformId::Twitch && !twitch_linked;
                            let label = if connected {
                                if open { tr("Fechar") } else { tr("Editar") }
                            } else {
                                tr("Conectar")
                            };
                            if theme::button(ui, label, BtnOpts::new(Btn::Secondary).small()).clicked() {
                                if connected {
                                    open = !open;
                                } else {
                                    // "Conectar" sempre abre o painel e leva o usuário à plataforma:
                                    // Twitch pelo login (código + navegador), as outras pela página
                                    // onde a stream key aparece.
                                    open = true;
                                    if needs_login {
                                        if !twitch_busy {
                                            twitch_start = true;
                                        }
                                    } else if let Some(url) = platform_key_url(dest.platform) {
                                        open_external(url);
                                    }
                                }
                            }
                        });
                        // Login da Twitch em andamento ou com erro: o painel fica aberto para o código aparecer.
                        if dest.platform == PlatformId::Twitch && twitch_busy {
                            open = true;
                        }
                        ui.data_mut(|d| d.insert_temp(open_id, open));

                        if open {
                            g.block(ui, |ui| {
                                if dest.platform == PlatformId::Twitch {
                                    match &app.twitch_login {
                                        TwitchLoginState::Code {
                                            user_code,
                                            verification_uri,
                                            ..
                                        } => {
                                            ui.label(theme::text(
                                                ui,
                                                tr("Abrimos a Twitch no navegador. Confirme este código lá para conectar:"),
                                                12.0,
                                                FontWeight::Regular,
                                                p.fg_2,
                                            ));
                                            ui.horizontal(|ui| {
                                                ui.label(theme::num_text(ui, user_code, 16.0, FontWeight::Semibold, p.fg));
                                                if theme::button(
                                                    ui,
                                                    tr("Abrir twitch.tv/activate"),
                                                    BtnOpts::new(Btn::Secondary).small(),
                                                )
                                                .clicked()
                                                {
                                                    open_external(verification_uri);
                                                }
                                                if theme::button(ui, tr("Cancelar"), BtnOpts::new(Btn::Ghost).small()).clicked() {
                                                    twitch_cancel = true;
                                                }
                                            });
                                        }
                                        TwitchLoginState::Error { message } => {
                                            ui.label(theme::text(ui, message, 12.0, FontWeight::Regular, p.fg_2));
                                            if theme::button(ui, tr("Tentar de novo"), BtnOpts::new(Btn::Secondary).small()).clicked() {
                                                twitch_start = true;
                                            }
                                        }
                                        TwitchLoginState::Idle
                                            if !twitch_linked
                                                && theme::button(ui, tr("Entrar com a Twitch"), BtnOpts::new(Btn::Secondary).small())
                                                    .clicked() =>
                                        {
                                            twitch_start = true;
                                        }
                                        _ => {}
                                    }
                                    ui.add_space(4.0);
                                }
                                if let Some(url) = platform_key_url(dest.platform) {
                                    ui.horizontal(|ui| {
                                        ui.label(theme::text(
                                            ui,
                                            tr("Copie a chave de transmissão na página da plataforma e cole abaixo."),
                                            12.0,
                                            FontWeight::Regular,
                                            p.fg_2,
                                        ));
                                        if theme::button(
                                            ui,
                                            tr("Abrir página da chave"),
                                            BtnOpts::new(Btn::Secondary).small(),
                                        )
                                        .clicked()
                                        {
                                            open_external(url);
                                        }
                                    });
                                }
                                ui.horizontal(|ui| {
                                    ui.label(theme::text(ui, tr("Servidor"), 12.0, FontWeight::Regular, p.fg_2));
                                    if ui
                                        .add(egui::TextEdit::singleline(&mut dest.server).desired_width(300.0))
                                        .changed()
                                    {
                                        dirty = true;
                                    }
                                    ui.add_space(8.0);
                                    ui.label(theme::text(ui, tr("Bitrate"), 12.0, FontWeight::Regular, p.fg_2));
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut dest.bitrate_kbps)
                                                .range(1000..=20000)
                                                .speed(250)
                                                .suffix(" kbps"),
                                        )
                                        .changed()
                                    {
                                        dirty = true;
                                    }
                                });
                                ui.horizontal(|ui| {
                                    ui.label(theme::text(ui, tr("Chave RTMP"), 12.0, FontWeight::Regular, p.fg_2));
                                    let key_buf = app.dest_key_inputs.entry(dest.id.clone()).or_default();
                                    ui.add(
                                        egui::TextEdit::singleline(key_buf)
                                            .password(true)
                                            .desired_width(260.0)
                                            .hint_text(if dest.has_key {
                                                tr("•••••••••••• (substituir)")
                                            } else {
                                                tr("Cole sua stream key aqui")
                                            }),
                                    );
                                    let enabled = !key_buf.trim().is_empty();
                                    if theme::button(
                                        ui,
                                        tr("Salvar no cofre"),
                                        BtnOpts::new(Btn::Secondary).small().enabled(enabled),
                                    )
                                    .clicked()
                                    {
                                        save_key_req = Some((dest.id.clone(), key_buf.trim().to_string()));
                                        key_buf.clear();
                                    }
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if dest.platform == PlatformId::Custom {
                                        let confirm_id = Id::unique(("dest_remove_confirm", dest.id.clone()));
                                        let mut confirm: bool = ui.data(|d| d.get_temp(confirm_id)).unwrap_or(false);
                                        if confirm {
                                            ui.label(theme::text(
                                                ui,
                                                tr("Remover este destino?"),
                                                12.0,
                                                FontWeight::Regular,
                                                p.fg_2,
                                            ));
                                            if theme::button(ui, tr("Remover"), BtnOpts::new(Btn::Danger).small()).clicked() {
                                                remove_req = Some(dest.id.clone());
                                                confirm = false;
                                            }
                                            if theme::button(ui, tr("Cancelar"), BtnOpts::new(Btn::Ghost).small()).clicked() {
                                                confirm = false;
                                            }
                                        } else if theme::button(
                                            ui,
                                            tr("Remover destino"),
                                            BtnOpts::new(Btn::Ghost).icon(Icon::Trash).small(),
                                        )
                                        .clicked()
                                        {
                                            confirm = true;
                                        }
                                        ui.data_mut(|d| d.insert_temp(confirm_id, confirm));
                                    } else if connected
                                        && theme::button(
                                            ui,
                                            tr("Desconectar"),
                                            BtnOpts::new(Btn::Ghost).small(),
                                        )
                                        .clicked()
                                    {
                                        unlink_req = Some(dest.id.clone());
                                    }
                                });
                            });
                        }
                    }
                });

                theme::list_group(ui, Some(tr("Qualidade")), |g, ui| {
                    let bitrate = app.settings.stream_encoder.max_bitrate_kbps;
                    g.row(
                        ui,
                        tr("Bitrate máximo"),
                        Some(tr("Teto enviado à plataforma; o encoder e o codec ficam em Saída e gravação")),
                        |ui| {
                            if theme::button(
                                ui,
                                tr("Ajustar"),
                                BtnOpts::new(Btn::Secondary).small(),
                            )
                            .clicked()
                            {
                                open_settings_category(ui.ctx(), SettingsCat::Saida);
                                app.active_tab = NavTab::Settings;
                            }
                            ui.label(theme::num_text(
                                ui,
                                format!("{bitrate} kbps"),
                                12.0,
                                FontWeight::Medium,
                                p.fg_2,
                            ));
                        },
                    );
                });

                if adding {
                    theme::list_group(ui, Some(tr("Novo destino RTMP")), |g, ui| {
                        g.block(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut app.new_dest_name)
                                        .desired_width(150.0)
                                        .hint_text(tr("Nome")),
                                );
                                ui.add(
                                    egui::TextEdit::singleline(&mut app.new_dest_server)
                                        .desired_width(260.0)
                                        .hint_text(tr("rtmp://servidor/app")),
                                );
                                if theme::button(
                                    ui,
                                    tr("Adicionar"),
                                    BtnOpts::new(Btn::Accent)
                                        .small()
                                        .enabled(!app.new_dest_name.trim().is_empty()),
                                )
                                .clicked()
                                {
                                    add_request = true;
                                }
                            });
                        });
                    });
                }
            });
        });

    ui.data_mut(|d| d.insert_temp(add_id, adding));

    if add_request {
        app.settings.destinations.push(Destination {
            id: format!("custom-{}", Uuid::new_v4()),
            platform: PlatformId::Custom,
            name: app.new_dest_name.trim().to_string(),
            enabled: false,
            server: app.new_dest_server.trim().to_string(),
            has_key: false,
            orientation: CanvasOrientation::Horizontal,
            bitrate_kbps: 6000,
            account: None,
        });
        app.new_dest_name.clear();
        app.new_dest_server = "rtmp://".to_string();
        dirty = true;
    }

    if twitch_start {
        // O código chega pelo evento `dest:twitch-state` (ver `set_twitch_login`, que abre o navegador).
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        let id = app
            .settings
            .destinations
            .iter()
            .find(|d| d.platform == PlatformId::Twitch)
            .map(|d| d.id.clone())
            .unwrap_or_else(|| "twitch-main".to_string());
        app.rt.spawn(async move {
            let res = engine
                .handle_command("dest_twitch_login", json!({ "id": id }))
                .await;
            if let Some(err) = crate::native_ui::errors::check_response(&res) {
                let _ = tx.send(BgUiMsg::Error(err));
            }
        });
    }

    if twitch_cancel {
        let engine = app.engine.clone();
        app.rt.spawn(async move {
            let _ = engine
                .handle_command("dest_twitch_cancel", Value::Null)
                .await;
        });
    }

    if let Some(id) = remove_req {
        app.settings.destinations.retain(|d| d.id != id);
        app.dest_key_inputs.remove(&id);
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        app.rt.spawn(async move {
            let res = engine
                .handle_command("dest_remove", json!({ "id": id }))
                .await;
            let ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let _ = tx.send(BgUiMsg::SettingsRefreshed(engine.store.snapshot()));
            let _ = tx.send(BgUiMsg::Toast {
                message: if ok {
                    tr("Destino removido.").to_string()
                } else {
                    res.get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or(tr("Não foi possível remover o destino."))
                        .to_string()
                },
                is_error: !ok,
            });
        });
    }

    if let Some(id) = unlink_req {
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        app.rt.spawn(async move {
            let _ = engine
                .handle_command("dest_unlink", json!({ "id": id }))
                .await;
            let _ = tx.send(BgUiMsg::SettingsRefreshed(engine.store.snapshot()));
        });
    }

    if dirty {
        app.persist_destinations();
    }

    if let Some((dest_id, key)) = save_key_req {
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        app.rt.spawn(async move {
            let res = engine
                .handle_command("dest_set_key", json!({ "id": dest_id, "key": key }))
                .await;
            let ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let snap = engine.store.snapshot();
            let _ = tx.send(BgUiMsg::SettingsRefreshed(snap));
            let _ = tx.send(BgUiMsg::Toast {
                message: if ok {
                    tr("Chave salva com segurança no cofre nativo.").to_string()
                } else {
                    res.get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or(tr("Chave inválida."))
                        .to_string()
                },
                is_error: !ok,
            });
        });
    }
}

// ------------------------------------------------------------------ Tela: Widgets & Kit

/// Filtro da página de widgets.
const WIDGET_FILTERS: [&str; 2] = ["Todos", "Na cena"];

pub(crate) fn show_widgets_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);
    let filter_id = Id::unique("widgets_filter");
    let mut filter: usize = ui.data(|d| d.get_temp(filter_id)).unwrap_or(0);

    // Arquivos de widget já usados na cena que está sendo editada (filtro "Na cena").
    let in_scene: Vec<String> = app
        .editing_scene()
        .map(|s| {
            s.items
                .iter()
                .filter_map(|i| i.settings.kit_widget.clone())
                .collect()
        })
        .unwrap_or_default();
    let kit = app.loaded_kit.clone();
    let widgets: Vec<KitOverlay> = kit.as_ref().map(|k| k.widgets.clone()).unwrap_or_default();
    let mut add_widget: Option<KitOverlay> = None;
    let mut pick_folder_req = false;

    egui::CentralPanel::default()
        .frame(Frame::NONE)
        .show(ui, |ui| {
            page(ui, 900.0, |ui| {
                let subtitle = match &kit {
                    Some(k) => pick(
                        format!("{} widgets encontrados no seu kit", k.widgets.len()),
                        format!("{} widgets found in your kit", k.widgets.len()),
                    ),
                    None => tr("Carregue uma pasta de kit para ver seus widgets").to_string(),
                };
                theme::page_title(ui, tr("Widgets"), &subtitle, |ui| {
                    theme::segmented_choice(ui, &mut filter, &[tr(WIDGET_FILTERS[0]), tr(WIDGET_FILTERS[1])]);
                });

                // Barra da pasta do kit
                Frame::NONE
                    .fill(p.ink_1)
                    .stroke(Stroke::new(1.0, p.line))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin {
                        left: 12,
                        right: 6,
                        top: 0,
                        bottom: 0,
                    })
                    .show(ui, |ui| {
                        ui.set_height(40.0);
                        ui.set_width(ui.available_width());
                        ui.horizontal_centered(|ui| {
                            theme::icon(ui, Icon::Folder, 15.0, p.fg_2);
                            ui.label(theme::text(ui, tr("Pasta do kit"), 12.5, FontWeight::Regular, p.fg_2));
                            let cur = app
                                .settings
                                .kit_path
                                .clone()
                                .unwrap_or_else(|| tr("Nenhuma pasta selecionada").to_string());
                            ui.add(egui::Label::new(theme::num_text(ui, cur, 12.0, FontWeight::Regular, p.fg)).truncate());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::button(ui, tr("Trocar"), BtnOpts::new(Btn::Secondary).small()).clicked() {
                                    pick_folder_req = true;
                                }
                            });
                        });
                    });
                ui.add_space(18.0);

                if kit.is_none() || widgets.is_empty() {
                    theme::empty_state(
                        ui,
                        Icon::Folder,
                        tr("Selecione uma pasta de kit para listar overlays, alertas e telas de pausa."),
                        tr("Os widgets HTML são lidos com parsing estático seguro, sem executar scripts."),
                    );
                    ui.vertical_centered(|ui| {
                        if theme::button(
                            ui,
                            tr("Selecionar pasta do kit…"),
                            BtnOpts::new(Btn::Accent).icon(Icon::Folder).height(32.0),
                        )
                        .clicked()
                        {
                            pick_folder_req = true;
                        }
                    });
                    return;
                }

                let visible: Vec<&KitOverlay> = widgets
                    .iter()
                    .filter(|w| filter == 0 || in_scene.contains(&w.file))
                    .collect();
                let cols = if ui.available_width() >= 760.0 { 3 } else { 2 };
                let gap = 14.0;
                let col_w = (ui.available_width() - gap * (cols as f32 - 1.0)) / cols as f32;
                for row in visible.chunks(cols) {
                    ui.columns(cols, |columns| {
                        for (i, w) in row.iter().enumerate() {
                            if let Some(req) = widget_card(&mut columns[i], w, col_w) {
                                add_widget = Some(req);
                            }
                        }
                    });
                    ui.add_space(gap);
                }
                if visible.is_empty() {
                    ui.label(theme::text(
                        ui,
                        tr("Nenhum widget desta pasta está na cena atual."),
                        12.5,
                        FontWeight::Regular,
                        p.fg_3,
                    ));
                }
            });
        });

    ui.data_mut(|d| d.insert_temp(filter_id, filter));

    if pick_folder_req {
        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
            let path = folder.to_string_lossy().to_string();
            app.settings.kit_path = Some(path.clone());
            app.persist_settings(json!({ "kitPath": path }));
            app.load_kit_async(path);
        }
    }

    if let Some(w) = add_widget {
        add_kit_widget_to_scene(app, &w);
    }
}

/// Um cartão de widget: prévia 16:9 em preto, nome, descrição e, no hover, "Adicionar à cena".
/// Devolve o widget quando o botão é clicado.
fn widget_card(ui: &mut Ui, w: &KitOverlay, width: f32) -> Option<KitOverlay> {
    let p = pal(ui);
    let mut request = None;
    Frame::NONE
        .fill(p.ink_1)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(12))
        .show(ui, |ui| {
            ui.set_width(width);
            let (pv, _) = ui.allocate_exact_size(vec2(width, width * 9.0 / 16.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(
                pv,
                CornerRadius {
                    nw: 12,
                    ne: 12,
                    sw: 0,
                    se: 0,
                },
                PREVIEW_FILL,
            );
            painter.line_segment(
                [pv.left_bottom(), pv.right_bottom()],
                Stroke::new(1.0, p.line),
            );
            paint_icon(
                painter,
                Rect::from_center_size(pv.center(), Vec2::splat(22.0)),
                Icon::Globe,
                p.fg_4,
            );
            painter.text(
                pv.left_bottom() + vec2(10.0, -10.0),
                Align2::LEFT_BOTTOM,
                format!("{}×{}", w.width, w.height),
                theme::num_font(ui, 10.5, FontWeight::Regular),
                p.fg_4,
            );
            if ui.rect_contains_pointer(pv) {
                let btn =
                    Rect::from_min_size(pv.right_bottom() - vec2(158.0, 36.0), vec2(148.0, 26.0));
                ui.scope_builder(UiBuilder::new().max_rect(btn), |ui| {
                    if theme::button(
                        ui,
                        tr("Adicionar à cena"),
                        BtnOpts::new(Btn::Accent).small(),
                    )
                    .clicked()
                    {
                        request = Some(w.clone());
                    }
                });
            }
            Frame::NONE
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(width - 24.0);
                    ui.add(
                        egui::Label::new(theme::text(ui, &w.name, 13.0, FontWeight::Medium, p.fg))
                            .truncate(),
                    );
                    ui.add(
                        egui::Label::new(theme::text(
                            ui,
                            &w.description,
                            11.5,
                            FontWeight::Regular,
                            p.fg_3,
                        ))
                        .truncate(),
                    );
                });
        });
    request
}

/// Cria um item de navegador (HTML) na cena atual com o arquivo do widget do kit.
fn add_kit_widget_to_scene(app: &mut PrismCastNativeApp, w: &KitOverlay) {
    app.add_simple_source(SourceType::BrowserSource);
    if let Some(scene) = app.editing_scene_mut() {
        if let Some(item) = scene.items.iter_mut().max_by_key(|i| i.transform.z_index) {
            item.name = w.name.clone();
            item.settings.url = Some(w.url.clone());
            item.settings.width = Some(w.width);
            item.settings.height = Some(w.height);
            item.settings.kit_widget = Some(w.file.clone());
        }
    }
    app.persist_scenes();
}

// ------------------------------------------------------------------ Tela: Rede Local (LAN P2P)

/// Código de pareamento com espaço no meio (`482 913`).
pub(crate) fn format_pin(pin: &str) -> String {
    if pin.len() == 6 && pin.chars().all(|c| c.is_ascii_digit()) {
        format!("{} {}", &pin[..3], &pin[3..])
    } else {
        pin.to_string()
    }
}

pub(crate) fn show_lan_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);
    let hosting = app.lan_hosting;
    let mut host_toggle: Option<bool> = None;
    let mut regen = false;
    let mut firewall = false;
    let mut copy_pin: Option<String> = None;

    egui::CentralPanel::default()
        .frame(Frame::NONE)
        .show(ui, |ui| {
            page(ui, 680.0, |ui| {
                theme::page_title(
                    ui,
                    tr("Rede local"),
                    tr("Envie ou receba tela entre computadores da mesma rede, sem passar pela internet"),
                    |ui| {
                        if hosting {
                            theme::chip(ui, tr("HOST ATIVO"), theme::SPEC_GREEN);
                        }
                    },
                );

                let two_cols = ui.available_width() >= 560.0;
                let gap = 14.0;
                let card_w = if two_cols {
                    (ui.available_width() - gap) / 2.0
                } else {
                    ui.available_width()
                };
                let mut this_card = |ui: &mut Ui| {
                    lan_card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(theme::text(ui, tr("Este computador"), 14.0, FontWeight::Semibold, p.fg));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let mut on = hosting;
                                if theme::toggle(ui, &mut on).changed() {
                                    host_toggle = Some(on);
                                }
                            });
                        });
                        ui.add_space(4.0);
                        let host_name = app.settings.host_name.clone();
                        ui.label(theme::text(
                            ui,
                            format!("{} {host_name}. {}", tr("Visível como"), tr("Digite o código no outro aparelho.")),
                            12.0,
                            FontWeight::Regular,
                            p.fg_3,
                        ));
                        ui.add_space(14.0);
                        match (&app.lan_pin, hosting) {
                            (Some(pin), true) => {
                                ui.label(theme::num_text(ui, format_pin(pin), 34.0, FontWeight::Medium, p.fg));
                            }
                            (None, true) => {
                                ui.label(theme::text(
                                    ui,
                                    tr("Sem código: o host aceita conexões livres."),
                                    12.5,
                                    FontWeight::Regular,
                                    p.fg_3,
                                ));
                            }
                            _ => {
                                ui.label(theme::text(
                                    ui,
                                    tr("Ligue o host para gerar um código."),
                                    12.5,
                                    FontWeight::Regular,
                                    p.fg_3,
                                ));
                            }
                        }
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if let (Some(pin), true) = (&app.lan_pin, hosting) {
                                if theme::button(ui, tr("Copiar"), BtnOpts::new(Btn::Secondary).small()).clicked() {
                                    copy_pin = Some(pin.clone());
                                }
                                if theme::button(ui, tr("Gerar novo"), BtnOpts::new(Btn::Ghost).small()).clicked() {
                                    regen = true;
                                }
                            }
                        });
                    });
                };
                let receiving = |ui: &mut Ui| {
                    lan_card(ui, |ui| {
                        ui.label(theme::text(ui, tr("Recebendo agora"), 14.0, FontWeight::Semibold, p.fg));
                        ui.add_space(10.0);
                        let frame_h = card_w * 9.0 / 16.0;
                        let (rect, _) = ui.allocate_exact_size(vec2(card_w - 36.0, frame_h.min(150.0)), Sense::hover());
                        ui.painter()
                            .rect_filled(rect, CornerRadius::same(8), PREVIEW_FILL);
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::same(8),
                            Stroke::new(1.0, p.line_2),
                            StrokeKind::Inside,
                        );
                        let glyph = if hosting {
                            tr("Enviando a saída do estúdio")
                        } else {
                            tr("Nada chegando agora")
                        };
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            glyph,
                            theme::font(ui, 12.0, FontWeight::Regular),
                            p.fg_3,
                        );
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            theme::status_dot(ui, if hosting { theme::SPEC_GREEN } else { p.fg_4 }, hosting);
                            let state = if hosting {
                                format!("{}:{}", app.lan_ip, app.lan_port)
                            } else {
                                tr("Parado").to_string()
                            };
                            ui.label(theme::num_text(ui, state, 12.0, FontWeight::Regular, p.fg_2));
                        });
                    });
                };
                if two_cols {
                    ui.columns(2, |cols| {
                        this_card(&mut cols[0]);
                        receiving(&mut cols[1]);
                    });
                } else {
                    this_card(ui);
                    ui.add_space(gap);
                    receiving(ui);
                }
                ui.add_space(22.0);

                theme::list_group(ui, Some(tr("Opções")), |g, ui| {
                    let mut require_pin = app.settings.require_pin;
                    g.row(
                        ui,
                        tr("Exigir código PIN (6 dígitos)"),
                        Some(tr("Aparelhos precisam digitar o código para conectar")),
                        |ui| {
                            if theme::toggle(ui, &mut require_pin).changed() {
                                app.settings.require_pin = require_pin;
                                app.persist_settings(json!({ "requirePin": require_pin }));
                            }
                        },
                    );
                    g.row(
                        ui,
                        tr("Firewall do Windows"),
                        Some(tr("Libera a porta do host para a rede local")),
                        |ui| {
                            if theme::button(ui, tr("Autorizar Firewall"), BtnOpts::new(Btn::Secondary).small()).clicked() {
                                firewall = true;
                            }
                        },
                    );
                });

                theme::list_group(ui, Some(tr("Aparelhos encontrados")), |g, ui| {
                    if app.lan_hosts.is_empty() {
                        g.row(
                            ui,
                            tr("Nenhum host PrismCast detectado nesta rede."),
                            None,
                            |_ui| {},
                        );
                    }
                    for h in &app.lan_hosts {
                        let letter = h.name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "?".into());
                        let desc = format!("{}:{} · {}", h.ip, h.port, h.source_name);
                        g.row_lead(ui, |ui| theme::platform_badge(ui, &letter, None, false), &h.name, Some(&desc), |_ui| {});
                    }
                });
            });
        });

    if let Some(pin) = copy_pin {
        ui.ctx().copy_text(pin);
    }
    if let Some(on) = host_toggle {
        if on {
            start_lan_host(app);
        } else {
            stop_lan_host(app);
        }
    }
    if regen && hosting {
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        app.rt.spawn(async move {
            let _ = engine.handle_command("host_stop", Value::Null).await;
            let _ = tx.send(BgUiMsg::LanHostStopped);
        });
        start_lan_host(app);
    }
    if firewall {
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        app.rt.spawn(async move {
            let res = engine
                .handle_command("firewall_authorize", Value::Null)
                .await;
            let ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let _ = tx.send(BgUiMsg::FirewallChecked(ok));
            let _ = tx.send(BgUiMsg::Toast {
                message: if ok {
                    tr("Regras de firewall verificadas.").to_string()
                } else {
                    tr("Não foi possível autorizar o firewall automaticamente.").to_string()
                },
                is_error: !ok,
            });
        });
    }
}

/// Cartão da página Rede local: fundo `ink_1`, borda `line`, raio 12, padding 18.
fn lan_card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    Frame::NONE
        .fill(p.ink_1)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical(|ui| add(ui));
        });
}

/// Inicia o host LAN com as preferências atuais (mesma chamada de antes do redesign).
fn start_lan_host(app: &mut PrismCastNativeApp) {
    let engine = app.engine.clone();
    let tx = app.bg_tx.clone();
    let req_pin = app.settings.require_pin;
    let host_name = app.settings.host_name.clone();
    app.rt.spawn(async move {
        let res = engine
            .handle_command(
                "host_start",
                json!({
                    "hostName": host_name,
                    "requirePin": req_pin,
                    "sourceName": "PrismCast Studio",
                    "sourceKind": "screen",
                }),
            )
            .await;
        if res.get("ok").and_then(|v| v.as_bool()) == Some(true) {
            let ip = res
                .get("ip")
                .and_then(|v| v.as_str())
                .unwrap_or("127.0.0.1")
                .to_string();
            let port = res.get("port").and_then(|v| v.as_u64()).unwrap_or(41235) as u16;
            let pin = res.get("pin").and_then(|v| v.as_str()).map(str::to_string);
            let _ = tx.send(BgUiMsg::LanHostStarted { ip, port, pin });
        }
    });
}

/// Para o host LAN.
fn stop_lan_host(app: &mut PrismCastNativeApp) {
    let engine = app.engine.clone();
    let tx = app.bg_tx.clone();
    app.rt.spawn(async move {
        let _ = engine.handle_command("host_stop", Value::Null).await;
        let _ = tx.send(BgUiMsg::LanHostStopped);
    });
}

// ------------------------------------------------------------------ Tela: Ajustes

/// Categorias de Ajustes (SPEC §3.5). A ordem é a da coluna de navegação.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsCat {
    Geral,
    Aparencia,
    Video,
    Audio,
    Saida,
    Atalhos,
    Plugins,
    Scripts,
    Ndi,
    Rede,
    Sobre,
}

/// Categorias na ordem da coluna; o separador fica antes de Plugins.
const SETTINGS_CATS: [SettingsCat; 11] = [
    SettingsCat::Geral,
    SettingsCat::Aparencia,
    SettingsCat::Video,
    SettingsCat::Audio,
    SettingsCat::Saida,
    SettingsCat::Atalhos,
    SettingsCat::Plugins,
    SettingsCat::Scripts,
    SettingsCat::Ndi,
    SettingsCat::Rede,
    SettingsCat::Sobre,
];

const SETTINGS_SEPARATOR_BEFORE: SettingsCat = SettingsCat::Plugins;

fn settings_cat_index_id() -> Id {
    Id::unique("settings_category_index")
}

/// Abre Ajustes na categoria pedida (usado por atalhos entre páginas).
pub(crate) fn open_settings_category(ctx: &egui::Context, cat: SettingsCat) {
    let idx = SETTINGS_CATS.iter().position(|c| *c == cat).unwrap_or(0);
    ctx.data_mut(|d| d.insert_temp(settings_cat_index_id(), idx));
}

/// Abre a n-ésima categoria (capturas com `PRISMCAST_DEBUG_OPEN=settings:<n>`).
pub(crate) fn open_settings_index(ctx: &egui::Context, n: usize) {
    ctx.data_mut(|d| d.insert_temp(settings_cat_index_id(), n.min(SETTINGS_CATS.len() - 1)));
}

fn settings_cat_label(cat: SettingsCat) -> &'static str {
    match cat {
        SettingsCat::Geral => tr("Geral"),
        SettingsCat::Aparencia => tr("Aparência"),
        SettingsCat::Video => tr("Vídeo"),
        SettingsCat::Audio => tr("Áudio"),
        SettingsCat::Saida => tr("Saída e gravação"),
        SettingsCat::Atalhos => tr("Atalhos"),
        SettingsCat::Plugins => tr("Plugins"),
        SettingsCat::Scripts => tr("Scripts"),
        SettingsCat::Ndi => tr("NDI e câmera virtual"),
        SettingsCat::Rede => tr("Rede"),
        SettingsCat::Sobre => tr("Sobre"),
    }
}

fn settings_cat_icon(cat: SettingsCat) -> Icon {
    match cat {
        SettingsCat::Geral => Icon::Sliders,
        SettingsCat::Aparencia => Icon::Swatch,
        SettingsCat::Video => Icon::Monitor,
        SettingsCat::Audio => Icon::Volume,
        SettingsCat::Saida => Icon::Record,
        SettingsCat::Atalhos => Icon::Keyboard,
        SettingsCat::Plugins => Icon::Bolt,
        SettingsCat::Scripts => Icon::Text,
        SettingsCat::Ndi => Icon::Camera,
        SettingsCat::Rede => Icon::Network,
        SettingsCat::Sobre => Icon::Menu,
    }
}

/// Título e subtítulo da página de cada categoria.
fn settings_cat_heading(cat: SettingsCat) -> (&'static str, &'static str) {
    match cat {
        SettingsCat::Geral => (
            tr("Geral"),
            tr("Comportamento durante a live, assistentes e importação."),
        ),
        SettingsCat::Aparencia => (
            tr("Aparência"),
            tr("Tema, espectro e a escala da interface."),
        ),
        SettingsCat::Video => (
            tr("Vídeo"),
            tr("Resolução, quadros por segundo e o pipeline de GPU."),
        ),
        SettingsCat::Audio => (
            tr("Áudio"),
            tr("Taxa e canais do áudio enviado ao encoder."),
        ),
        SettingsCat::Saida => (
            tr("Saída e gravação"),
            tr("Encoder, bitrate, pasta e formato dos arquivos."),
        ),
        SettingsCat::Atalhos => (tr("Atalhos"), tr("Teclas de atalho para ações do estúdio.")),
        SettingsCat::Plugins => (tr("Plugins"), tr("Filtros de vídeo e áudio instalados.")),
        SettingsCat::Scripts => (
            tr("Scripts"),
            tr("Automações em Rhai que reagem a eventos."),
        ),
        SettingsCat::Ndi => (
            tr("NDI e câmera virtual"),
            tr("Saídas NDI e a câmera virtual do sistema."),
        ),
        SettingsCat::Rede => (
            tr("Rede"),
            tr("Reconexão, atraso da transmissão e controle externo."),
        ),
        SettingsCat::Sobre => (tr("Sobre"), tr("Versão instalada e atualizações.")),
    }
}

pub(crate) fn show_settings_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let wide = LayoutMetrics::from_ctx(ui.ctx()).wclass != WidthClass::S;
    let search_id = Id::unique("settings_search");
    let mut query: String = ui.data(|d| d.get_temp(search_id)).unwrap_or_default();
    let mut idx: usize = ui
        .data(|d| d.get_temp(settings_cat_index_id()))
        .unwrap_or(0)
        .min(SETTINGS_CATS.len() - 1);

    egui::CentralPanel::default()
        .frame(Frame::NONE)
        .show(ui, |ui| {
            if wide {
                ui.horizontal_top(|ui| {
                    let h = ui.available_height();
                    let nav = ui.allocate_ui_with_layout(
                        vec2(224.0, h),
                        Layout::top_down(Align::Min),
                        |ui| {
                            Frame::NONE
                                .inner_margin(Margin {
                                    left: 10,
                                    right: 10,
                                    top: 14,
                                    bottom: 14,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(224.0 - 20.0);
                                    theme::search_field(ui, &mut query, tr("Buscar ajuste"));
                                    ui.add_space(10.0);
                                    settings_nav_list(ui, &mut idx, &query);
                                });
                        },
                    );
                    let r = nav.response.rect;
                    let line = pal(ui).line;
                    let bottom = ui.max_rect().bottom();
                    ui.painter().vline(
                        r.right(),
                        egui::Rangef::new(r.top(), bottom),
                        Stroke::new(1.0, line),
                    );
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width());
                        settings_page(app, ui, SETTINGS_CATS[idx]);
                    });
                });
            } else {
                Frame::NONE
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        theme::GlassCombo::from_id_salt("settings_cat_combo")
                            .selected_text(settings_cat_label(SETTINGS_CATS[idx]))
                            .width(ui.available_width())
                            .show_ui(ui, |ui| {
                                for (i, cat) in SETTINGS_CATS.iter().enumerate() {
                                    ui.selectable_value(&mut idx, i, settings_cat_label(*cat));
                                }
                            });
                    });
                settings_page(app, ui, SETTINGS_CATS[idx]);
            }
        });

    ui.data_mut(|d| {
        d.insert_temp(search_id, query);
        d.insert_temp(settings_cat_index_id(), idx);
    });
}

/// Lista de categorias da coluna de navegação; a busca filtra pelo nome.
fn settings_nav_list(ui: &mut Ui, idx: &mut usize, query: &str) {
    let q = query.trim().to_lowercase();
    let p = pal(ui);
    for (i, cat) in SETTINGS_CATS.iter().enumerate() {
        if *cat == SETTINGS_SEPARATOR_BEFORE {
            ui.add_space(6.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter()
                .hline(r.x_range(), r.top(), Stroke::new(1.0, p.line));
            ui.add_space(6.0);
        }
        let label = settings_cat_label(*cat);
        if !q.is_empty() && !label.to_lowercase().contains(&q) {
            continue;
        }
        if theme::nav_item(ui, settings_cat_icon(*cat), label, *idx == i).clicked() {
            *idx = i;
        }
    }
}

/// Conteúdo de uma categoria: cabeçalho da página e os grupos da categoria.
fn settings_page(app: &mut PrismCastNativeApp, ui: &mut Ui, cat: SettingsCat) {
    let (title, subtitle) = settings_cat_heading(cat);
    page(ui, 680.0, |ui| {
        theme::page_title(ui, title, subtitle, |ui| match cat {
            SettingsCat::Video => {
                if theme::button(
                    ui,
                    tr("Configurar automaticamente"),
                    BtnOpts::new(Btn::Secondary)
                        .icon(Icon::Sliders)
                        .height(28.0),
                )
                .clicked()
                {
                    app.autoconfig_ui.open_wizard();
                }
            }
            SettingsCat::Aparencia
                if theme::button(
                    ui,
                    tr("Restaurar padrão"),
                    BtnOpts::new(Btn::Ghost).icon(Icon::Undo).height(28.0),
                )
                .clicked() =>
            {
                restore_appearance(app);
            }
            _ => {}
        });
        match cat {
            SettingsCat::Geral => show_general(app, ui),
            SettingsCat::Aparencia => show_appearance(app, ui),
            SettingsCat::Video => super::settings_video::show_video_settings(app, ui),
            SettingsCat::Audio => super::settings_audio::show_audio_settings(app, ui),
            SettingsCat::Saida => super::settings_output::show_output_settings(app, ui),
            SettingsCat::Atalhos => super::settings_hotkeys::show_hotkeys_settings(app, ui),
            SettingsCat::Plugins => super::settings_plugins::show_plugins_settings(app, ui),
            SettingsCat::Scripts => super::settings_scripts::show_scripts_settings(app, ui),
            SettingsCat::Ndi => {
                super::settings_ndi::show_ndi_settings(app, ui);
                show_virtual_camera_group(app, ui);
            }
            SettingsCat::Rede => {
                super::settings_network::show_network_settings(app, ui);
                show_external_control_group(app, ui);
            }
            SettingsCat::Sobre => show_about(app, ui),
        }
    });
}

/// Restaura só a aparência: o layout dos painéis e a densidade de docks ficam como estão.
fn restore_appearance(app: &mut PrismCastNativeApp) {
    let keep_docks = app.settings.ui_appearance.dock_layout.clone();
    app.settings.ui_appearance = UiAppearanceSettings {
        dock_layout: keep_docks,
        ..Default::default()
    };
    app.settings.ui_appearance.normalize();
    app.persist_appearance();
}

/// Geral: ao vivo, assistentes de configuração e importação do OBS.
fn show_general(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    theme::list_group(ui, Some(tr("Ao vivo")), |g, ui| {
        let mut hide_live = app.settings.live_mode.hide_settings_when_live;
        g.row(
            ui,
            tr("Ocultar ajustes durante a live"),
            Some(tr("Esconde esta área enquanto a transmissão estiver no ar")),
            |ui| {
                if theme::toggle(ui, &mut hide_live).changed() {
                    app.settings.live_mode.hide_settings_when_live = hide_live;
                    app.persist_settings(
                        json!({ "liveMode": { "hideSettingsWhenLive": hide_live } }),
                    );
                }
            },
        );
    });
    show_performance_group(app, ui);
    super::autoconfig::show_settings_tools(app, ui);
}

/// Geral: prioridade do processo. O sistema só deixa um programa comum mudar isso no Windows.
fn show_performance_group(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    if !cfg!(windows) {
        return;
    }
    const CHOICES: [(ProcessPriority, &str); 3] = [
        (ProcessPriority::Normal, "Normal"),
        (ProcessPriority::AboveNormal, "Acima do normal"),
        (ProcessPriority::High, "Alta"),
    ];
    theme::list_group(ui, Some(tr("Desempenho")), |g, ui| {
        let mut priority = app.settings.process_priority;
        let selected = CHOICES
            .iter()
            .find(|(value, _)| *value == priority)
            .map_or("", |(_, label)| tr(label));
        g.row(
            ui,
            tr("Prioridade do processo"),
            Some(tr("Suba se a live engasgar com um jogo pesado aberto")),
            |ui| {
                theme::GlassCombo::from_id_salt("process_priority")
                    .width(200.0)
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for (value, label) in CHOICES {
                            ui.selectable_value(&mut priority, value, tr(label));
                        }
                    });
            },
        );
        if priority != app.settings.process_priority {
            app.settings.process_priority = priority;
            app.persist_settings(json!({ "processPriority": priority }));
        }
    });
}

/// Aparência: tema (Escuro, Claro, Sistema), espectro e interface (escala, densidade, movimento).
fn show_appearance(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);
    let mut dirty = false;
    let appearance = app.settings.ui_appearance.clone();
    let is_system = appearance.follow_system;
    let is_dark = !is_system && appearance.preset == UiThemePreset::Black;
    let is_light = !is_system && appearance.preset == UiThemePreset::White;

    theme::group_label(ui, tr("Tema"));
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let w = (ui.available_width() - 24.0) / 3.0;
        if theme::choice_card(ui, tr("Escuro"), is_dark, w, |painter, rect| {
            paint_mini_window(painter, rect, true);
        })
        .clicked()
        {
            app.settings.ui_appearance.follow_system = false;
            app.settings.ui_appearance.preset = UiThemePreset::Black;
            dirty = true;
        }
        if theme::choice_card(ui, tr("Claro"), is_light, w, |painter, rect| {
            paint_mini_window(painter, rect, false);
        })
        .clicked()
        {
            app.settings.ui_appearance.follow_system = false;
            app.settings.ui_appearance.preset = UiThemePreset::White;
            dirty = true;
        }
        if theme::choice_card(ui, tr("Sistema"), is_system, w, |painter, rect| {
            let left = Rect::from_min_max(rect.min, pos2(rect.center().x, rect.bottom()));
            let right = Rect::from_min_max(pos2(rect.center().x, rect.top()), rect.max);
            paint_mini_window(painter, left, true);
            paint_mini_window(painter, right, false);
        })
        .clicked()
        {
            app.settings.ui_appearance.follow_system = true;
            dirty = true;
        }
    });
    ui.add_space(22.0);

    theme::list_group(ui, Some(tr("Espectro")), |g, ui| {
        let mut level_idx = match appearance.spectrum {
            SpectrumLevel::Off => 0,
            SpectrumLevel::Subtle => 1,
            SpectrumLevel::Full => 2,
        };
        g.row(
            ui,
            tr("Intensidade"),
            Some(tr(
                "Onde o espectro aparece: nos sinais, ou também nas bordas e medidores",
            )),
            |ui| {
                if theme::segmented_choice(
                    ui,
                    &mut level_idx,
                    &[tr("Desligado"), tr("Sutil"), tr("Pleno")],
                )
                .changed()
                {
                    app.settings.ui_appearance.spectrum = match level_idx {
                        0 => SpectrumLevel::Off,
                        1 => SpectrumLevel::Subtle,
                        _ => SpectrumLevel::Full,
                    };
                    dirty = true;
                }
            },
        );
        g.row(
            ui,
            tr("Linha de luz ao vivo"),
            Some(tr(
                "Faixa espectral na base da barra superior enquanto estiver no ar",
            )),
            |ui| {
                let mut on = appearance.live_beam;
                if theme::toggle(ui, &mut on).changed() {
                    app.settings.ui_appearance.live_beam = on;
                    dirty = true;
                }
                let (sample, _) = ui.allocate_exact_size(vec2(90.0, 2.0), Sense::hover());
                theme::paint_spectrum_rect(ui.painter(), sample, 0.0);
            },
        );
        g.row(
            ui,
            tr("Medidores espectrais"),
            Some(tr(
                "Medidores de áudio com o gradiente do espectro, em vez de cor única",
            )),
            |ui| {
                let mut on = appearance.spectral_meters;
                if theme::toggle(ui, &mut on).changed() {
                    app.settings.ui_appearance.spectral_meters = on;
                    dirty = true;
                }
            },
        );
    });

    theme::list_group(ui, Some(tr("Interface")), |g, ui| {
        g.block(ui, |ui| {
            ui.label(theme::text(
                ui,
                format!(
                    "{} · {}%",
                    tr("Escala"),
                    (appearance.ui_scale * 100.0).round() as u32
                ),
                13.5,
                FontWeight::Medium,
                p.fg,
            ));
            let mut pct = appearance.ui_scale * 100.0;
            if ui
                .add(
                    GlassSlider::new(&mut pct, 90.0..=125.0)
                        .suffix("%")
                        .decimals(0),
                )
                .changed()
            {
                app.settings.ui_appearance.ui_scale = (pct / 100.0).clamp(0.9, 1.25);
                dirty = true;
            }
        });
        let mut density_idx = usize::from(appearance.compact_density);
        g.row(
            ui,
            tr("Densidade"),
            Some(tr(
                "Compacta reduz a altura das linhas de lista e as margens",
            )),
            |ui| {
                if theme::segmented_choice(
                    ui,
                    &mut density_idx,
                    &[tr("Confortável"), tr("Compacta")],
                )
                .changed()
                {
                    app.settings.ui_appearance.compact_density = density_idx == 1;
                    dirty = true;
                }
            },
        );
        g.row(
            ui,
            tr("Reduzir movimento"),
            Some(tr(
                "Para a linha de luz e os pulsos; as transições ficam instantâneas",
            )),
            |ui| {
                let mut on = appearance.reduce_motion;
                if theme::toggle(ui, &mut on).changed() {
                    app.settings.ui_appearance.reduce_motion = on;
                    dirty = true;
                }
            },
        );
        g.row(
            ui,
            tr("Barra de status com telemetria"),
            Some(tr("FPS, render, perdidos e encoder na parte inferior")),
            |ui| {
                let mut on = appearance.show_status_bar;
                if theme::toggle(ui, &mut on).changed() {
                    app.settings.ui_appearance.show_status_bar = on;
                    dirty = true;
                }
            },
        );
        if appearance_is_glass(ui) {
            g.row(
                ui,
                tr("Desfoque real na GPU"),
                Some(tr(
                    "Desfoque verdadeiro nos painéis de vidro; desligue em GPUs fracas",
                )),
                |ui| {
                    let mut on = appearance.real_blur;
                    if theme::toggle(ui, &mut on).changed() {
                        app.settings.ui_appearance.real_blur = on;
                        dirty = true;
                    }
                },
            );
        }
        let mut lang_idx = usize::from(appearance.language == UiLanguage::En);
        g.row(
            ui,
            tr("Idioma"),
            Some(tr("Idioma da interface; vale na hora")),
            |ui| {
                if theme::segmented_choice(ui, &mut lang_idx, &["Português (Brasil)", "English"])
                    .changed()
                {
                    app.settings.ui_appearance.language = if lang_idx == 1 {
                        UiLanguage::En
                    } else {
                        UiLanguage::PtBr
                    };
                    dirty = true;
                }
            },
        );
    });

    if dirty {
        app.settings.ui_appearance.normalize();
        app.persist_appearance();
    }
}

/// `true` quando o material atual é vidro (o desfoque só existe nele).
fn appearance_is_glass(ui: &Ui) -> bool {
    ui.ctx().prism_theme().surface_style != SurfaceStyle::Minimal
}

/// Miniatura de uma janela do estúdio no tema escuro ou claro (cartões de tema).
fn paint_mini_window(painter: &Painter, rect: Rect, dark: bool) {
    let pal: Palette = theme::palette_for(dark);
    let r = CornerRadius::same(9);
    painter.rect_filled(rect, r, pal.black);
    let side = Rect::from_min_max(
        rect.min,
        pos2(rect.left() + rect.width() * 0.22, rect.bottom()),
    );
    painter.rect_filled(side, CornerRadius::same(0), pal.ink_1);
    let canvas = Rect::from_min_max(
        pos2(
            side.right() + rect.width() * 0.07,
            rect.top() + rect.height() * 0.14,
        ),
        pos2(
            rect.right() - rect.width() * 0.08,
            rect.bottom() - rect.height() * 0.2,
        ),
    );
    painter.rect_filled(canvas, CornerRadius::same(4), pal.ink_2);
    painter.rect_stroke(
        canvas,
        CornerRadius::same(4),
        Stroke::new(1.0, pal.line_2),
        StrokeKind::Inside,
    );
    let bar = Rect::from_min_size(
        pos2(canvas.left(), canvas.bottom() + rect.height() * 0.06),
        vec2(canvas.width() * 0.8, rect.height() * 0.05),
    );
    painter.rect_filled(bar, CornerRadius::same(2), pal.fg_4);
    let strip = Rect::from_min_size(
        pos2(canvas.left(), canvas.bottom() - 3.0),
        vec2(canvas.width(), 2.0),
    );
    theme::paint_spectrum_rect(painter, strip, 0.0);
}

/// Vídeo e NDI: câmera virtual (iniciar e parar, frames enviados).
fn show_virtual_camera_group(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let active = app.virtual_cam.active;
    let frames = app.virtual_cam.frames_sent;
    let orient_label = match app.settings.virtual_camera.orientation {
        CanvasOrientation::Horizontal => "16:9",
        CanvasOrientation::Vertical => "9:16",
    };
    let desc = format!("{} {frames} · {orient_label}", tr("Frames enviados:"));
    let mut toggle_req: Option<bool> = None;
    theme::list_group(ui, Some(tr("Câmera virtual")), |g, ui| {
        g.row(ui, tr("Câmera Virtual Nativa"), Some(&desc), |ui| {
            if active {
                if theme::button(
                    ui,
                    tr("Parar Câmera Virtual"),
                    BtnOpts::new(Btn::Secondary).small(),
                )
                .clicked()
                {
                    toggle_req = Some(false);
                }
                theme::status_dot(ui, theme::SPEC_GREEN, false);
            } else if theme::button(
                ui,
                tr("Iniciar Câmera Virtual"),
                BtnOpts::new(Btn::Accent).small(),
            )
            .clicked()
            {
                toggle_req = Some(true);
            }
        });
    });
    if let Some(start) = toggle_req {
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        if start {
            let orient = app.settings.virtual_camera.orientation;
            app.rt.spawn(async move {
                let o = match orient {
                    CanvasOrientation::Horizontal => "horizontal",
                    CanvasOrientation::Vertical => "vertical",
                };
                let res = engine
                    .handle_command("virtual_cam_start", json!({ "orientation": o }))
                    .await;
                if let Ok(st) = serde_json::from_value(res) {
                    let _ = tx.send(BgUiMsg::VirtualCamStatus(st));
                }
            });
        } else {
            app.rt.spawn(async move {
                let res = engine.handle_command("virtual_cam_stop", Value::Null).await;
                if let Ok(st) = serde_json::from_value(res) {
                    let _ = tx.send(BgUiMsg::VirtualCamStatus(st));
                }
            });
        }
    }
}

/// Rede: controle externo (obs-websocket v5 e Stream Deck).
fn show_external_control_group(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let running = app.external_ctrl.obs_ws_running;
    let clients = app.external_ctrl.obs_ws_clients;
    let desc = if running {
        format!("{} · {clients} {}", tr("Rodando"), tr("clientes"))
    } else {
        tr("Parado").to_string()
    };
    let mut ext_dirty = false;
    let mut pwd_req: Option<String> = None;
    theme::list_group(
        ui,
        Some(tr("Controle externo (obs-websocket v5 / Stream Deck)")),
        |g, ui| {
            g.row(
                ui,
                tr("Ativar servidor obs-websocket v5"),
                Some(&desc),
                |ui| {
                    let mut on = app.settings.external_control.obs_ws_enabled;
                    if theme::toggle(ui, &mut on).changed() {
                        app.settings.external_control.obs_ws_enabled = on;
                        ext_dirty = true;
                    }
                },
            );
            g.row(ui, tr("Porta"), None, |ui| {
                if ui
                    .add(
                        egui::DragValue::new(&mut app.settings.external_control.obs_ws_port)
                            .range(1024..=65535),
                    )
                    .changed()
                {
                    ext_dirty = true;
                }
            });
            g.block(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(theme::text(
                        ui,
                        tr("Senha obs-websocket:"),
                        12.0,
                        FontWeight::Regular,
                        pal(ui).fg_2,
                    ));
                    ui.add(
                        egui::TextEdit::singleline(&mut app.obs_password_input)
                            .password(true)
                            .desired_width(220.0)
                            .hint_text(tr("Definir nova senha")),
                    );
                    if theme::button(
                        ui,
                        tr("Salvar senha"),
                        BtnOpts::new(Btn::Secondary)
                            .small()
                            .enabled(!app.obs_password_input.trim().is_empty()),
                    )
                    .clicked()
                    {
                        pwd_req = Some(app.obs_password_input.trim().to_string());
                        app.obs_password_input.clear();
                    }
                });
            });
        },
    );
    if ext_dirty {
        if let Ok(val) = serde_json::to_value(&app.settings.external_control) {
            app.persist_settings(json!({ "externalControl": val }));
        }
    }
    if let Some(pwd) = pwd_req {
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        app.rt.spawn(async move {
            let _ = engine
                .handle_command(
                    "external_control_set_obs_password",
                    json!({ "password": pwd }),
                )
                .await;
            let _ = tx.send(BgUiMsg::Toast {
                message: tr("Senha obs-websocket salva no cofre.").to_string(),
                is_error: false,
            });
        });
    }
}

/// Sobre: versão instalada, atualizações (GitHub Releases) e instalação.
fn show_about(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let version = app.updater.current_version.clone();
    let mode = app.updater.install_kind.clone();
    let mut check = false;
    let mut download = false;
    let mut install = false;
    theme::list_group(ui, Some(tr("Atualizações")), |g, ui| {
        g.row(
            ui,
            &format!("PrismCast v{version}"),
            Some(&format!("{}: {mode}", tr("Modo"))),
            |ui| {
                if app.updater.state == UpdateState::Ready {
                    if theme::button(
                        ui,
                        tr("Instalar e reiniciar"),
                        BtnOpts::new(Btn::Tally).small(),
                    )
                    .clicked()
                    {
                        install = true;
                    }
                } else if app.updater.state == UpdateState::Available
                    && theme::button(
                        ui,
                        tr("Baixar atualização"),
                        BtnOpts::new(Btn::Accent).small(),
                    )
                    .clicked()
                {
                    download = true;
                }
                if theme::button(
                    ui,
                    tr("Verificar atualizações"),
                    BtnOpts::new(Btn::Secondary).small(),
                )
                .clicked()
                {
                    check = true;
                }
            },
        );
        if app.updater.state == UpdateState::Downloading {
            g.block(ui, |ui| {
                ui.add(
                    egui::ProgressBar::new((app.updater.progress_percent / 100.0).clamp(0.0, 1.0))
                        .text(format!("{:.0}%", app.updater.progress_percent)),
                );
            });
        }
        if let Some(err) = app.updater.error.clone() {
            g.block(ui, |ui| {
                ui.label(theme::text(
                    ui,
                    err,
                    11.5,
                    FontWeight::Regular,
                    theme::SPEC_RED,
                ));
            });
        }
    });
    if check {
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        app.rt.spawn(async move {
            let res = engine.handle_command("updater_check", Value::Null).await;
            if let Ok(st) = serde_json::from_value(res) {
                let _ = tx.send(BgUiMsg::UpdateStatus(st));
            }
        });
    }
    if download {
        let engine = app.engine.clone();
        app.rt.spawn(async move {
            let _ = engine.handle_command("updater_download", Value::Null).await;
        });
    }
    if install {
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        app.rt.spawn(async move {
            let res = engine.handle_command("updater_install", Value::Null).await;
            if res.get("shouldExit").and_then(|v| v.as_bool()) == Some(true) {
                let _ = tx.send(BgUiMsg::ExitRequested);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::format_pin;

    #[test]
    fn pin_is_grouped_in_halves() {
        assert_eq!(format_pin("482913"), "482 913");
        assert_eq!(format_pin("12"), "12");
    }
}

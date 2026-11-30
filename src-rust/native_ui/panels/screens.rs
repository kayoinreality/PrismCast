//! Telas de página: Destinos, Widgets, Rede local e Ajustes (galeria de temas).

#[allow(unused_imports)]
use super::*;

// ------------------------------------------------------------------ Tela: Destinos

pub(crate) fn show_destinations_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();

    egui::CentralPanel::default()
        .frame(Frame::NONE.inner_margin(page_margin(ui)))
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr("Destinos de Transmissão"))
                            .size(21.0)
                            .semibold()
                            .color(prism.palette.text_primary),
                    );
                    let active_count = app
                        .settings
                        .destinations
                        .iter()
                        .filter(|d| d.enabled)
                        .count();
                    ui.add(
                        GlassBadge::new(&format!("{active_count} {}", tr("ativos")))
                            .variant(if active_count > 0 {
                                BadgeVariant::Success
                            } else {
                                BadgeVariant::Neutral
                            })
                            .dot(active_count > 0),
                    );
                });
                ui.label(
                    RichText::new(
                        tr("Transmita simultaneamente em 16:9 e 9:16 com chaves protegidas no cofre nativo do sistema."),
                    )
                    .size(12.5)
                    .color(prism.palette.text_secondary),
                );
                ui.add_space(14.0);

                // Card OAuth Device Flow da Twitch
                GlassCard::new()
                    .elevation(GlassElevation::Elevated)
                    .padding(Margin::same(16))
                    .fill_width(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(tr("Conta Twitch (OAuth Device Code)"))
                                            .size(15.0)
                                            .semibold()
                                            .color(prism.palette.text_primary),
                                    );
                                    if app.twitch_caps.linked {
                                        ui.add(
                                            GlassBadge::new(&format!(
                                                "@{}",
                                                app.twitch_caps
                                                    .login
                                                    .as_deref()
                                                    .unwrap_or("twitch")
                                            ))
                                            .variant(BadgeVariant::Success)
                                            .dot(true),
                                        );
                                    }
                                });
                                ui.label(
                                    RichText::new(if app.twitch_caps.linked {
                                        tr("Conta vinculada — chat integrado e edição de live ativos.")
                                    } else {
                                        tr("Conecte para atualizar título/categoria e enviar mensagens no Multichat.")
                                    })
                                    .size(12.0)
                                    .color(prism.palette.text_secondary),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if !app.twitch_caps.linked
                                    && theme::tally_button(ui, tr("Entrar com a Twitch")).clicked()
                                {
                                    let engine = app.engine.clone();
                                    let tx = app.bg_tx.clone();
                                    app.rt.spawn(async move {
                                        let res = engine
                                            .handle_command(
                                                "dest_twitch_login",
                                                json!({ "id": "twitch-main" }),
                                            )
                                            .await;
                                        if let Some(err) =
                                            crate::native_ui::errors::check_response(&res)
                                        {
                                            let _ = tx.send(BgUiMsg::Error(err));
                                        } else if let Ok(st) =
                                            serde_json::from_value::<TwitchLoginState>(res)
                                        {
                                            let _ = tx.send(BgUiMsg::TwitchLogin(st));
                                        }
                                    });
                                }
                            });
                        });

                        if let TwitchLoginState::Code {
                            user_code,
                            verification_uri,
                            ..
                        } = &app.twitch_login
                        {
                            ui.add_space(10.0);
                            ui.horizontal(|ui| {
                                ui.label(tr("Código:"));
                                ui.label(
                                    RichText::new(user_code)
                                        .monospace()
                                        .size(16.0)
                                        .semibold()
                                        .color(theme::SPEC_AMBER),
                                );
                                if ui
                                    .add(
                                        GlassButton::accent(tr("Abrir twitch.tv/activate"))
                                            .pill(true)
                                            .min_size(Vec2::new(0.0, 28.0)),
                                    )
                                    .clicked()
                                {
                                    let _ = open::that(verification_uri);
                                }
                            });
                        }
                    });

                ui.add_space(12.0);

                // Cards dos destinos (Twitch, YouTube, Kick, TikTok, Custom)
                let mut dirty = false;
                let mut save_key_req: Option<(String, String)> = None;

                for dest in &mut app.settings.destinations {
                    GlassCard::new()
                        .elevation(GlassElevation::Elevated)
                        .padding(Margin::same(15))
                        .fill_width(true)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if ui.add(GlassToggle::new(&mut dest.enabled)).changed() {
                                    dirty = true;
                                }
                                platform_mark(ui, dest.platform);
                                ui.label(theme::text(ui, &dest.name, 15.0, FontWeight::Semibold, prism.palette.text_primary));
                                if dest.platform == PlatformId::Custom {
                                    if let Some(proto) = crate::multistream::destination_protocol_badge(&dest.server) {
                                        ui.add(GlassBadge::new(proto).variant(BadgeVariant::Neutral));
                                    }
                                }
                                ui.add_space(6.0);
                                let mut orient_idx = usize::from(dest.orientation == CanvasOrientation::Vertical);
                                if ui
                                    .add(GlassSegmented::new(&mut orient_idx, &["16:9", "9:16"]).height(26.0))
                                    .on_hover_text(tr("Canvas enviado para este destino"))
                                    .changed()
                                {
                                    dest.orientation = if orient_idx == 1 {
                                        CanvasOrientation::Vertical
                                    } else {
                                        CanvasOrientation::Horizontal
                                    };
                                    dirty = true;
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.add(
                                        GlassBadge::new(if dest.has_key {
                                            tr("Chave no cofre")
                                        } else {
                                            tr("Sem chave")
                                        })
                                        .variant(if dest.has_key {
                                            BadgeVariant::Success
                                        } else {
                                            BadgeVariant::Neutral
                                        })
                                        .dot(dest.has_key),
                                    );
                                });
                            });

                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                ui.label(tr("Servidor:"));
                                if ui
                                    .add(
                                        egui::TextEdit::singleline(&mut dest.server)
                                            .desired_width(320.0),
                                    )
                                    .changed()
                                {
                                    dirty = true;
                                }
                                ui.add_space(8.0);
                                ui.label("Bitrate:");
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

                            ui.add_space(6.0);
                            let key_buf = app.dest_key_inputs.entry(dest.id.clone()).or_default();
                            ui.horizontal(|ui| {
                                ui.label(tr("Chave RTMP:"));
                                ui.add(
                                    egui::TextEdit::singleline(key_buf)
                                        .password(true)
                                        .desired_width(290.0)
                                        .hint_text(if dest.has_key {
                                            tr("•••••••••••• (substituir)")
                                        } else {
                                            tr("Cole sua stream key aqui")
                                        }),
                                );
                                if ui
                                    .add(
                                        GlassButton::secondary(tr("Salvar no cofre"))
                                            .pill(true)
                                            .enabled(!key_buf.trim().is_empty())
                                            .min_size(Vec2::new(0.0, 28.0)),
                                    )
                                    .clicked()
                                {
                                    save_key_req =
                                        Some((dest.id.clone(), key_buf.trim().to_string()));
                                    key_buf.clear();
                                }
                            });
                        });
                    ui.add_space(10.0);
                }

                // Adicionar RTMP customizado
                GlassCard::new()
                    .elevation(GlassElevation::Subtle)
                    .padding(Margin::same(14))
                    .fill_width(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr("+ Novo destino RTMP"))
                                    .semibold()
                                    .color(prism.palette.text_primary),
                            );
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
                            if ui
                                .add(
                                    GlassButton::accent(tr("Adicionar"))
                                        .pill(true)
                                        .enabled(!app.new_dest_name.trim().is_empty())
                                        .min_size(Vec2::new(0.0, 28.0)),
                                )
                                .clicked()
                            {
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
                        });
                    });

                if dirty {
                    app.persist_destinations();
                }

                if let Some((dest_id, key)) = save_key_req {
                    let engine = app.engine.clone();
                    let tx = app.bg_tx.clone();
                    app.rt.spawn(async move {
                        let res = engine
                            .handle_command(
                                "dest_set_key",
                                json!({ "destinationId": dest_id, "key": key }),
                            )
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
            });
        });
}

// ------------------------------------------------------------------ Tela: Widgets & Kit

pub(crate) fn show_widgets_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();

    egui::CentralPanel::default()
        .frame(Frame::NONE.inner_margin(page_margin(ui)))
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(
                    RichText::new(tr("Widgets & Kit de Overlays"))
                        .size(21.0)
                        .semibold()
                        .color(prism.palette.text_primary),
                );
                ui.label(
                    RichText::new(
                        tr("Carregue sua pasta de overlays HTML com parsing estático seguro em Rust (sem eval)."),
                    )
                    .size(12.5)
                    .color(prism.palette.text_secondary),
                );
                ui.add_space(14.0);

                GlassCard::new()
                    .elevation(GlassElevation::Elevated)
                    .padding(Margin::same(16))
                    .fill_width(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let cur = app
                                .settings
                                .kit_path
                                .as_deref()
                                .unwrap_or(tr("Nenhuma pasta selecionada"));
                            ui.vertical(|ui| {
                                theme::section_heading(ui, tr("PASTA DO KIT"), &prism);
                                ui.label(
                                    RichText::new(cur)
                                        .monospace()
                                        .size(12.0)
                                        .color(prism.palette.text_secondary),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::button(ui, tr("Selecionar pasta do kit…"), BtnOpts::new(Btn::Accent).icon(Icon::Folder)).clicked() {
                                    if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                        let p = folder.to_string_lossy().to_string();
                                        app.settings.kit_path = Some(p.clone());
                                        app.persist_settings(json!({ "kitPath": p }));
                                        app.load_kit_async(p);
                                    }
                                }
                            });
                        });
                    });

                ui.add_space(14.0);
                if let Some(ref kit) = app.loaded_kit {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&kit.name)
                                .size(16.0)
                                .semibold()
                                .color(prism.palette.text_primary),
                        );
                        ui.add(
                            GlassBadge::new(&format!("{} widgets", kit.widgets.len()))
                                .variant(BadgeVariant::Accent),
                        );
                    });
                    ui.add_space(8.0);
                    for w in &kit.widgets {
                        GlassCard::new()
                            .elevation(GlassElevation::Subtle)
                            .padding(Margin::same(13))
                            .fill_width(true)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(
                                            RichText::new(&w.name)
                                                .semibold()
                                                .color(prism.palette.text_primary),
                                        );
                                        ui.label(
                                            RichText::new(&w.description)
                                                .size(11.8)
                                                .color(prism.palette.text_secondary),
                                        );
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        ui.add(
                                            GlassBadge::new(&format!("{}×{}", w.width, w.height))
                                                .variant(BadgeVariant::Neutral),
                                        );
                                    });
                                });
                            });
                        ui.add_space(6.0);
                    }
                } else {
                    GlassCard::new()
                        .elevation(GlassElevation::Subtle)
                        .padding(Margin::same(18))
                        .fill_width(true)
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(tr("Selecione uma pasta de kit para listar overlays, alertas e telas de pausa."))
                                    .color(prism.palette.text_secondary),
                            );
                        });
                }
            });
        });
}

// ------------------------------------------------------------------ Tela: Rede Local (LAN P2P)

pub(crate) fn show_lan_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();

    egui::CentralPanel::default()
        .frame(Frame::NONE.inner_margin(page_margin(ui)))
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(tr("Rede Local (LAN P2P)"))
                            .size(21.0)
                            .semibold()
                            .color(prism.palette.text_primary),
                    );
                    if app.lan_hosting {
                        ui.add(
                            GlassBadge::new(tr("HOST ATIVO"))
                                .variant(BadgeVariant::Success)
                                .dot(true),
                        );
                    }
                });
                ui.label(
                    RichText::new(
                        tr("Compartilhe a saída do estúdio em ultra-baixa latência na rede local com descoberta UDP e PIN."),
                    )
                    .size(12.5)
                    .color(prism.palette.text_secondary),
                );
                ui.add_space(14.0);

                GlassCard::new()
                    .elevation(GlassElevation::Elevated)
                    .padding(Margin::same(16))
                    .fill_width(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(tr("Transmitir na rede local (Host)"))
                                        .size(15.0)
                                        .semibold()
                                        .color(prism.palette.text_primary),
                                );
                                if app.lan_hosting {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} {}:{} · PIN: {}",
                                            tr("Ativo em"),
                                            app.lan_ip,
                                            app.lan_port,
                                            app.lan_pin.as_deref().unwrap_or(tr("livre"))
                                        ))
                                        .monospace()
                                        .color(prism.palette.accent),
                                    );
                                } else {
                                    ui.label(
                                        RichText::new(tr("Parado"))
                                            .color(prism.palette.text_secondary),
                                    );
                                }
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if app.lan_hosting {
                                    if ui
                                        .add(
                                            GlassButton::secondary(tr("Parar Host LAN"))
                                                .pill(true)
                                                .min_size(Vec2::new(0.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        let engine = app.engine.clone();
                                        let tx = app.bg_tx.clone();
                                        app.rt.spawn(async move {
                                            let _ = engine
                                                .handle_command("host_stop", Value::Null)
                                                .await;
                                            let _ = tx.send(BgUiMsg::LanHostStopped);
                                        });
                                    }
                                } else if theme::tally_button(ui, tr("Iniciar Host LAN")).clicked() {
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
                                            let port = res
                                                .get("port")
                                                .and_then(|v| v.as_u64())
                                                .unwrap_or(41235)
                                                as u16;
                                            let pin = res
                                                .get("pin")
                                                .and_then(|v| v.as_str())
                                                .map(str::to_string);
                                            let _ =
                                                tx.send(BgUiMsg::LanHostStarted { ip, port, pin });
                                        }
                                    });
                                }
                            });
                        });

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    GlassToggle::new(&mut app.settings.require_pin)
                                        .label(tr("Exigir código PIN (6 dígitos)")),
                                )
                                .changed()
                            {
                                app.persist_settings(
                                    json!({ "requirePin": app.settings.require_pin }),
                                );
                            }
                            ui.add_space(12.0);
                            if ui
                                .add(
                                    GlassButton::secondary(tr("Autorizar Firewall"))
                                        .pill(true)
                                        .min_size(Vec2::new(0.0, 28.0)),
                                )
                                .clicked()
                            {
                                let engine = app.engine.clone();
                                let tx = app.bg_tx.clone();
                                app.rt.spawn(async move {
                                    let res = engine
                                        .handle_command("firewall_authorize", Value::Null)
                                        .await;
                                    let ok =
                                        res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                                    let _ = tx.send(BgUiMsg::FirewallChecked(ok));
                                    let _ = tx.send(BgUiMsg::Toast {
                                        message: if ok {
                                            tr("Regras de firewall verificadas.").to_string()
                                        } else {
                                            tr("Não foi possível autorizar o firewall automaticamente.")
                                                .to_string()
                                        },
                                        is_error: !ok,
                                    });
                                });
                            }
                        });
                    });

                ui.add_space(12.0);
                GlassCard::new()
                    .elevation(GlassElevation::Elevated)
                    .padding(Margin::same(16))
                    .fill_width(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr("Computadores encontrados na LAN"))
                                    .size(15.0)
                                    .semibold()
                                    .color(prism.palette.text_primary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::button(
                                    ui,
                                    tr("Procurar na rede"),
                                    BtnOpts::new(Btn::Secondary).icon(Icon::Refresh).small(),
                                )
                                .clicked()
                                {
                                    let engine = app.engine.clone();
                                    let tx = app.bg_tx.clone();
                                    app.rt.spawn(async move {
                                        let _ = engine
                                            .handle_command("discovery_start", Value::Null)
                                            .await;
                                        let res = engine
                                            .handle_command("discovery_refresh", Value::Null)
                                            .await;
                                        if let Ok(hosts) =
                                            serde_json::from_value::<Vec<DiscoveredHost>>(res)
                                        {
                                            let _ = tx.send(BgUiMsg::DiscoveredHosts(hosts));
                                        }
                                    });
                                }
                            });
                        });
                        ui.add_space(8.0);
                        if app.lan_hosts.is_empty() {
                            ui.label(
                                RichText::new(tr("Nenhum host PrismCast detectado nesta rede."))
                                    .color(prism.palette.text_muted),
                            );
                        } else {
                            for h in &app.lan_hosts {
                                GlassCard::new()
                                    .elevation(GlassElevation::Subtle)
                                    .padding(Margin::symmetric(12, 8))
                                    .fill_width(true)
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(&h.name)
                                                    .semibold()
                                                    .color(prism.palette.text_primary),
                                            );
                                            ui.add(
                                                GlassBadge::new(&format!("{}:{}", h.ip, h.port))
                                                    .variant(BadgeVariant::Accent),
                                            );
                                            ui.label(
                                                RichText::new(&h.source_name)
                                                    .color(prism.palette.text_secondary),
                                            );
                                        });
                                    });
                                ui.add_space(5.0);
                            }
                        }
                    });
            });
        });
}

// ------------------------------------------------------------------ Tela: Ajustes

pub(crate) fn show_settings_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();

    egui::CentralPanel::default()
        .frame(Frame::NONE.inner_margin(page_margin(ui)))
        .show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(
                    RichText::new(tr("Ajustes do Estúdio"))
                        .size(21.0)
                        .semibold()
                        .color(prism.palette.text_primary),
                );
                ui.label(
                    RichText::new(
                        tr("Personalize a aparência PrismGlass, o pipeline GPU Zero-Copy, a Câmera Virtual e integrações."),
                    )
                    .size(12.5)
                    .color(prism.palette.text_secondary),
                );
                ui.add_space(14.0);
                super::autoconfig::show_settings_tools_card(app, ui);
                ui.add_space(14.0);

                super::settings_video::show_video_settings(app, ui);
                super::settings_audio::show_audio_settings(app, ui);
                super::settings_output::show_output_settings(app, ui);
                super::settings_ndi::show_ndi_settings(app, ui);
                super::settings_network::show_network_settings(app, ui);
                super::settings_hotkeys::show_hotkeys_settings(app, ui);
                super::settings_scripts::show_scripts_settings(app, ui);
                super::settings_plugins::show_plugins_settings(app, ui);
                super::show_obs_import_card(app, ui);

                // 0. Aparência: galeria de temas Prism / clássicos, cor de destaque e material
                GlassCard::new()
                    .elevation(GlassElevation::Elevated)
                    .padding(Margin::same(16))
                    .fill_width(true)
                    .show(ui, |ui| {
                        let mut app_dirty = false;
                        ui.horizontal(|ui| {
                            theme::icon(ui, Icon::Swatch, 16.0, prism.palette.accent);
                            ui.label(theme::text(ui, tr("Aparência"), 15.5, FontWeight::Semibold, prism.palette.text_primary));
                            theme::chip(ui, "EGUI-PRISMGLASS 0.3", prism.palette.text_muted);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if theme::button(ui, tr("Restaurar padrão"), BtnOpts::new(Btn::Ghost).icon(Icon::Undo).small())
                                    .clicked()
                                {
                                    // Restaura só a aparência: a barra lateral e o layout dos painéis ficam como estão.
                                    let keep_collapsed = app.settings.ui_appearance.sidebar_collapsed;
                                    let keep_docks = app.settings.ui_appearance.dock_layout.clone();
                                    app.settings.ui_appearance = UiAppearanceSettings {
                                        sidebar_collapsed: keep_collapsed,
                                        dock_layout: keep_docks,
                                        ..Default::default()
                                    };
                                    app_dirty = true;
                                }
                            });
                        });
                        ui.label(theme::text(
                            ui,
                            tr("Linguagem Prism: tipografia Inter, neutros calibrados e vidro reservado ao que flutua."),
                            12.0,
                            FontWeight::Regular,
                            prism.palette.text_secondary,
                        ));
                        ui.add_space(12.0);

                        let mut theme_gallery = |ui: &mut Ui, title: &str, presets: &[UiThemePreset], dirty: &mut bool| {
                            theme::section_heading(ui, title, &prism);
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
                                for &preset in presets {
                                    let active = app.settings.ui_appearance.preset == preset;
                                    if theme_card(ui, preset, app.settings.ui_appearance.accent, active).clicked() {
                                        app.settings.ui_appearance.preset = preset;
                                        *dirty = true;
                                    }
                                }
                            });
                            ui.add_space(12.0);
                        };
                        theme::section_heading(ui, tr("Idioma"), &prism);
                        ui.add_space(6.0);
                        let mut lang_idx =
                            usize::from(app.settings.ui_appearance.language == UiLanguage::En);
                        if ui
                            .add(
                                GlassSegmented::new(&mut lang_idx, &["Português (Brasil)", "English"])
                                    .height(30.0),
                            )
                            .changed()
                        {
                            app.settings.ui_appearance.language =
                                if lang_idx == 1 { UiLanguage::En } else { UiLanguage::PtBr };
                            app_dirty = true;
                        }
                        ui.add_space(14.0);
                        theme::section_heading(ui, tr("Escala da interface"), &prism);
                        ui.add_space(6.0);
                        const UI_SCALES: [f32; 4] = [0.9, 1.0, 1.1, 1.25];
                        let mut scale_idx = UI_SCALES
                            .iter()
                            .enumerate()
                            .min_by(|(_, a), (_, b)| {
                                (**a - app.settings.ui_appearance.ui_scale)
                                    .abs()
                                    .total_cmp(&(**b - app.settings.ui_appearance.ui_scale).abs())
                            })
                            .map_or(1, |(i, _)| i);
                        if ui
                            .add(
                                GlassSegmented::new(&mut scale_idx, &["90%", "100%", "110%", "125%"])
                                    .height(30.0),
                            )
                            .changed()
                        {
                            app.settings.ui_appearance.ui_scale = UI_SCALES[scale_idx];
                            app_dirty = true;
                        }
                        ui.add_space(14.0);
                        theme_gallery(ui, tr("Temas Prism"), &UiThemePreset::PRISM, &mut app_dirty);
                        theme_gallery(ui, tr("Clássicos (v0.2)"), &UiThemePreset::CLASSIC, &mut app_dirty);

                        theme::section_heading(ui, tr("Cor de destaque"), &prism);
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                            for accent in UiAccent::ALL {
                                let active = app.settings.ui_appearance.accent == accent;
                                if accent_swatch_button(ui, accent, active).clicked() {
                                    app.settings.ui_appearance.accent = accent;
                                    app_dirty = true;
                                }
                            }
                        });
                        if theme::accent_is_tally_like(prism.palette.accent) {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(tr("Com destaques vermelhos, a seleção usa um tom neutro para não ser confundida com \"no ar\"."))
                                    .size(11.0)
                                    .color(prism.palette.text_muted),
                            );
                        }
                        ui.add_space(14.0);

                        theme::section_heading(ui, tr("Material & fundo"), &prism);
                        ui.add_space(6.0);
                        let is_glass = prism.surface_style != SurfaceStyle::Minimal;
                        ui.columns(2, |cols| {
                            if is_glass
                                && cols[0]
                                    .add(
                                        GlassSlider::new(&mut app.settings.ui_appearance.glass_opacity, 0.55..=1.45)
                                            .label(tr("Densidade do vidro"))
                                            .suffix("×")
                                            .decimals(2),
                                    )
                                    .changed()
                            {
                                app_dirty = true;
                            }
                            if prism.surface_style == SurfaceStyle::Glass
                                && cols[0]
                                    .add(
                                        GlassSlider::new(&mut app.settings.ui_appearance.specular_intensity, 0.0..=1.8)
                                            .label(tr("Brilho especular"))
                                            .suffix("×")
                                            .decimals(2),
                                    )
                                    .changed()
                            {
                                app_dirty = true;
                            }
                            if cols[1]
                                .add(
                                    GlassSlider::new(&mut app.settings.ui_appearance.radius_scale, 0.5..=1.4)
                                        .label(tr("Arredondamento"))
                                        .suffix("×")
                                        .decimals(2),
                                )
                                .changed()
                            {
                                app_dirty = true;
                            }
                            if is_glass
                                && cols[1]
                                    .add(
                                        GlassSlider::new(&mut app.settings.ui_appearance.backdrop_intensity, 0.0..=1.4)
                                            .label(tr("Luz do fundo"))
                                            .suffix("×")
                                            .decimals(2),
                                    )
                                    .changed()
                            {
                                app_dirty = true;
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 18.0;
                            if is_glass
                                && ui
                                    .add(GlassToggle::new(&mut app.settings.ui_appearance.animate_backdrop).label(tr("Animar a luz do fundo")))
                                    .changed()
                            {
                                app_dirty = true;
                            }
                            if ui
                                .add(GlassToggle::new(&mut app.settings.ui_appearance.show_status_bar).label(tr("Barra de status com telemetria")))
                                .changed()
                            {
                                app_dirty = true;
                            }
                            if is_glass
                                && ui
                                    .add(
                                        GlassToggle::new(&mut app.settings.ui_appearance.real_blur)
                                            .label(tr("Desfoque real na GPU")),
                                    )
                                    .changed()
                            {
                                app_dirty = true;
                            }
                            let mut collapsed = app.settings.ui_appearance.sidebar_collapsed;
                            if ui.add(GlassToggle::new(&mut collapsed).label(tr("Barra lateral compacta"))).changed() {
                                app.settings.ui_appearance.sidebar_collapsed = collapsed;
                                app_dirty = true;
                            }
                            // Modo ao vivo: preferência persistida (o botão temporário fica no cabeçalho do palco).
                            let mut hide_live = app.settings.live_mode.hide_settings_when_live;
                            if ui
                                .add(GlassToggle::new(&mut hide_live).label(tr("Ocultar ajustes durante a live")))
                                .changed()
                            {
                                app.settings.live_mode.hide_settings_when_live = hide_live;
                                app.persist_settings(json!({ "liveMode": { "hideSettingsWhenLive": hide_live } }));
                            }
                        });

                        if app_dirty {
                            app.settings.ui_appearance.normalize();
                            app.persist_appearance();
                        }
                    });

                ui.add_space(12.0);

                // 1. Pipeline GPU Zero-Copy & Vídeo
                GlassCard::new()
                    .elevation(GlassElevation::Elevated)
                    .padding(Margin::same(16))
                    .fill_width(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(tr("Vídeo & Pipeline GPU Zero-Copy"))
                                    .size(15.0)
                                    .semibold()
                                    .color(prism.palette.text_primary),
                            );
                            ui.add(
                                GlassBadge::new(&format!(
                                    "{} · {}",
                                    app.gpu_status.compositor_backend, app.gpu_status.adapter_name
                                ))
                                .variant(BadgeVariant::Accent),
                            );
                        });
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.label(tr("FPS do estúdio:"));
                            for fps in [30u32, 60u32] {
                                if theme::glass_toggle_button(
                                    ui,
                                    &format!("{fps} FPS"),
                                    app.settings.studio.fps == fps,
                                )
                                .clicked()
                                {
                                    app.settings.studio.fps = fps;
                                    app.persist_studio();
                                }
                            }
                        });
                        ui.add_space(8.0);
                        let mut gpu_dirty = false;
                        if ui
                            .add(
                                GlassToggle::new(&mut app.settings.gpu_pipeline.zero_copy_enabled)
                                    .label(tr("Ativar captura GPU Zero-Copy (DXGI / PipeWire)")),
                            )
                            .changed()
                        {
                            gpu_dirty = true;
                        }
                        ui.add_space(4.0);
                        if ui
                            .add(
                                GlassToggle::new(&mut app.settings.gpu_pipeline.prefer_wgpu)
                                    .label(tr("Usar compositor acelerado por GPU (wgpu)")),
                            )
                            .changed()
                        {
                            gpu_dirty = true;
                        }
                        if gpu_dirty {
                            if let Ok(val) = serde_json::to_value(&app.settings.gpu_pipeline) {
                                app.persist_settings(json!({ "gpuPipeline": val }));
                            }
                        }
                    });

                ui.add_space(12.0);

                // 2. Câmera Virtual Nativa
                GlassCard::new()
                    .elevation(GlassElevation::Elevated)
                    .padding(Margin::same(16))
                    .fill_width(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(tr("Câmera Virtual Nativa"))
                                            .size(15.0)
                                            .semibold()
                                            .color(prism.palette.text_primary),
                                    );
                                    ui.add(
                                        GlassBadge::new(if app.virtual_cam.active {
                                            tr("Ativa")
                                        } else {
                                            tr("Parada")
                                        })
                                        .variant(if app.virtual_cam.active {
                                            BadgeVariant::Success
                                        } else {
                                            BadgeVariant::Neutral
                                        })
                                        .dot(app.virtual_cam.active),
                                    );
                                });
                                ui.label(
                                    RichText::new(format!(
                                        "{}: {}",
                                        tr("Frames enviados"),
                                        app.virtual_cam.frames_sent
                                    ))
                                    .monospace()
                                    .size(11.0)
                                    .color(prism.palette.text_secondary),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if app.virtual_cam.active {
                                    if ui
                                        .add(
                                            GlassButton::secondary(tr("Parar Câmera Virtual"))
                                                .pill(true)
                                                .min_size(Vec2::new(0.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        let engine = app.engine.clone();
                                        let tx = app.bg_tx.clone();
                                        app.rt.spawn(async move {
                                            let res = engine
                                                .handle_command("virtual_cam_stop", Value::Null)
                                                .await;
                                            if let Ok(st) = serde_json::from_value(res) {
                                                let _ = tx.send(BgUiMsg::VirtualCamStatus(st));
                                            }
                                        });
                                    }
                                } else if theme::tally_button(ui, tr("Iniciar Câmera Virtual"))
                                    .clicked()
                                {
                                    let engine = app.engine.clone();
                                    let tx = app.bg_tx.clone();
                                    let orient = app.settings.virtual_camera.orientation;
                                    app.rt.spawn(async move {
                                        let o = match orient {
                                            CanvasOrientation::Horizontal => "horizontal",
                                            CanvasOrientation::Vertical => "vertical",
                                        };
                                        let res = engine
                                            .handle_command(
                                                "virtual_cam_start",
                                                json!({ "orientation": o }),
                                            )
                                            .await;
                                        if let Ok(st) = serde_json::from_value(res) {
                                            let _ = tx.send(BgUiMsg::VirtualCamStatus(st));
                                        }
                                    });
                                }
                            });
                        });
                    });

                ui.add_space(12.0);

                // 3. Controle Externo (obs-websocket v5 / Stream Deck)
                GlassCard::new()
                    .elevation(GlassElevation::Elevated)
                    .padding(Margin::same(16))
                    .fill_width(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(
                                    tr("Controladores Externos (obs-websocket v5 / Stream Deck)"),
                                )
                                .size(15.0)
                                .semibold()
                                .color(prism.palette.text_primary),
                            );
                            ui.add(
                                GlassBadge::new(&if app.external_ctrl.obs_ws_running {
                                    format!(
                                        "{} ({} {})",
                                        tr("Rodando"),
                                        app.external_ctrl.obs_ws_clients,
                                        tr("clientes")
                                    )
                                } else {
                                    tr("Parado").to_string()
                                })
                                .variant(if app.external_ctrl.obs_ws_running {
                                    BadgeVariant::Success
                                } else {
                                    BadgeVariant::Neutral
                                })
                                .dot(app.external_ctrl.obs_ws_running),
                            );
                        });
                        ui.add_space(8.0);
                        let mut ext_dirty = false;
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    GlassToggle::new(
                                        &mut app.settings.external_control.obs_ws_enabled,
                                    )
                                    .label(tr("Ativar servidor obs-websocket v5")),
                                )
                                .changed()
                            {
                                ext_dirty = true;
                            }
                            ui.add_space(12.0);
                            ui.label(tr("Porta:"));
                            if ui
                                .add(
                                    egui::DragValue::new(
                                        &mut app.settings.external_control.obs_ws_port,
                                    )
                                    .range(1024..=65535),
                                )
                                .changed()
                            {
                                ext_dirty = true;
                            }
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(tr("Senha obs-websocket:"));
                            ui.add(
                                egui::TextEdit::singleline(&mut app.obs_password_input)
                                    .password(true)
                                    .desired_width(210.0)
                                    .hint_text(tr("Definir nova senha")),
                            );
                            if ui
                                .add(
                                    GlassButton::secondary(tr("Salvar senha"))
                                        .pill(true)
                                        .enabled(!app.obs_password_input.trim().is_empty())
                                        .min_size(Vec2::new(0.0, 28.0)),
                                )
                                .clicked()
                            {
                                let pwd = app.obs_password_input.trim().to_string();
                                app.obs_password_input.clear();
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
                        });
                        if ext_dirty {
                            if let Ok(val) = serde_json::to_value(&app.settings.external_control) {
                                app.persist_settings(json!({ "externalControl": val }));
                            }
                        }
                    });

                ui.add_space(12.0);

                // 4. Atualizador Automático (GitHub Releases)
                GlassCard::new()
                    .elevation(GlassElevation::Elevated)
                    .padding(Margin::same(16))
                    .fill_width(true)
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(tr("Atualizações (GitHub Releases)"))
                                            .size(15.0)
                                            .semibold()
                                            .color(prism.palette.text_primary),
                                    );
                                    ui.add(
                                        GlassBadge::new(&format!(
                                            "v{}",
                                            app.updater.current_version
                                        ))
                                        .variant(BadgeVariant::Neutral),
                                    );
                                });
                                ui.label(
                                    RichText::new(format!("{}: {}", tr("Modo"), app.updater.install_kind))
                                        .monospace()
                                        .size(11.0)
                                        .color(prism.palette.text_secondary),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .add(
                                        GlassButton::secondary(tr("Verificar atualizações"))
                                            .pill(true)
                                            .min_size(Vec2::new(0.0, 30.0)),
                                    )
                                    .clicked()
                                {
                                    let engine = app.engine.clone();
                                    let tx = app.bg_tx.clone();
                                    app.rt.spawn(async move {
                                        let res = engine
                                            .handle_command("updater_check", Value::Null)
                                            .await;
                                        if let Ok(st) = serde_json::from_value(res) {
                                            let _ = tx.send(BgUiMsg::UpdateStatus(st));
                                        }
                                    });
                                }
                                if app.updater.state == UpdateState::Available {
                                    if theme::button(ui, tr("Baixar atualização"), BtnOpts::new(Btn::Accent).icon(Icon::Download)).clicked() {
                                        let engine = app.engine.clone();
                                        app.rt.spawn(async move {
                                            let _ = engine
                                                .handle_command("updater_download", Value::Null)
                                                .await;
                                        });
                                    }
                                } else if app.updater.state == UpdateState::Ready
                                    && theme::tally_button(ui, tr("Instalar e reiniciar")).clicked()
                                {
                                    {
                                        let engine = app.engine.clone();
                                        let tx = app.bg_tx.clone();
                                        app.rt.spawn(async move {
                                            let res = engine
                                                .handle_command("updater_install", Value::Null)
                                                .await;
                                            if res.get("shouldExit").and_then(|v| v.as_bool())
                                                == Some(true)
                                            {
                                                let _ = tx.send(BgUiMsg::ExitRequested);
                                            }
                                        });
                                    }
                                }
                            });
                        });

                        if app.updater.state == UpdateState::Downloading {
                            ui.add_space(8.0);
                            ui.add(
                                egui::ProgressBar::new(
                                    (app.updater.progress_percent / 100.0).clamp(0.0, 1.0),
                                )
                                .text(format!("{:.0}%", app.updater.progress_percent)),
                            );
                        }
                        if let Some(ref err) = app.updater.error {
                            ui.add_space(6.0);
                            ui.label(RichText::new(err).color(theme::SPEC_RED).size(11.5));
                        }
                    });
            });
        });
}

/// Marca quadrada com a cor e as iniciais da plataforma de destino.
pub(crate) fn platform_mark(ui: &mut Ui, platform: PlatformId) {
    let (col, txt) = match platform {
        PlatformId::Twitch => (theme::TWITCH, "TW"),
        PlatformId::Youtube => (theme::YOUTUBE, "YT"),
        PlatformId::Kick => (theme::KICK, "K"),
        PlatformId::Tiktok => (theme::TIKTOK, "TT"),
        _ => (theme::SPEC_BLUE, "RT"),
    };
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 7.0, col.gamma_multiply(0.22));
    ui.painter().rect_stroke(
        rect,
        7.0,
        egui::Stroke::new(1.0, col.gamma_multiply(0.55)),
        egui::StrokeKind::Inside,
    );
    let f = theme::font(ui, 10.5, FontWeight::Semibold);
    ui.painter()
        .text(rect.center(), Align2::CENTER_CENTER, txt, f, col);
}

/// Cartão clicável de tema com miniatura renderizada pelo próprio tema.
pub(crate) fn theme_card(
    ui: &mut Ui,
    preset: UiThemePreset,
    accent: UiAccent,
    active: bool,
) -> egui::Response {
    let prism = ui.ctx().prism_theme();
    let size = Vec2::new(150.0, 128.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let mut preview = theme::base_theme(preset);
        theme::apply_accent(&mut preview, accent);
        let p = ui.painter();
        let cr = egui::CornerRadius::same(10);
        let fill = if resp.hovered() {
            theme::hover_fill(&prism)
        } else {
            Color32::TRANSPARENT
        };
        p.rect_filled(rect, cr, fill);
        let border = if active {
            egui::Stroke::new(2.0, prism.palette.accent)
        } else {
            egui::Stroke::new(1.0, theme::hairline_color(&prism))
        };
        p.rect_stroke(rect, cr, border, egui::StrokeKind::Inside);
        let thumb = egui::Rect::from_min_size(
            rect.min + Vec2::new(6.0, 6.0),
            Vec2::new(size.x - 12.0, 78.0),
        );
        theme::paint_theme_preview(p, thumb, &preview);
        let tf = theme::font(ui, 12.5, FontWeight::Medium);
        p.text(
            egui::pos2(rect.left() + 10.0, thumb.bottom() + 15.0),
            Align2::LEFT_CENTER,
            preset.label(),
            tf,
            prism.palette.text_primary,
        );
        let cf = theme::font(ui, 10.5, FontWeight::Regular);
        p.text(
            egui::pos2(rect.left() + 10.0, thumb.bottom() + 31.0),
            Align2::LEFT_CENTER,
            tr(preset.caption()),
            cf,
            prism.palette.text_muted,
        );
        if active {
            let c = egui::pos2(thumb.right() - 10.0, thumb.top() + 10.0);
            p.circle_filled(c, 8.0, prism.palette.accent);
            crate::native_ui::icons::paint_icon(
                p,
                egui::Rect::from_center_size(c, Vec2::splat(10.0)),
                Icon::Check,
                prism.on_accent(),
            );
        }
    }
    resp
}

/// Amostra circular de cor de destaque com rótulo.
pub(crate) fn accent_swatch_button(ui: &mut Ui, accent: UiAccent, active: bool) -> egui::Response {
    let prism = ui.ctx().prism_theme();
    let f = theme::font(ui, 12.0, FontWeight::Medium);
    let g =
        ui.painter()
            .layout_no_wrap(tr(accent.label()).to_owned(), f, prism.palette.text_primary);
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(g.size().x + 40.0, 30.0), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let p = ui.painter();
    let cr = egui::CornerRadius::same(15);
    if active {
        p.rect_filled(rect, cr, theme::hover_fill(&prism).gamma_multiply(2.0));
        p.rect_stroke(
            rect,
            cr,
            egui::Stroke::new(1.0, theme::hairline_color(&prism)),
            egui::StrokeKind::Inside,
        );
    } else if resp.hovered() {
        p.rect_filled(rect, cr, theme::hover_fill(&prism));
    }
    let c = egui::pos2(rect.left() + 16.0, rect.center().y);
    let col = theme::accent_swatch(accent);
    p.circle_filled(c, 8.0, col);
    if active {
        p.circle_stroke(c, 10.5, egui::Stroke::new(1.5, col));
    }
    p.galley_with_override_text_color(
        egui::pos2(rect.left() + 30.0, rect.center().y - g.size().y * 0.5),
        g,
        if active {
            prism.palette.text_primary
        } else {
            prism.palette.text_secondary
        },
    );
    resp
}

//! Assistente de primeiro uso em 3 passos: **tela → microfone → destino**.
//!
//! Aparece uma única vez (até `onboardingCompleted` ser salvo) e pode ser pulado a qualquer
//! momento. Cada passo usa as mesmas ações do estúdio (seletor nativo de captura, mixer e
//! cofre de chaves), então nada do que é configurado aqui fica "preso" ao assistente.

use super::screens::platform_mark;
#[allow(unused_imports)]
use super::*;

const STEPS: [(&str, &str); 3] = [
    ("Tela", "O que você vai transmitir"),
    ("Microfone", "Como sua voz vai soar"),
    ("Destino", "Para onde vai a live"),
];

fn finish(app: &mut PrismCastNativeApp, skipped: bool) {
    app.settings.onboarding_completed = true;
    app.onboarding_step = 0;
    app.persist_settings(json!({ "onboardingCompleted": true }));
    if !skipped {
        app.notify(
            tr("Tudo pronto! Use Ctrl+K para achar qualquer comando."),
            false,
        );
    }
}

/// Indicador de progresso: 3 segmentos com número e rótulo.
fn stepper(ui: &mut Ui, current: usize) {
    let prism = ui.ctx().prism_theme();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (i, (label, _)) in STEPS.iter().enumerate() {
            let done = i < current;
            let active = i == current;
            let (r, _) = ui.allocate_exact_size(Vec2::splat(22.0), egui::Sense::hover());
            let fill = if done || active {
                prism.palette.accent
            } else {
                theme::hover_fill(&prism).gamma_multiply(2.4)
            };
            ui.painter().circle_filled(r.center(), 11.0, fill);
            if done {
                crate::native_ui::icons::paint_icon(
                    ui.painter(),
                    egui::Rect::from_center_size(r.center(), Vec2::splat(11.0)),
                    Icon::Check,
                    prism.on_accent(),
                );
            } else {
                ui.painter().text(
                    r.center(),
                    Align2::CENTER_CENTER,
                    (i + 1).to_string(),
                    theme::num_font(ui, 11.5, FontWeight::Semibold),
                    if active {
                        prism.on_accent()
                    } else {
                        prism.palette.text_muted
                    },
                );
            }
            ui.label(theme::text(
                ui,
                tr(label),
                12.5,
                if active {
                    FontWeight::Semibold
                } else {
                    FontWeight::Medium
                },
                if active || done {
                    prism.palette.text_primary
                } else {
                    prism.palette.text_muted
                },
            ));
            if i + 1 < STEPS.len() {
                let (line, _) = ui.allocate_exact_size(Vec2::new(28.0, 22.0), egui::Sense::hover());
                ui.painter().hline(
                    line.x_range(),
                    line.center().y,
                    egui::Stroke::new(
                        1.5,
                        if done {
                            prism.palette.accent
                        } else {
                            theme::hairline_color(&prism)
                        },
                    ),
                );
            }
        }
    });
}

fn step_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let captures = app
        .editing_scene()
        .map(|s| {
            s.items
                .iter()
                .filter(|i| {
                    matches!(
                        i.source_type,
                        SourceType::ScreenCapture | SourceType::WindowCapture
                    )
                })
                .count()
        })
        .unwrap_or(0);
    ui.label(theme::text(
        ui,
        tr("Escolha uma tela inteira ou só a janela do jogo. A captura é nativa: sem popup de navegador e sem tirar o foco do que você está fazendo."),
        13.0,
        FontWeight::Regular,
        prism.palette.text_secondary,
    ));
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if theme::button(
            ui,
            tr("Capturar uma tela"),
            BtnOpts::new(Btn::Accent).icon(Icon::Monitor).height(36.0),
        )
        .clicked()
        {
            app.picker
                .open(PickerPurpose::AddNewSource, SourceKind::Screen, None);
        }
        if theme::button(
            ui,
            tr("Capturar uma janela"),
            BtnOpts::new(Btn::Secondary).icon(Icon::Window).height(36.0),
        )
        .clicked()
        {
            app.picker
                .open(PickerPurpose::AddNewSource, SourceKind::Window, None);
        }
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if theme::button(
            ui,
            tr("Importar do OBS"),
            BtnOpts::new(Btn::Ghost).icon(Icon::Download).small(),
        )
        .clicked()
        {
            app.obs_import_open = true;
        }
        ui.label(theme::text(
            ui,
            tr("Já usa o OBS? Traga suas cenas e o perfil."),
            12.0,
            FontWeight::Regular,
            prism.palette.text_muted,
        ));
    });
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        theme::status_dot(
            ui,
            if captures > 0 {
                theme::METER_OK
            } else {
                prism.palette.text_muted
            },
            false,
        );
        ui.label(theme::text(
            ui,
            if captures > 0 {
                crate::native_ui::i18n::pick(
                    format!("{captures} captura(s) na cena atual"),
                    format!("{captures} capture(s) in the current scene"),
                )
            } else {
                tr("Nenhuma captura ainda — você pode adicionar depois").to_string()
            },
            12.0,
            FontWeight::Medium,
            prism.palette.text_secondary,
        ));
    });
}

fn step_mic(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    ui.label(theme::text(
        ui,
        tr("Fale normalmente: o medidor deve ficar perto da marca de −18 dB. O noise gate corta o ruído de fundo quando você não está falando."),
        13.0,
        FontWeight::Regular,
        prism.palette.text_secondary,
    ));
    ui.add_space(14.0);
    let mut dirty = false;
    let width = ui.available_width();
    let levels = &app.audio_levels;
    let holds = &mut app.peak_holds;
    let Some(mic) = app
        .settings
        .audio_mixer
        .channels
        .iter_mut()
        .find(|c| c.kind == AudioChannelKind::Mic)
    else {
        theme::empty_state(
            ui,
            Icon::Mic,
            tr("Nenhum microfone no mixer"),
            tr("Você pode configurar um canal de microfone no Mixer depois."),
        );
        return;
    };
    let peak = levels.get(&mic.id).map(|l| l.peak_db).unwrap_or(-60.0);
    let hold = theme::update_peak_hold(holds, &mic.id, peak);
    ui.horizontal(|ui| {
        theme::icon(ui, Icon::Mic, 16.0, prism.palette.accent);
        ui.label(theme::text(
            ui,
            &mic.name,
            13.5,
            FontWeight::Semibold,
            prism.palette.text_primary,
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(theme::num_text(
                ui,
                format!("{:+.1} dB", mic.volume_db),
                12.0,
                FontWeight::Medium,
                prism.palette.text_secondary,
            ));
        });
    });
    ui.add_space(6.0);
    theme::paint_vu_meter_ex(ui, peak, Some(hold), mic.muted, width, 10.0);
    ui.add_space(8.0);
    if ui
        .add(
            GlassSlider::new(&mut mic.volume_db, -30.0..=12.0)
                .label(tr("Volume"))
                .suffix(" dB")
                .decimals(1),
        )
        .changed()
    {
        dirty = true;
    }
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        if ui
            .add(GlassToggle::new(&mut mic.filters.gate.enabled).label(tr("Noise gate")))
            .changed()
        {
            dirty = true;
        }
        if ui
            .add(GlassToggle::new(&mut mic.filters.compressor.enabled).label(tr("Compressor")))
            .changed()
        {
            dirty = true;
        }
        let mut live = !mic.muted;
        if ui
            .add(GlassToggle::new(&mut live).label(tr("Microfone ativo")))
            .changed()
        {
            mic.muted = !live;
            dirty = true;
        }
    });
    if dirty {
        app.persist_audio();
    }
}

fn step_destination(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    ui.label(theme::text(
        ui,
        tr("Escolha a plataforma e cole a chave de transmissão. Ela fica no cofre do sistema (DPAPI / Secret Service), nunca em texto puro."),
        13.0,
        FontWeight::Regular,
        prism.palette.text_secondary,
    ));
    ui.add_space(14.0);
    let labels: Vec<String> = app
        .settings
        .destinations
        .iter()
        .take(4)
        .map(|d| d.name.clone())
        .collect();
    if labels.is_empty() {
        return;
    }
    let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    app.onboarding_dest = app.onboarding_dest.min(refs.len() - 1);
    ui.add(GlassSegmented::new(&mut app.onboarding_dest, &refs).height(32.0));
    ui.add_space(12.0);
    let dest = app.settings.destinations[app.onboarding_dest].clone();
    ui.horizontal(|ui| {
        platform_mark(ui, dest.platform);
        ui.label(theme::text(
            ui,
            &dest.server,
            11.5,
            FontWeight::Regular,
            prism.palette.text_muted,
        ));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if dest.has_key {
                theme::chip(ui, tr("CHAVE NO COFRE"), theme::METER_OK);
            }
        });
    });
    ui.add_space(8.0);
    let mut save = false;
    ui.horizontal(|ui| {
        let r = ui.add(
            egui::TextEdit::singleline(&mut app.onboarding_key)
                .password(true)
                .desired_width(ui.available_width() - 150.0)
                .margin(Margin::symmetric(10, 8))
                .hint_text(if dest.has_key {
                    tr("•••••••••• (substituir chave)")
                } else {
                    tr("Cole sua stream key")
                }),
        );
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (theme::button(
            ui,
            tr("Salvar e ativar"),
            BtnOpts::new(Btn::Accent)
                .icon(Icon::Key)
                .enabled(!app.onboarding_key.trim().is_empty())
                .height(34.0),
        )
        .clicked()
            || enter)
            && !app.onboarding_key.trim().is_empty()
        {
            save = true;
        }
    });
    if dest.platform == PlatformId::Twitch && !app.twitch_caps.linked {
        ui.add_space(6.0);
        ui.label(theme::text(
            ui,
            tr("Prefere não copiar a chave? Entre com a Twitch em Destinos depois."),
            11.5,
            FontWeight::Regular,
            prism.palette.text_muted,
        ));
    }
    if save {
        let key = std::mem::take(&mut app.onboarding_key).trim().to_string();
        if let Some(d) = app
            .settings
            .destinations
            .iter_mut()
            .find(|d| d.id == dest.id)
        {
            d.enabled = true;
        }
        app.persist_destinations();
        let engine = app.engine.clone();
        let tx = app.bg_tx.clone();
        let dest_id = dest.id.clone();
        app.rt.spawn(async move {
            let res = engine
                .handle_command(
                    "dest_set_key",
                    json!({ "destinationId": dest_id, "key": key }),
                )
                .await;
            let ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            let _ = tx.send(BgUiMsg::SettingsRefreshed(engine.store.snapshot()));
            let _ = tx.send(BgUiMsg::Toast {
                message: if ok {
                    tr("Destino ativado — chave salva no cofre.").to_string()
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

/// Desenha o assistente (se ainda não concluído).
pub(crate) fn show_onboarding(app: &mut PrismCastNativeApp, ctx: &Context) {
    if app.settings.onboarding_completed || app.picker.open {
        return;
    }
    let prism = ctx.prism_theme();
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique("onboarding_scrim"))
        .fixed_pos(screen.min)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let _ = ui.allocate_exact_size(screen.size(), egui::Sense::click());
            let scrim = match prism.mode {
                ThemeMode::Dark => Color32::from_black_alpha(150),
                ThemeMode::Light => Color32::from_rgba_unmultiplied(15, 18, 26, 90),
            };
            ui.painter().rect_filled(screen, 0.0, scrim);
        });

    let step = app.onboarding_step.min(STEPS.len() - 1);
    let mut next = false;
    let mut back = false;
    let mut skip = false;
    let mut open_wizard = false;
    egui::Window::new("onboarding_modal")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .order(egui::Order::Foreground)
        .fixed_size(Vec2::new(560.0, 0.0))
        .frame(Frame::NONE.inner_margin(Margin::same(24)))
        .show(ctx, |ui| {
            let bg = ui.painter().add(egui::Shape::Noop);
            ui.horizontal(|ui| {
                let (logo, _) = ui.allocate_exact_size(Vec2::new(30.0, 26.0), egui::Sense::hover());
                theme::paint_prism_logo(ui.painter(), logo, &prism);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.label(theme::text(
                        ui,
                        tr("Boas-vindas ao PrismCast"),
                        17.0,
                        FontWeight::Semibold,
                        prism.palette.text_primary,
                    ));
                    ui.label(theme::text(
                        ui,
                        tr("Três passos e você está pronto para entrar ao vivo."),
                        12.0,
                        FontWeight::Regular,
                        prism.palette.text_muted,
                    ));
                });
            });
            ui.add_space(16.0);
            stepper(ui, step);
            ui.add_space(16.0);
            theme::hairline(ui, &prism);
            ui.add_space(14.0);
            ui.label(theme::text(
                ui,
                tr(STEPS[step].1),
                15.0,
                FontWeight::Semibold,
                prism.palette.text_primary,
            ));
            ui.add_space(4.0);
            match step {
                0 => step_screen(app, ui),
                1 => step_mic(app, ui),
                _ => step_destination(app, ui),
            }
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                if theme::button(
                    ui,
                    tr("Pular configuração"),
                    BtnOpts::new(Btn::Ghost).small(),
                )
                .clicked()
                {
                    skip = true;
                }
                if theme::button(ui, tr("Auto-configurar…"), BtnOpts::new(Btn::Ghost).small())
                    .clicked()
                {
                    open_wizard = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let last = step + 1 == STEPS.len();
                    if theme::button(
                        ui,
                        if last { tr("Concluir") } else { tr("Próximo") },
                        BtnOpts::new(Btn::Accent)
                            .icon(if last {
                                Icon::Check
                            } else {
                                Icon::ChevronRight
                            })
                            .height(34.0)
                            .min_width(118.0),
                    )
                    .clicked()
                    {
                        next = true;
                    }
                    if step > 0
                        && theme::button(
                            ui,
                            tr("Voltar"),
                            BtnOpts::new(Btn::Secondary)
                                .icon(Icon::ChevronLeft)
                                .height(34.0),
                        )
                        .clicked()
                    {
                        back = true;
                    }
                });
            });
            let card = ui.min_rect().expand(24.0);
            ui.painter().set(
                bg,
                egui::Shape::Vec(theme::glass_shapes_ui(
                    ui,
                    card,
                    &prism.surface(GlassElevation::Floating),
                    false,
                    1.0,
                )),
            );
        });

    if open_wizard {
        app.autoconfig_ui.open_wizard();
    }
    if skip {
        finish(app, true);
    } else if next {
        if step + 1 >= STEPS.len() {
            finish(app, false);
        } else {
            app.onboarding_step = step + 1;
        }
    } else if back {
        app.onboarding_step = step.saturating_sub(1);
    }
}

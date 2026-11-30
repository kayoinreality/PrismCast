//! Primeiro uso em tela cheia (SPEC §3.7): três passos — **tela → microfone → destino**.
//!
//! Fase 2c: tela preta inteira (não mais um card). Marca e nome no canto superior esquerdo,
//! "Pular configuração" no direito, barra de progresso de 3 segmentos que acende com o espectro,
//! "Passo N de 3" em mono, título 34/600, texto `fg_2` e escolhas em cartões com miniatura.
//! Os passos e as ações são os mesmos de antes: captura nativa, mixer e cofre de chaves.
//!
//! Aparece uma única vez (até `onboardingCompleted` ser salvo) e pode ser pulado a qualquer momento.

#[allow(unused_imports)]
use super::*;
use crate::native_ui::theme::Palette;
use egui::{Align, CornerRadius, Id, Painter, Rect, Sense, Stroke, UiBuilder};

const STEPS: [(&str, &str); 3] = [
    ("Tela", "O que você vai transmitir"),
    ("Microfone", "Como sua voz vai soar"),
    ("Destino", "Para onde vai a live"),
];

/// Texto de apoio de cada passo.
const STEP_BODY: [&str; 3] = [
    "Escolha uma tela inteira ou só a janela do jogo. A captura é nativa: sem popup de navegador e sem tirar o foco do que você está fazendo.",
    "Fale normalmente: o medidor deve ficar perto da marca de −18 dB. O noise gate corta o ruído de fundo quando você não está falando.",
    "Escolha a plataforma e cole a chave de transmissão. Ela fica no cofre do sistema (DPAPI / Secret Service), nunca em texto puro.",
];

/// Largura do bloco central dos passos.
const COLUMN_W: f32 = 720.0;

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

/// Barra de 3 segmentos de 240×3 px. O passo `current` (0..=2) acende `current + 1` segmentos
/// com o espectro: passo 1 vermelho→laranja, passo 2 até verde, passo 3 completo.
fn progress_bar(ui: &mut Ui, current: usize) {
    let p = pal(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(240.0, 3.0), Sense::hover());
    let gap = 6.0;
    let seg_w = (rect.width() - gap * 2.0) / 3.0;
    let mut lit: Option<Rect> = None;
    for i in 0..STEPS.len() {
        let x = rect.left() + i as f32 * (seg_w + gap);
        let seg = Rect::from_min_size(pos2(x, rect.top()), vec2(seg_w, rect.height()));
        ui.painter()
            .rect_filled(seg, CornerRadius::same(2), p.ink_4);
        if i <= current {
            lit = Some(lit.map_or(seg, |l| l.union(seg)));
        }
    }
    if let Some(lit) = lit {
        theme::paint_spectrum_span(ui.painter(), lit, 2 * (current + 1));
    }
}

/// Miniatura de tela inteira, janela ou OBS para os cartões do passo 1.
fn paint_capture_thumb(painter: &Painter, rect: Rect, kind: usize, p: Palette) {
    painter.rect_filled(rect, CornerRadius::same(9), p.ink_2);
    match kind {
        0 => {
            let screen = rect.shrink(rect.width() * 0.12);
            painter.rect_filled(
                screen,
                CornerRadius::same(4),
                Color32::from_rgb(0x12, 0x12, 0x15),
            );
            let mid = Rect::from_min_size(
                pos2(
                    screen.left() + screen.width() * 0.3,
                    screen.top() + screen.height() * 0.3,
                ),
                vec2(screen.width() * 0.4, screen.height() * 0.3),
            );
            painter.rect_filled(mid, CornerRadius::same(3), p.ink_4);
        }
        1 => {
            let win = Rect::from_center_size(
                rect.center(),
                vec2(rect.width() * 0.6, rect.height() * 0.55),
            );
            painter.rect_filled(
                win,
                CornerRadius::same(5),
                Color32::from_rgb(0x12, 0x12, 0x15),
            );
            let bar = Rect::from_min_size(win.min, vec2(win.width(), win.height() * 0.2));
            painter.rect_filled(bar, CornerRadius::same(5), p.ink_4);
        }
        _ => {
            for i in 0..3 {
                let offset = i as f32 * rect.width() * 0.07;
                let r = Rect::from_min_size(
                    pos2(
                        rect.left() + rect.width() * 0.2 + offset,
                        rect.top() + rect.height() * 0.2 + offset * 0.6,
                    ),
                    vec2(rect.width() * 0.44, rect.height() * 0.52),
                );
                painter.rect_stroke(
                    r,
                    CornerRadius::same(5),
                    Stroke::new(1.0, p.line_2),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
}

fn step_screen(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);
    let choice_id = Id::unique("onboarding_capture_choice");
    // Nenhum cartão marcado até a primeira escolha (`usize::MAX` = nenhum).
    let mut choice: usize = ui.data(|d| d.get_temp(choice_id)).unwrap_or(usize::MAX);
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

    let gap = 16.0;
    let w = ((COLUMN_W - gap * 2.0) / 3.0).min(220.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        if theme::choice_card(ui, tr("Tela inteira"), choice == 0, w, |painter, rect| {
            paint_capture_thumb(painter, rect, 0, p);
        })
        .clicked()
        {
            choice = 0;
            app.picker
                .open(PickerPurpose::AddNewSource, SourceKind::Screen, None);
        }
        if theme::choice_card(
            ui,
            tr("Uma janela específica"),
            choice == 1,
            w,
            |painter, rect| {
                paint_capture_thumb(painter, rect, 1, p);
            },
        )
        .clicked()
        {
            choice = 1;
            app.picker
                .open(PickerPurpose::AddNewSource, SourceKind::Window, None);
        }
        if theme::choice_card(
            ui,
            tr("Importar do OBS"),
            choice == 2,
            w,
            |painter, rect| {
                paint_capture_thumb(painter, rect, 2, p);
            },
        )
        .clicked()
        {
            choice = 2;
            app.obs_import_open = true;
        }
    });
    ui.data_mut(|d| d.insert_temp(choice_id, choice));

    ui.add_space(18.0);
    ui.horizontal(|ui| {
        theme::status_dot(
            ui,
            if captures > 0 {
                theme::METER_OK
            } else {
                p.fg_4
            },
            false,
        );
        ui.label(theme::text(
            ui,
            if captures > 0 {
                pick(
                    format!("{captures} captura(s) na cena atual"),
                    format!("{captures} capture(s) in the current scene"),
                )
            } else {
                tr("Nenhuma captura ainda — você pode adicionar depois").to_string()
            },
            12.0,
            FontWeight::Medium,
            p.fg_2,
        ));
    });
}

/// Interruptor com rótulo à direita (usado no passo do microfone). Devolve `true` se mudou.
fn labeled_toggle(ui: &mut Ui, label: &str, on: &mut bool) -> bool {
    let p = pal(ui);
    let mut changed = false;
    ui.horizontal(|ui| {
        if theme::toggle(ui, on).changed() {
            changed = true;
        }
        ui.label(theme::text(ui, label, 12.5, FontWeight::Regular, p.fg_2));
    });
    changed
}

fn step_mic(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);
    let mut dirty = false;
    let width = COLUMN_W;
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
        theme::icon(ui, Icon::Mic, 16.0, p.fg_2);
        ui.label(theme::text(ui, &mic.name, 14.0, FontWeight::Semibold, p.fg));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(theme::num_text(
                ui,
                format!("{:+.1} dB", mic.volume_db),
                12.0,
                FontWeight::Medium,
                p.fg_2,
            ));
        });
    });
    ui.add_space(8.0);
    theme::paint_vu_meter_ex(ui, peak, Some(hold), mic.muted, width, 10.0);
    ui.add_space(14.0);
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
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 22.0;
        if labeled_toggle(ui, tr("Noise gate"), &mut mic.filters.gate.enabled) {
            dirty = true;
        }
        if labeled_toggle(ui, tr("Compressor"), &mut mic.filters.compressor.enabled) {
            dirty = true;
        }
        let mut live = !mic.muted;
        if labeled_toggle(ui, tr("Microfone ativo"), &mut live) {
            mic.muted = !live;
            dirty = true;
        }
    });
    if dirty {
        app.persist_audio();
    }
}

fn step_destination(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);
    let count = app.settings.destinations.len().min(4);
    if count == 0 {
        return;
    }
    app.onboarding_dest = app.onboarding_dest.min(count - 1);

    let gap = 14.0;
    let w = ((COLUMN_W - gap * (count as f32 - 1.0)) / count as f32).min(200.0);
    let dests: Vec<Destination> = app
        .settings
        .destinations
        .iter()
        .take(count)
        .cloned()
        .collect();
    let big = theme::font(ui, 22.0, FontWeight::Semibold);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (i, dest) in dests.iter().enumerate() {
            let (letter, dot) = match dest.platform {
                PlatformId::Twitch => ("T", Some(theme::TWITCH)),
                PlatformId::Youtube => ("Y", Some(theme::YOUTUBE)),
                PlatformId::Kick => ("K", Some(theme::KICK)),
                PlatformId::Tiktok => ("TK", Some(theme::TIKTOK)),
                _ => ("R", None),
            };
            let name = dest.name.clone();
            if theme::choice_card(ui, &name, app.onboarding_dest == i, w, |painter, rect| {
                painter.rect_filled(rect, CornerRadius::same(9), p.ink_2);
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    letter,
                    big.clone(),
                    p.fg,
                );
                if let Some(c) = dot {
                    painter.circle_filled(
                        pos2(rect.center().x + 18.0, rect.center().y + 14.0),
                        5.0,
                        c,
                    );
                }
            })
            .clicked()
            {
                app.onboarding_dest = i;
            }
        }
    });
    ui.add_space(14.0);

    let dest = dests[app.onboarding_dest.min(dests.len() - 1)].clone();
    ui.horizontal(|ui| {
        ui.label(theme::text(
            ui,
            &dest.server,
            11.5,
            FontWeight::Regular,
            p.fg_3,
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
                .desired_width(COLUMN_W - 200.0)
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
            BtnOpts::new(Btn::Secondary)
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
            p.fg_3,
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

/// Desenha o primeiro uso em tela cheia (se ainda não concluído).
pub(crate) fn show_onboarding(app: &mut PrismCastNativeApp, ctx: &Context) {
    if app.settings.onboarding_completed || app.picker.open {
        return;
    }
    let p = theme::palette(ctx);
    let screen = ctx.content_rect();
    let step = app.onboarding_step.min(STEPS.len() - 1);
    let mut next = false;
    let mut back = false;
    let mut skip = false;
    let mut open_wizard = false;

    egui::Area::new(Id::unique("onboarding_fullscreen"))
        .fixed_pos(screen.min)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            ui.set_min_size(screen.size());
            ui.painter()
                .rect_filled(screen, CornerRadius::ZERO, p.black);
            ui.scope_builder(UiBuilder::new().max_rect(screen.shrink(28.0)), |ui| {
                // Barra superior: marca à esquerda, "Pular configuração" à direita.
                ui.horizontal(|ui| {
                    let (logo, _) = ui.allocate_exact_size(vec2(22.0, 20.0), Sense::hover());
                    theme::paint_prism_logo(ui.painter(), logo, &ctx.prism_theme());
                    ui.label(theme::text(
                        ui,
                        "PrismCast",
                        14.0,
                        FontWeight::Semibold,
                        p.fg,
                    ));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::button(
                            ui,
                            tr("Pular configuração"),
                            BtnOpts::new(Btn::Ghost).small(),
                        )
                        .clicked()
                        {
                            skip = true;
                        }
                    });
                });

                ui.add_space(((screen.height() - 56.0 - 28.0 * 2.0) * 0.12).max(12.0));
                ui.vertical_centered(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    progress_bar(ui, step);
                    ui.add_space(22.0);
                    ui.label(theme::num_text(
                        ui,
                        pick(
                            format!("Passo {} de 3", step + 1),
                            format!("Step {} of 3", step + 1),
                        ),
                        12.0,
                        FontWeight::Regular,
                        p.fg_3,
                    ));
                    ui.add_space(12.0);
                    ui.label(theme::text(
                        ui,
                        tr(STEPS[step].1),
                        34.0,
                        FontWeight::Semibold,
                        p.fg,
                    ));
                    ui.add_space(10.0);
                    // Texto de apoio com ~46 caracteres por linha (SPEC §3.7).
                    ui.allocate_ui_with_layout(
                        vec2(470.0, 0.0),
                        Layout::top_down(Align::Center),
                        |ui| {
                            ui.label(theme::text(
                                ui,
                                tr(STEP_BODY[step]),
                                14.5,
                                FontWeight::Regular,
                                p.fg_2,
                            ));
                        },
                    );
                    ui.add_space(26.0);

                    ui.allocate_ui_with_layout(
                        vec2(COLUMN_W, 0.0),
                        Layout::top_down(Align::Center),
                        |ui| match step {
                            0 => step_screen(app, ui),
                            1 => step_mic(app, ui),
                            _ => step_destination(app, ui),
                        },
                    );

                    ui.add_space(30.0);
                    ui.allocate_ui_with_layout(
                        vec2(COLUMN_W, 36.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            if theme::button(
                                ui,
                                tr("Auto-configurar…"),
                                BtnOpts::new(Btn::Ghost).small(),
                            )
                            .clicked()
                            {
                                open_wizard = true;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let last = step + 1 == STEPS.len();
                                if theme::button(
                                    ui,
                                    if last {
                                        tr("Concluir")
                                    } else {
                                        tr("Continuar")
                                    },
                                    BtnOpts::new(Btn::Accent)
                                        .icon(if last {
                                            Icon::Check
                                        } else {
                                            Icon::ChevronRight
                                        })
                                        .height(36.0)
                                        .min_width(128.0),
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
                                            .height(36.0)
                                            .min_width(104.0),
                                    )
                                    .clicked()
                                {
                                    back = true;
                                }
                            });
                        },
                    );
                });
            });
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

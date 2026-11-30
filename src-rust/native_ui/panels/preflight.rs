//! Pré-voo antes de transmitir (SPEC §3.6): popover de 380 px ancorado no botão Transmitir.
//!
//! Mostra o que vai sair (cena, resoluções e fps), um check por destino ligado, a linha do
//! microfone e os destinos que ficam de fora. O botão grande conta 3 s e então chama a mesma
//! ação de iniciar transmissão (`toggle_live`). Esc ou clique fora cancela. "Não perguntar de
//! novo" grava `skip_preflight` e segue com a transmissão.

#[allow(unused_imports)]
use super::*;
use crate::native_ui::i18n::is_en;
use crate::protocol::{AudioChannelKind, CanvasOrientation};
use egui::{pos2, vec2, Key, Margin, Rect, Sense};
use egui_prismglass::FontWeight;
use std::time::Instant;

/// Largura do popover (SPEC §3.6).
const POPOVER_W: f32 = 380.0;
/// Tempo da contagem antes de transmitir.
pub const PREFLIGHT_SECS: f32 = 3.0;
/// Nível (dB) acima do qual o microfone conta como "com sinal".
const MIC_SIGNAL_DB: f32 = -60.0;

/// Estado do popover: aberto desde `started`, com a contagem em andamento.
#[derive(Debug, Default)]
pub struct PreflightState {
    pub open: bool,
    started: Option<Instant>,
}

impl PreflightState {
    pub fn open_now(&mut self) {
        self.open = true;
        self.started = Some(Instant::now());
    }

    pub fn cancel(&mut self) {
        self.open = false;
        self.started = None;
    }

    /// Só para capturas de depuração (`PRISMCAST_DEBUG_OPEN=preflight`): a contagem não anda.
    pub fn hold_for_capture(&mut self) {
        self.started = None;
    }

    /// Segundos restantes da contagem (0 quando acabou ou não começou).
    fn remaining(&self, now: Instant) -> f32 {
        let elapsed = self
            .started
            .map(|s| now.duration_since(s).as_secs_f32())
            .unwrap_or(0.0);
        (PREFLIGHT_SECS - elapsed).max(0.0)
    }
}

/// Destino que entra na transmissão (ligado e com chave).
fn included(d: &crate::protocol::Destination) -> bool {
    d.enabled && d.has_key
}

/// Número com separador de milhar (6.000 em pt-BR, 6,000 em inglês).
fn thousands(n: u32) -> String {
    let sep = if is_en() { ',' } else { '.' };
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}

/// Resumo do cabeçalho: cena · resoluções · fps.
fn summary(app: &PrismCastNativeApp) -> String {
    let scene = app
        .settings
        .scenes
        .scenes
        .iter()
        .find(|s| s.id == app.settings.scenes.active_scene_id)
        .map(|s| s.name.clone())
        .unwrap_or_else(|| tr("Cena principal").to_string());
    let v = &app.settings.video;
    let (w, h) = (v.output_width, v.output_height);
    let vertical_in_use = app
        .settings
        .destinations
        .iter()
        .any(|d| included(d) && d.orientation == CanvasOrientation::Vertical);
    let res = if vertical_in_use {
        format!("{w}×{h} e {h}×{w}")
    } else {
        format!("{w}×{h}")
    };
    let fps = v.fps();
    let fps_s = if (fps - fps.round()).abs() < 0.01 {
        format!("{}", fps.round() as u32)
    } else {
        format!("{fps:.2}")
    };
    format!("{scene} · {res} · {fps_s} fps")
}

/// Linha do microfone, quando há canal de microfone com nível medido.
fn mic_line(app: &PrismCastNativeApp) -> Option<(bool, String)> {
    let ch = app
        .settings
        .audio_mixer
        .channels
        .iter()
        .find(|c| c.kind == AudioChannelKind::Mic)?;
    if ch.muted {
        return Some((false, tr("silenciado").to_string()));
    }
    let level = app.audio_levels.get(&ch.id)?;
    let db = level.peak_db;
    if db > MIC_SIGNAL_DB {
        Some((true, format!("{} · {:.0} dB", tr("com sinal"), db)))
    } else {
        Some((false, tr("sem sinal").to_string()))
    }
}

/// Uma linha do checklist: ícone (check verde ou atenção amarelo) num círculo `ink_3`, nome,
/// detalhe em `fg_3` e um valor em mono à direita.
fn check_row(ui: &mut egui::Ui, p: &theme::Palette, ok: bool, name: &str, detail: &str, end: &str) {
    ui.allocate_ui_with_layout(
        vec2(POPOVER_W, 34.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add_space(18.0);
            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 9.0, p.ink_3);
            let col = if ok {
                theme::SPEC_GREEN
            } else {
                theme::SPEC_YELLOW
            };
            paint_icon(
                ui.painter(),
                Rect::from_center_size(r.center(), vec2(10.0, 10.0)),
                if ok { Icon::Check } else { Icon::Warn },
                col,
            );
            ui.add_space(10.0);
            ui.label(theme::text(ui, name, 13.0, FontWeight::Medium, p.fg));
            if !detail.is_empty() {
                ui.label(theme::text(ui, detail, 12.0, FontWeight::Regular, p.fg_3));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(18.0);
                if !end.is_empty() {
                    ui.label(theme::num_text(ui, end, 11.0, FontWeight::Regular, p.fg_3));
                }
            });
        },
    );
}

/// Desenha o popover e age sobre ele. Chamado todo quadro, depois da barra superior.
pub(crate) fn show_preflight(app: &mut PrismCastNativeApp, ctx: &Context) {
    if !app.preflight.open {
        return;
    }
    if app.multistream.active {
        app.preflight.cancel();
        return;
    }
    let p = theme::palette(ctx);
    let screen = ctx.content_rect();
    let reduce = app.settings.ui_appearance.reduce_motion;
    let anchor = app.go_live_anchor.unwrap_or_else(|| {
        Rect::from_min_size(
            pos2(screen.right() - 120.0, screen.top() + 6.0),
            vec2(112.0, 32.0),
        )
    });

    let targets: Vec<crate::protocol::Destination> = app
        .settings
        .destinations
        .iter()
        .filter(|d| included(d))
        .cloned()
        .collect();
    let has_targets = !targets.is_empty();
    let remaining = app.preflight.remaining(Instant::now());
    let count = remaining.ceil().max(1.0) as u32;
    let frac = 1.0 - remaining / PREFLIGHT_SECS;

    if has_targets && remaining <= 0.0 {
        app.preflight.cancel();
        app.toggle_live();
        return;
    }

    let x =
        (anchor.right() - POPOVER_W).clamp(screen.left() + 8.0, screen.right() - POPOVER_W - 8.0);
    let y = anchor.bottom() + 8.0;
    let mut go_now = false;
    let mut skip_forever = false;
    let mut open_destinations = false;

    let area = egui::Area::new(egui::Id::NULL.with("preflight_popover"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(x, y))
        .show(ctx, |ui| {
            ui.set_width(POPOVER_W);
            theme::glass_frame_show(ui, theme::GlassKind::Popup, Margin::ZERO, |ui| {
                ui.set_width(POPOVER_W);
                // Cabeçalho
                egui::Frame::NONE
                    .inner_margin(Margin {
                        left: 18,
                        right: 18,
                        top: 18,
                        bottom: 12,
                    })
                    .show(ui, |ui| {
                        ui.set_width(POPOVER_W - 36.0);
                        ui.label(theme::text(
                            ui,
                            tr("Pronto para transmitir"),
                            15.0,
                            FontWeight::Semibold,
                            p.fg,
                        ));
                        ui.label(theme::text(
                            ui,
                            summary(app),
                            12.5,
                            FontWeight::Regular,
                            p.fg_3,
                        ));
                    });

                // Checklist: destinos ligados, microfone e os que ficam de fora.
                for d in &targets {
                    let res = match d.orientation {
                        CanvasOrientation::Horizontal => "16:9",
                        CanvasOrientation::Vertical => "9:16",
                    };
                    check_row(
                        ui,
                        &p,
                        true,
                        &d.name,
                        "",
                        &format!("{res} · {}", thousands(d.bitrate_kbps)),
                    );
                }
                if let Some((ok, text)) = mic_line(app) {
                    check_row(ui, &p, ok, tr("Microfone"), &text, "");
                }
                for d in app
                    .settings
                    .destinations
                    .iter()
                    .filter(|d| !included(d) && (d.enabled || d.has_key))
                {
                    let why = if d.enabled {
                        tr("sem chave, fica de fora")
                    } else {
                        tr("desligado, fica de fora")
                    };
                    check_row(ui, &p, false, &d.name, why, "");
                }
                if !has_targets {
                    check_row(ui, &p, false, tr("Nenhum destino ligado"), "", "");
                }

                // Ação principal e rodapé
                egui::Frame::NONE
                    .inner_margin(Margin {
                        left: 18,
                        right: 18,
                        top: 14,
                        bottom: 18,
                    })
                    .show(ui, |ui| {
                        ui.set_width(POPOVER_W - 36.0);
                        if has_targets {
                            let label = tr("Transmitindo em");
                            let (rect, resp) = ui
                                .allocate_exact_size(vec2(POPOVER_W - 36.0, 44.0), Sense::click());
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            let painter = ui.painter();
                            let radius = egui::CornerRadius::same(12);
                            painter.rect_filled(rect, radius, p.fg);
                            if !reduce {
                                // Preenchimento que avança em 3 s (sobre o botão branco).
                                let fill = Rect::from_min_size(
                                    rect.min,
                                    vec2(rect.width() * frac.clamp(0.0, 1.0), rect.height()),
                                );
                                painter.rect_filled(fill, radius, p.black.gamma_multiply(0.14));
                            }
                            let text_g = painter.layout_no_wrap(
                                label.to_owned(),
                                theme::font(ui, 14.0, FontWeight::Semibold),
                                p.black,
                            );
                            let total_w = text_g.size().x + 10.0 + 22.0;
                            let x0 = rect.center().x - total_w * 0.5;
                            painter.galley(
                                pos2(x0, rect.center().y - text_g.size().y * 0.5),
                                text_g,
                                p.black,
                            );
                            let circle = Rect::from_center_size(
                                pos2(x0 + total_w - 11.0, rect.center().y),
                                vec2(22.0, 22.0),
                            );
                            painter.circle_filled(circle.center(), 11.0, p.black);
                            painter.text(
                                circle.center(),
                                egui::Align2::CENTER_CENTER,
                                count.to_string(),
                                theme::num_font(ui, 12.0, FontWeight::Medium),
                                p.fg,
                            );
                            if resp.clicked() {
                                go_now = true;
                            }
                        } else {
                            let open = theme::button(
                                ui,
                                tr("Abrir Destinos"),
                                theme::BtnOpts::new(theme::Btn::Secondary)
                                    .height(44.0)
                                    .min_width(POPOVER_W - 36.0)
                                    .icon(Icon::Broadcast),
                            );
                            if open.clicked() {
                                open_destinations = true;
                            }
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.label(theme::text(
                                ui,
                                tr("Esc para cancelar"),
                                12.0,
                                FontWeight::Regular,
                                p.fg_3,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let link = ui.add(
                                        egui::Label::new(theme::text(
                                            ui,
                                            tr("Não perguntar de novo"),
                                            12.0,
                                            FontWeight::Regular,
                                            p.fg_2,
                                        ))
                                        .sense(Sense::click()),
                                    );
                                    if link.hovered() {
                                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                    }
                                    if link.clicked() {
                                        skip_forever = true;
                                    }
                                },
                            );
                        });
                    });
            });
        });

    if has_targets && !reduce {
        ctx.request_repaint();
    } else if has_targets {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }

    let popover_rect = area.response.rect;
    let esc = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
    let clicked_outside = ctx.input(|i| i.pointer.primary_pressed())
        && ctx
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| !popover_rect.contains(pos) && !anchor.contains(pos));

    if open_destinations {
        app.preflight.cancel();
        app.active_tab = NavTab::Destinations;
    } else if skip_forever {
        app.settings.ui_appearance.skip_preflight = true;
        app.persist_appearance();
        app.preflight.cancel();
        app.toggle_live();
    } else if go_now {
        app.preflight.cancel();
        app.toggle_live();
    } else if esc || clicked_outside {
        app.preflight.cancel();
    }
}

//! Paleta de comandos (`Ctrl+K`): acesso por teclado a cenas, fontes, abas e ações ao vivo.
//!
//! - Busca *fuzzy* insensível a maiúsculas e acentos ("transicao" encontra "Transição").
//! - `↑`/`↓` navegam, `Enter` executa, `Esc` (ou clique fora) fecha.
//! - Os comandos são reconstruídos a cada abertura a partir do estado vivo do estúdio, então
//!   rótulos como tr("Entrar ao vivo") / tr("Encerrar live") sempre refletem a situação atual.

use crate::native_ui::i18n::tr;
use crate::native_ui::icons::{paint_icon, Icon};
use crate::native_ui::panels::projectors::ProjectorKind;
use crate::native_ui::theme;
use crate::native_ui::NavTab;
use crate::protocol::{SourceKind, SourceType};
use egui::{Color32, Context, Key, Sense, Vec2};
use egui_prismglass::{FontWeight, GlassElevation, PrismContextExt};

/// Ação executável a partir da paleta.
#[derive(Debug, Clone, PartialEq)]
pub enum PaletteAction {
    GoTab(NavTab),
    SelectScene(String),
    AddCapture(SourceKind),
    AddSource(SourceType),
    ToggleLive,
    ToggleRecording,
    SaveReplay,
    ToggleStudioMode,
    ToggleDualOutput,
    TogglePrivacy,
    Transition,
    TogglePolarity,
    Undo,
    Redo,
    OpenProjector(ProjectorKind),
    OpenStats,
    OpenAudioAdvanced,
    SwitchProfile,
    SwitchCollection,
    OpenAutoconfig,
    OpenLogViewer,
    OpenObsImport,
}

/// Uma entrada da paleta.
#[derive(Debug, Clone)]
pub struct PaletteCommand {
    pub title: String,
    pub group: &'static str,
    pub icon: Icon,
    pub shortcut: Option<String>,
    pub action: PaletteAction,
}

/// Estado da paleta de comandos.
#[derive(Debug, Default)]
pub struct CommandPalette {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    commands: Vec<PaletteCommand>,
    focus_requested: bool,
}

/// Normaliza para busca: minúsculas e sem diacríticos do português.
pub fn normalize(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            other => other,
        })
        .collect()
}

/// Pontuação *fuzzy*: `None` quando não casa. Quanto maior, melhor.
///
/// Prefixo > início de palavra > substring > subsequência (com bônus para letras seguidas).
pub fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let q = normalize(query.trim());
    if q.is_empty() {
        return Some(0);
    }
    let t = normalize(text);
    if t.starts_with(&q) {
        return Some(1000 - t.len() as i32);
    }
    if let Some(pos) = t.find(&q) {
        let word_start = pos == 0 || !t.as_bytes()[pos - 1].is_ascii_alphanumeric();
        return Some(if word_start { 800 } else { 600 } - pos as i32);
    }
    // Subsequência
    let mut score = 0i32;
    let mut last: Option<usize> = None;
    let tc: Vec<char> = t.chars().collect();
    let mut ti = 0usize;
    for qc in q.chars() {
        if qc == ' ' {
            continue;
        }
        let mut found = false;
        while ti < tc.len() {
            if tc[ti] == qc {
                score += if last.is_some_and(|l| l + 1 == ti) {
                    12
                } else {
                    4
                };
                last = Some(ti);
                ti += 1;
                found = true;
                break;
            }
            ti += 1;
        }
        if !found {
            return None;
        }
    }
    Some(score - tc.len() as i32 / 4)
}

impl CommandPalette {
    /// Abre a paleta com a lista de comandos atual.
    pub fn open_with(&mut self, commands: Vec<PaletteCommand>) {
        self.commands = commands;
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.focus_requested = false;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.query.clear();
    }

    /// Comandos filtrados e ordenados pela consulta atual.
    pub fn filtered(&self) -> Vec<PaletteCommand> {
        let mut scored: Vec<(i32, usize, &PaletteCommand)> = self
            .commands
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                let hay = format!("{} {}", c.title, c.group);
                fuzzy_score(&self.query, &c.title)
                    .or_else(|| fuzzy_score(&self.query, &hay).map(|s| s - 50))
                    .map(|s| (s, i, c))
            })
            .collect();
        if !self.query.trim().is_empty() {
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        }
        scored.into_iter().map(|(_, _, c)| c.clone()).collect()
    }

    /// Desenha a paleta e devolve a ação escolhida (se houver).
    pub fn show(&mut self, ctx: &Context) -> Option<PaletteAction> {
        // Fade de entrada/saída: precisa rodar mesmo com a paleta fechada para animar o fechamento.
        let fade = crate::native_ui::motion::fade_scale_in(
            ctx,
            egui::Id::NULL.with("palette_fade"),
            self.open,
        );
        if !self.open {
            return None;
        }
        let prism = ctx.prism_theme();
        let screen = ctx.content_rect();
        let mut chosen: Option<PaletteAction> = None;
        let mut close = false;

        // Scrim
        egui::Area::new(egui::Id::unique("palette_scrim"))
            .fixed_pos(screen.min)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                let (_, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter().rect_filled(
                    screen,
                    0.0,
                    Color32::from_black_alpha((110.0 * fade) as u8),
                );
                if resp.clicked() {
                    close = true;
                }
            });

        // Teclado (antes do campo de texto consumir as setas)
        let (up, down, enter, esc) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, Key::ArrowUp),
                i.consume_key(egui::Modifiers::NONE, Key::ArrowDown),
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::Escape),
            )
        });
        if esc {
            close = true;
        }

        let width = (screen.width() * 0.5).clamp(420.0, 620.0);
        let top = screen.top() + screen.height() * 0.16;
        egui::Area::new(egui::Id::unique("palette_panel"))
            .order(egui::Order::Foreground)
            // Desliza ~10 px para o lugar enquanto aparece (sem escala, para manter o texto nítido).
            .fixed_pos(egui::pos2(
                screen.center().x - width * 0.5,
                top + (1.0 - fade) * 10.0,
            ))
            .show(ctx, |ui| {
                ui.set_opacity(fade);
                ui.set_width(width);
                let bg = ui.painter().add(egui::Shape::Noop);
                let inner = egui::Frame::NONE
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(width - 20.0);
                        ui.horizontal(|ui| {
                            theme::icon(ui, Icon::Search, 16.0, prism.palette.text_muted);
                            let edit = egui::TextEdit::singleline(&mut self.query)
                                .frame(egui::Frame::NONE)
                                .font(theme::font(ui, 15.0, FontWeight::Regular))
                                .hint_text(tr("Buscar comandos, cenas e abas…"))
                                .desired_width(ui.available_width() - 40.0);
                            let resp = ui.add(edit);
                            if !self.focus_requested {
                                resp.request_focus();
                                self.focus_requested = true;
                            }
                            if resp.changed() {
                                self.selected = 0;
                            }
                            theme::kbd(ui, "Esc");
                        });
                        ui.add_space(6.0);
                        theme::hairline(ui, &prism);
                        ui.add_space(6.0);

                        let results = self.filtered();
                        if results.is_empty() {
                            theme::empty_state(
                                ui,
                                Icon::Search,
                                tr("Nada encontrado"),
                                tr("Tente outro termo — ex.: \"cena\", \"gravar\", \"ajustes\"."),
                            );
                            return;
                        }
                        let n = results.len();
                        if down {
                            self.selected = (self.selected + 1) % n;
                        }
                        if up {
                            self.selected = (self.selected + n - 1) % n;
                        }
                        self.selected = self.selected.min(n - 1);
                        if enter {
                            chosen = Some(results[self.selected].action.clone());
                        }

                        egui::ScrollArea::vertical()
                            .max_height(360.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 2.0;
                                let mut last_group = "";
                                for (idx, cmd) in results.iter().enumerate() {
                                    if cmd.group != last_group && self.query.trim().is_empty() {
                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            ui.add_space(8.0);
                                            theme::section_heading(ui, cmd.group, &prism);
                                        });
                                        last_group = cmd.group;
                                    }
                                    let selected = idx == self.selected;
                                    let resp = theme::list_row(
                                        ui,
                                        selected,
                                        34.0,
                                        Some(prism.palette.accent),
                                        |ui| {
                                            let (r, _) = ui.allocate_exact_size(
                                                Vec2::splat(16.0),
                                                Sense::hover(),
                                            );
                                            paint_icon(
                                                ui.painter(),
                                                r,
                                                cmd.icon,
                                                if selected {
                                                    prism.palette.accent
                                                } else {
                                                    prism.palette.text_secondary
                                                },
                                            );
                                            ui.label(theme::text(
                                                ui,
                                                &cmd.title,
                                                13.0,
                                                FontWeight::Medium,
                                                prism.palette.text_primary,
                                            ));
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if let Some(sc) = &cmd.shortcut {
                                                        theme::kbd(ui, sc);
                                                    }
                                                    if !self.query.trim().is_empty() {
                                                        ui.label(theme::text(
                                                            ui,
                                                            cmd.group,
                                                            11.0,
                                                            FontWeight::Regular,
                                                            prism.palette.text_muted,
                                                        ));
                                                    }
                                                },
                                            );
                                        },
                                    );
                                    if resp.hovered()
                                        && ui.input(|i| i.pointer.delta() != Vec2::ZERO)
                                    {
                                        self.selected = idx;
                                    }
                                    if resp.clicked() {
                                        chosen = Some(cmd.action.clone());
                                    }
                                    if selected && (up || down) {
                                        resp.scroll_to_me(None);
                                    }
                                }
                            });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let m = prism.palette.text_muted;
                            theme::kbd(ui, "↑↓");
                            ui.label(theme::text(ui, tr("navegar"), 11.0, FontWeight::Regular, m));
                            theme::kbd(ui, "Enter");
                            ui.label(theme::text(
                                ui,
                                tr("executar"),
                                11.0,
                                FontWeight::Regular,
                                m,
                            ));
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(theme::num_text(
                                        ui,
                                        format!("{n} {}", tr("comandos")),
                                        11.0,
                                        FontWeight::Regular,
                                        m,
                                    ));
                                },
                            );
                        });
                    });
                let rect = inner.response.rect;
                let tokens = prism
                    .surface(GlassElevation::Floating)
                    .with_corner_radius(14.0);
                ui.painter().set(
                    bg,
                    egui::Shape::Vec(theme::glass_shapes_ui(ui, rect, &tokens, false, fade)),
                );
            });

        if chosen.is_some() || close {
            self.close();
        }
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(title: &str, group: &'static str) -> PaletteCommand {
        PaletteCommand {
            title: title.into(),
            group,
            icon: Icon::Plus,
            shortcut: None,
            action: PaletteAction::Undo,
        }
    }

    #[test]
    fn normalize_strips_portuguese_accents() {
        assert_eq!(normalize("Transição Câmera"), "transicao camera");
    }

    #[test]
    fn fuzzy_ranks_prefix_over_substring_over_subsequence() {
        let prefix = fuzzy_score("gra", "Gravar").unwrap();
        let sub = fuzzy_score("var", "Gravar").unwrap();
        let seq = fuzzy_score("grv", "Gravar").unwrap();
        assert!(prefix > sub && sub > seq, "{prefix} {sub} {seq}");
        assert!(fuzzy_score("xyz", "Gravar").is_none());
        assert_eq!(fuzzy_score("  ", "Gravar"), Some(0));
    }

    #[test]
    fn filtered_is_accent_insensitive_and_sorted() {
        let mut p = CommandPalette::default();
        p.open_with(vec![
            cmd("Abrir Ajustes", "Navegação"),
            cmd("Transição para o programa", "Ao vivo"),
            cmd("Cena: Começando", "Cenas"),
        ]);
        p.query = "transicao".into();
        let f = p.filtered();
        assert_eq!(f[0].title, "Transição para o programa");
        p.query = "comec".into();
        assert_eq!(p.filtered()[0].title, "Cena: Começando");
        p.query.clear();
        assert_eq!(p.filtered().len(), 3);
    }
}

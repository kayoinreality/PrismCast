//! Paleta de comandos (`Ctrl+K`): acesso por teclado a cenas, fontes, abas e ações ao vivo.
//!
//! - Busca *fuzzy* insensível a maiúsculas e acentos ("transicao" encontra "Transição").
//! - `↑`/`↓` navegam, `Enter` executa, `Esc` (ou clique fora) fecha.
//! - Layout da fase 3 (SPEC §3.6): largura 640, campo de 56 px, resultados agrupados por categoria
//!   (rótulo `fg_3` 11), linhas de 38 px com o trecho buscado em `fg` 600 e atalho em kbd.
//! - Os comandos são reconstruídos a cada abertura a partir do estado vivo do estúdio, então
//!   rótulos como tr("Entrar ao vivo") / tr("Encerrar live") sempre refletem a situação atual.

use crate::native_ui::i18n::tr;
use crate::native_ui::icons::{paint_icon, Icon};
use crate::native_ui::panels::projectors::ProjectorKind;
use crate::native_ui::theme;
use crate::native_ui::NavTab;
use crate::protocol::{SourceKind, SourceType};
use egui::text::{LayoutJob, TextFormat};
use egui::{pos2, Color32, Context, CornerRadius, Key, Margin, Rect, Sense, Vec2};
use egui_prismglass::{FontWeight, PrismContextExt};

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

/// Chave de comparação de um caractere: minúscula e sem acento (um caractere → um caractere).
fn fold_char(c: char) -> char {
    let l = c.to_lowercase().next().unwrap_or(c);
    match l {
        'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'ç' => 'c',
        other => other,
    }
}

/// Intervalo (em caracteres) do título que casa com a busca como trecho contíguo.
fn match_range(query: &str, title: &str) -> Option<(usize, usize)> {
    let q: Vec<char> = query.trim().chars().map(fold_char).collect();
    if q.is_empty() {
        return None;
    }
    let t: Vec<char> = title.chars().map(fold_char).collect();
    if q.len() > t.len() {
        return None;
    }
    (0..=t.len() - q.len())
        .find(|&i| t[i..i + q.len()] == q[..])
        .map(|i| (i, i + q.len()))
}

/// Partes do atalho (`"Ctrl Shift L"`) para desenhar uma kbd por tecla.
fn shortcut_keys(sc: &str) -> impl Iterator<Item = &str> {
    sc.split_whitespace()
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

    /// Comandos filtrados e ordenados pela consulta atual. Com consulta, os resultados ficam
    /// agrupados pela categoria do melhor resultado de cada uma (a ordem interna é por pontuação).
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
        if self.query.trim().is_empty() {
            return scored.into_iter().map(|(_, _, c)| c.clone()).collect();
        }
        scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        // Ordem dos grupos = primeira aparição na lista ordenada por pontuação.
        let mut group_order: Vec<&str> = Vec::new();
        for (_, _, c) in &scored {
            if !group_order.contains(&c.group) {
                group_order.push(c.group);
            }
        }
        let mut out: Vec<PaletteCommand> = Vec::with_capacity(scored.len());
        for g in group_order {
            out.extend(
                scored
                    .iter()
                    .filter(|(_, _, c)| c.group == g)
                    .map(|(_, _, c)| (*c).clone()),
            );
        }
        out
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
        let p = theme::palette(ctx);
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

        // Largura 640 (SPEC §3.6), sem passar de 92% da janela.
        let width = 640.0_f32.min(screen.width() * 0.92);
        let top = screen.top() + screen.height() * 0.12;
        let list_max_h = (screen.bottom() - top - 56.0 - 44.0 - 24.0).clamp(160.0, 360.0);
        egui::Area::new(egui::Id::unique("palette_panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(screen.center().x - width * 0.5, top))
            .show(ctx, |ui| {
                ui.set_width(width);
                theme::glass_frame_show(ui, theme::GlassKind::Popup, Margin::ZERO, |ui| {
                    ui.set_width(width);
                    // Campo de 56 px: lupa fg_3, texto 16 px e "Esc" à direita.
                    ui.allocate_ui_with_layout(
                        vec2_(width, 56.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add_space(18.0);
                            theme::icon(ui, Icon::Search, 16.0, p.fg_3);
                            ui.add_space(12.0);
                            let edit = egui::TextEdit::singleline(&mut self.query)
                                .frame(egui::Frame::NONE)
                                .font(theme::font(ui, 16.0, FontWeight::Regular))
                                .text_color(p.fg)
                                .hint_text(
                                    egui::RichText::new(tr("Buscar comandos, cenas e abas…"))
                                        .color(p.fg_3),
                                )
                                .desired_width(width - 18.0 - 16.0 - 12.0 - 18.0 - 44.0);
                            let resp = ui.add(edit);
                            if !self.focus_requested {
                                resp.request_focus();
                                self.focus_requested = true;
                            }
                            if resp.changed() {
                                self.selected = 0;
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.add_space(18.0);
                                    theme::kbd(ui, "Esc");
                                },
                            );
                        },
                    );
                    theme::hairline(ui, &prism);

                    let results = self.filtered();
                    if results.is_empty() {
                        ui.add_space(12.0);
                        theme::empty_state(
                            ui,
                            Icon::Search,
                            tr("Nada encontrado"),
                            tr("Tente outro termo — ex.: \"cena\", \"gravar\", \"ajustes\"."),
                        );
                        ui.add_space(12.0);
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

                    egui::Frame::NONE
                        .inner_margin(Margin::same(8))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .max_height(list_max_h)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    ui.set_width(width - 16.0);
                                    let mut last_group = "";
                                    for (idx, cmd) in results.iter().enumerate() {
                                        if cmd.group != last_group {
                                            if !last_group.is_empty() {
                                                ui.add_space(4.0);
                                            }
                                            ui.add_space(2.0);
                                            ui.horizontal(|ui| {
                                                ui.add_space(10.0);
                                                ui.label(theme::text(
                                                    ui,
                                                    cmd.group,
                                                    11.0,
                                                    FontWeight::Medium,
                                                    p.fg_3,
                                                ));
                                            });
                                            ui.add_space(2.0);
                                            last_group = cmd.group;
                                        }
                                        let selected = idx == self.selected;
                                        let row = palette_row(ui, cmd, &self.query, selected, &p);
                                        if row.hovered()
                                            && ui.input(|i| i.pointer.delta() != Vec2::ZERO)
                                        {
                                            self.selected = idx;
                                        }
                                        if row.clicked() {
                                            chosen = Some(cmd.action.clone());
                                        }
                                        if selected && (up || down) {
                                            row.scroll_to_me(None);
                                        }
                                    }
                                });
                        });

                    // Rodapé: teclas com texto fg_3 11.5.
                    theme::hairline(ui, &prism);
                    ui.allocate_ui_with_layout(
                        vec2_(width, 38.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add_space(18.0);
                            ui.spacing_mut().item_spacing.x = 6.0;
                            footer_hint(ui, "↑↓", tr("navegar"), &p);
                            footer_dot(ui, &p);
                            footer_hint(ui, "↵", tr("executar"), &p);
                            footer_dot(ui, &p);
                            footer_hint(ui, "Tab", tr("mais opções"), &p);
                        },
                    );
                });
            });

        if chosen.is_some() || close {
            self.close();
        }
        chosen
    }
}

/// `Vec2` com largura e altura, para a tela de `allocate_ui_with_layout`.
fn vec2_(w: f32, h: f32) -> Vec2 {
    Vec2::new(w, h)
}

/// Uma kbd seguida de um rótulo em fg_3 11.5 (rodapé da paleta).
fn footer_hint(ui: &mut egui::Ui, key: &str, label: &str, p: &theme::Palette) {
    theme::kbd(ui, key);
    ui.label(theme::text(ui, label, 11.5, FontWeight::Regular, p.fg_3));
}

fn footer_dot(ui: &mut egui::Ui, p: &theme::Palette) {
    ui.label(theme::text(ui, "·", 11.5, FontWeight::Regular, p.fg_4));
}

/// Linha de resultado: 38 px, raio 9, ativa em `ink_3`. Ícone 16, título com o trecho buscado em
/// `fg` 600 e o resto em `fg_2`; atalho como kbd à direita.
fn palette_row(
    ui: &mut egui::Ui,
    cmd: &PaletteCommand,
    query: &str,
    selected: bool,
    p: &theme::Palette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2_(ui.available_width(), 38.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let radius = CornerRadius::same(9);
        if selected {
            ui.painter().rect_filled(rect, radius, p.ink_3);
        }
        let ir = Rect::from_center_size(
            pos2(rect.left() + 10.0 + 8.0, rect.center().y),
            Vec2::splat(16.0),
        );
        paint_icon(
            ui.painter(),
            ir,
            cmd.icon,
            if selected { p.fg } else { p.fg_3 },
        );

        // Título com o trecho buscado em destaque.
        let base = theme::font(ui, 13.0, FontWeight::Regular);
        let strong = theme::font(ui, 13.0, FontWeight::Semibold);
        let mut job = LayoutJob::default();
        let chars: Vec<char> = cmd.title.chars().collect();
        let range = match_range(query, &cmd.title);
        let (a, b) = range.unwrap_or((chars.len(), chars.len()));
        let push = |job: &mut LayoutJob, text: String, strong_part: bool| {
            if text.is_empty() {
                return;
            }
            job.append(
                &text,
                0.0,
                TextFormat {
                    font_id: if strong_part {
                        strong.clone()
                    } else {
                        base.clone()
                    },
                    color: if strong_part { p.fg } else { p.fg_2 },
                    ..Default::default()
                },
            );
        };
        push(&mut job, chars[..a].iter().collect(), false);
        push(&mut job, chars[a..b].iter().collect(), true);
        push(&mut job, chars[b..].iter().collect(), false);
        let galley = ui.painter().layout_job(job);
        let text_x = rect.left() + 10.0 + 16.0 + 12.0;
        let galley_pos = pos2(text_x, rect.center().y - galley.size().y * 0.5);
        ui.painter().galley(galley_pos, galley, p.fg_2);

        // Atalho à direita, como teclas.
        if let Some(sc) = &cmd.shortcut {
            let mut x = rect.right() - 10.0;
            let keys: Vec<&str> = shortcut_keys(sc).collect();
            for key in keys.iter().rev() {
                let g = ui.painter().layout_no_wrap(
                    (*key).to_owned(),
                    theme::num_font(ui, 10.5, FontWeight::Medium),
                    p.fg_2,
                );
                let w = (g.size().x + 10.0).max(18.0);
                let kr = Rect::from_min_size(pos2(x - w, rect.center().y - 9.0), vec2_(w, 18.0));
                ui.painter().rect_filled(kr, 5.0, p.ink_1);
                ui.painter().rect_stroke(
                    kr,
                    5.0,
                    egui::Stroke::new(1.0, p.line_2),
                    egui::StrokeKind::Inside,
                );
                ui.painter().galley(kr.center() - g.size() * 0.5, g, p.fg_2);
                x -= w + 4.0;
            }
        }
    }
    resp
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

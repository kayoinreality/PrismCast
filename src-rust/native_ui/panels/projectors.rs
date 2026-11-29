//! Projetores (tela cheia de Programa, Prévia ou Vertical), Multiview e janela de Estatísticas.
//!
//! Cada projetor é uma janela própria do sistema (`show_viewport_immediate`), desenhada a partir
//! das mesmas texturas de prévia que o palco usa — nenhuma textura extra é criada por quadro.
//! O estado dos projetores vive só na sessão (não é persistido).
//!
//! Limitações conhecidas: o motor só publica quadros do programa, da prévia (Modo Estúdio) e do
//! vertical. Miniaturas e projetores de cenas que não estão no ar ficam como blocos com o nome,
//! sem imagem ao vivo.

use super::*;
use egui::{Rect, TextureHandle, ViewportBuilder, ViewportId};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Quantidade máxima de miniaturas no Multiview (o resto das cenas fica de fora da grade).
pub(crate) const MULTIVIEW_MAX_TILES: usize = 8;
/// Colunas da grade de miniaturas.
const MULTIVIEW_COLS: usize = 4;

/// Fonte exibida por um projetor de fonte única.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectorSource {
    Program,
    Preview,
    Vertical,
}

/// Tipo de janela de projeção.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectorKind {
    Source(ProjectorSource),
    Multiview,
}

/// Estado de uma janela de projeção aberta (somente nesta sessão).
#[derive(Debug, Clone)]
pub struct ProjectorState {
    id: u64,
    pub kind: ProjectorKind,
    /// Índice do monitor pedido na abertura (`None` = monitor padrão do sistema).
    pub monitor: Option<usize>,
    pub fullscreen: bool,
    pub always_on_top: bool,
    pub hide_cursor: bool,
    /// Última visibilidade de cursor enviada ao sistema (para só enviar mudanças).
    cursor_visible: bool,
    /// Marcado quando o usuário fecha a janela; o estado é removido no fim do quadro.
    closed: bool,
}

static NEXT_PROJECTOR_ID: AtomicU64 = AtomicU64::new(1);

impl ProjectorState {
    fn new(kind: ProjectorKind, monitor: Option<usize>) -> Self {
        Self {
            id: NEXT_PROJECTOR_ID.fetch_add(1, Ordering::Relaxed),
            kind,
            monitor,
            fullscreen: monitor.is_some(),
            always_on_top: false,
            hide_cursor: false,
            cursor_visible: true,
            closed: false,
        }
    }

    fn viewport_id(&self) -> ViewportId {
        ViewportId::from_hash_of(("prismcast-projector", self.id))
    }

    fn builder(&self) -> ViewportBuilder {
        let size = match self.kind {
            ProjectorKind::Multiview => [1280.0, 720.0],
            ProjectorKind::Source(_) => [960.0, 540.0],
        };
        let mut b = ViewportBuilder::default()
            .with_title(format!("PrismCast · {}", kind_title(self.kind)))
            .with_inner_size(size)
            .with_min_inner_size([320.0, 180.0])
            .with_fullscreen(self.fullscreen)
            .with_decorations(!self.fullscreen);
        if self.always_on_top {
            b = b.with_always_on_top();
        }
        if let Some(m) = self.monitor {
            b = b.with_monitor(m);
        }
        b
    }
}

fn kind_title(kind: ProjectorKind) -> &'static str {
    match kind {
        ProjectorKind::Source(ProjectorSource::Program) => tr("Projetor do Programa"),
        ProjectorKind::Source(ProjectorSource::Preview) => tr("Projetor da Prévia"),
        ProjectorKind::Source(ProjectorSource::Vertical) => tr("Projetor Vertical"),
        ProjectorKind::Multiview => tr("Multiview"),
    }
}

// ------------------------------------------------------------------ Abertura e entradas

impl PrismCastNativeApp {
    /// Abre um projetor. `monitor` = `Some(i)` abre em tela cheia no monitor `i` (ordem do sistema).
    pub(crate) fn open_projector(&mut self, kind: ProjectorKind, monitor: Option<usize>) {
        if kind == ProjectorKind::Multiview && self.projectors.iter().any(|p| p.kind == kind) {
            self.notify(tr("Multiview já está aberto"), false);
            return;
        }
        self.projectors.push(ProjectorState::new(kind, monitor));
    }

    /// Ação "Abrir projetor" do menu do palco: a origem depende de qual palco foi clicado.
    pub(crate) fn open_projector_for_stage(&mut self, stage_id: &str) {
        self.open_projector(ProjectorKind::Source(source_for_stage(stage_id)), None);
    }
}

/// Origem do palco pelo identificador usado em `show_stage_viewport` (`stage_preview`, `stage_v`…).
pub(crate) fn source_for_stage(stage_id: &str) -> ProjectorSource {
    if stage_id.contains("preview") {
        ProjectorSource::Preview
    } else if stage_id.contains("_v") {
        ProjectorSource::Vertical
    } else {
        ProjectorSource::Program
    }
}

/// Menu "Projetores" da barra superior.
pub(crate) fn show_projector_menu(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let entries = [
        (
            ProjectorKind::Source(ProjectorSource::Program),
            tr("Projetor do Programa"),
        ),
        (
            ProjectorKind::Source(ProjectorSource::Preview),
            tr("Projetor da Prévia"),
        ),
        (
            ProjectorKind::Source(ProjectorSource::Vertical),
            tr("Projetor Vertical"),
        ),
    ];
    for (kind, label) in entries {
        ui.menu_button(label, |ui| {
            if ui.button(tr("Janela")).clicked() {
                app.open_projector(kind, None);
                ui.close();
            }
            ui.separator();
            // egui 0.37 não enumera monitores: o índice segue a ordem do sistema.
            for m in 1..=3usize {
                let label = format!("{} {m}", tr("Tela cheia · monitor"));
                if ui.button(label).clicked() {
                    app.open_projector(kind, Some(m - 1));
                    ui.close();
                }
            }
        });
    }
    if ui.button(tr("Multiview")).clicked() {
        app.open_projector(ProjectorKind::Multiview, None);
        ui.close();
    }
    ui.separator();
    if ui.button(tr("Estatísticas")).clicked() {
        app.stats_open = true;
        ui.close();
    }
}

/// Entradas da paleta de comandos (Ctrl+K) para projetores e estatísticas.
pub(crate) fn palette_entries() -> [(ProjectorKind, &'static str); 4] {
    [
        (
            ProjectorKind::Source(ProjectorSource::Program),
            tr("Projetor do Programa"),
        ),
        (
            ProjectorKind::Source(ProjectorSource::Preview),
            tr("Projetor da Prévia"),
        ),
        (
            ProjectorKind::Source(ProjectorSource::Vertical),
            tr("Projetor Vertical"),
        ),
        (ProjectorKind::Multiview, tr("Multiview")),
    ]
}

// ------------------------------------------------------------------ Quadro

pub(crate) fn show_projectors(app: &mut PrismCastNativeApp, ctx: &egui::Context) {
    if app.stats_open {
        show_stats_window(app, ctx);
    }
    if app.projectors.is_empty() {
        return;
    }
    // Tira a lista do app para que cada janela possa usar `app` sem empréstimo duplicado.
    let mut list = std::mem::take(&mut app.projectors);
    for p in list.iter_mut() {
        let vp_id = p.viewport_id();
        let builder = p.builder();
        ctx.show_viewport_immediate(vp_id, builder, |ui, _class| {
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                p.closed = true;
                return;
            }
            paint_projector(ui, app, p);
        });
    }
    list.retain(|p| !p.closed);
    app.projectors = list;
}

fn paint_projector(ui: &mut Ui, app: &mut PrismCastNativeApp, p: &mut ProjectorState) {
    if p.fullscreen && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        p.closed = true;
        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        return;
    }
    // Cursor oculto só em tela cheia (na janela ele precisa ficar visível para mover e fechar).
    let want_visible = !(p.hide_cursor && p.fullscreen);
    if want_visible != p.cursor_visible {
        p.cursor_visible = want_visible;
        ui.ctx()
            .send_viewport_cmd(ViewportCommand::CursorVisible(want_visible));
    }

    egui::CentralPanel::default()
        .frame(Frame::NONE.fill(Color32::BLACK))
        .show(ui, |ui| {
            let area = ui.max_rect();
            match p.kind {
                ProjectorKind::Source(src) => paint_source(ui, app, src, area),
                ProjectorKind::Multiview => paint_multiview(ui, app, area),
            }
        });

    // Barra de opções: sempre visível em janela; em tela cheia, só com o ponteiro perto do topo.
    let near_top = ui
        .input(|i| i.pointer.latest_pos())
        .is_some_and(|pos| pos.y < 72.0);
    if !p.fullscreen || near_top {
        paint_toolbar(ui, p);
    }
}

fn paint_toolbar(ui: &mut Ui, p: &mut ProjectorState) {
    let ctx = ui.ctx().clone();
    egui::Area::new(ui.scope_id().with(("projector_toolbar", p.id)))
        .anchor(Align2::RIGHT_TOP, Vec2::new(-12.0, 12.0))
        .order(egui::Order::Foreground)
        .show(&ctx, |ui| {
            GlassPanel::new()
                .padding(Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let fs_label = if p.fullscreen {
                            tr("Janela")
                        } else {
                            tr("Tela cheia")
                        };
                        if theme::button(
                            ui,
                            fs_label,
                            BtnOpts::new(Btn::Secondary)
                                .icon(Icon::Monitor)
                                .small()
                                .selected(p.fullscreen),
                        )
                        .clicked()
                        {
                            p.fullscreen = !p.fullscreen;
                        }
                        if theme::button(
                            ui,
                            tr("Sempre no topo"),
                            BtnOpts::new(Btn::Secondary)
                                .small()
                                .selected(p.always_on_top),
                        )
                        .clicked()
                        {
                            p.always_on_top = !p.always_on_top;
                        }
                        if theme::button(
                            ui,
                            tr("Ocultar cursor"),
                            BtnOpts::new(Btn::Secondary).small().selected(p.hide_cursor),
                        )
                        .clicked()
                        {
                            p.hide_cursor = !p.hide_cursor;
                        }
                        if theme::button(ui, tr("Fechar"), BtnOpts::new(Btn::Ghost).small())
                            .clicked()
                        {
                            p.closed = true;
                            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                        }
                    });
                });
        });
}

// ------------------------------------------------------------------ Projetor de fonte única

fn paint_source(ui: &mut Ui, app: &PrismCastNativeApp, src: ProjectorSource, area: Rect) {
    let (tex, empty_msg) = match src {
        ProjectorSource::Program => (app.tex_program_h.clone(), tr("Sem sinal do programa ainda")),
        ProjectorSource::Vertical => {
            if app.settings.studio.dual_output_enabled {
                (app.tex_program_v.clone(), tr("Sem sinal vertical ainda"))
            } else {
                (
                    None,
                    tr("Ative a saída dupla 9:16 para projetar o vertical"),
                )
            }
        }
        ProjectorSource::Preview => {
            if app.settings.scenes.studio_mode {
                (
                    app.tex_studio_preview.clone(),
                    tr("Sem sinal da prévia ainda"),
                )
            } else {
                (None, tr("Ative o Modo Estúdio para projetar a prévia"))
            }
        }
    };
    match tex {
        Some(t) => paint_texture_fit(ui, &t, area),
        None => paint_placeholder(ui, area, empty_msg),
    }
}

fn paint_texture_fit(ui: &mut Ui, tex: &TextureHandle, area: Rect) {
    let [tw, th] = tex.size();
    let aspect = tw as f32 / th.max(1) as f32;
    let r = fit_rect(area, aspect);
    ui.painter().image(
        tex.id(),
        r,
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

fn paint_placeholder(ui: &mut Ui, area: Rect, msg: &str) {
    let prism = ui.ctx().prism_theme();
    ui.painter().text(
        area.center(),
        Align2::CENTER_CENTER,
        msg,
        egui::FontId::proportional(18.0),
        prism.palette.text_muted,
    );
}

// ------------------------------------------------------------------ Multiview

/// Retângulos do Multiview em coordenadas da tela (grade de miniaturas abaixo das duas vistas grandes).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MultiviewLayout {
    pub preview: Rect,
    pub program: Rect,
    pub tiles: Vec<Rect>,
}

/// Calcula a grade do Multiview: Prévia e Programa lado a lado, miniaturas 16:9 embaixo.
pub(crate) fn multiview_layout(area: Rect, tile_count: usize) -> MultiviewLayout {
    const PAD: f32 = 12.0;
    const GAP: f32 = 10.0;
    const AR: f32 = 16.0 / 9.0;

    let inner = area.shrink(PAD);
    let n = tile_count.min(MULTIVIEW_MAX_TILES);
    let rows = n.div_ceil(MULTIVIEW_COLS);
    let inner_h = inner.height().max(0.0);
    let bottom_h = if rows == 0 {
        0.0
    } else {
        ((inner_h - GAP) * 0.38).max(0.0)
    };
    let below_gap = if rows == 0 { 0.0 } else { GAP };
    let top_h = (inner_h - below_gap - bottom_h).max(0.0);

    let cell_w = ((inner.width() - GAP) / 2.0).max(0.0);
    let top_left = Rect::from_min_size(inner.min, Vec2::new(cell_w, top_h));
    let top_right = Rect::from_min_size(
        egui::pos2(inner.min.x + cell_w + GAP, inner.min.y),
        Vec2::new(cell_w, top_h),
    );

    let mut tiles = Vec::with_capacity(n);
    if rows > 0 {
        let tile_cell_w = ((inner.width() - GAP * (MULTIVIEW_COLS as f32 - 1.0))
            / MULTIVIEW_COLS as f32)
            .max(0.0);
        let row_h = ((bottom_h - GAP * (rows as f32 - 1.0)) / rows as f32).max(0.0);
        let bottom_top = inner.min.y + top_h + GAP;
        for i in 0..n {
            let r = i / MULTIVIEW_COLS;
            let c = i % MULTIVIEW_COLS;
            let x = inner.min.x + c as f32 * (tile_cell_w + GAP);
            let y = bottom_top + r as f32 * (row_h + GAP);
            let cell = Rect::from_min_size(egui::pos2(x, y), Vec2::new(tile_cell_w, row_h));
            tiles.push(fit_rect(cell, AR));
        }
    }

    MultiviewLayout {
        preview: fit_rect(top_left, AR),
        program: fit_rect(top_right, AR),
        tiles,
    }
}

fn paint_multiview(ui: &mut Ui, app: &mut PrismCastNativeApp, area: Rect) {
    let scenes: Vec<(String, String)> = app
        .settings
        .scenes
        .scenes
        .iter()
        .take(MULTIVIEW_MAX_TILES)
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect();
    let layout = multiview_layout(area, scenes.len());
    let active_id = app.settings.scenes.active_scene_id.clone();
    let studio = app.settings.scenes.studio_mode;
    let preview_id = app.settings.scenes.preview_scene_id.clone();
    let tex_program = app.tex_program_h.clone();
    let tex_preview = app.tex_studio_preview.clone();

    // Vistas grandes: Prévia (verde) à esquerda e Programa (vermelho) à direita.
    let preview_tex = if studio { tex_preview.clone() } else { None };
    paint_big_pane(
        ui,
        layout.preview,
        tr("PRÉVIA"),
        theme::METER_OK,
        preview_tex.as_ref(),
        if studio {
            tr("Sem sinal da prévia ainda")
        } else {
            tr("Modo Estúdio desligado")
        },
    );
    paint_big_pane(
        ui,
        layout.program,
        tr("PROGRAMA"),
        theme::TALLY,
        tex_program.as_ref(),
        tr("Sem sinal do programa ainda"),
    );

    // Miniaturas: clique seleciona a prévia (Modo Estúdio) ou troca o programa, como o dock de cenas.
    let mut clicked: Option<String> = None;
    for (i, (id, name)) in scenes.iter().enumerate() {
        let Some(&r) = layout.tiles.get(i) else {
            break;
        };
        let is_program = *id == active_id;
        let is_preview = studio && *id == preview_id && !is_program;
        let resp = ui.interact(r, ui.scope_id().with(("mv_tile", id)), egui::Sense::click());
        let tex = if is_program {
            tex_program.as_ref()
        } else if studio && *id == preview_id {
            tex_preview.as_ref()
        } else {
            None
        };
        let painter = ui.painter();
        painter.rect_filled(r, 4.0, Color32::from_gray(18));
        if let Some(t) = tex {
            painter.image(
                t.id(),
                r,
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        // Faixa com o nome da cena.
        let strip = Rect::from_min_max(egui::pos2(r.min.x, r.max.y - 22.0), r.max);
        painter.rect_filled(strip, 0.0, Color32::from_black_alpha(170));
        painter.text(
            egui::pos2(strip.min.x + 6.0, strip.center().y),
            Align2::LEFT_CENTER,
            truncate(name, 28),
            egui::FontId::proportional(12.0),
            Color32::WHITE,
        );
        if is_program {
            painter.rect_stroke(
                r,
                4.0,
                egui::Stroke::new(3.0, theme::TALLY),
                egui::StrokeKind::Inside,
            );
        } else if is_preview {
            painter.rect_stroke(
                r,
                4.0,
                egui::Stroke::new(3.0, theme::METER_OK),
                egui::StrokeKind::Inside,
            );
        }
        if resp.clicked() {
            clicked = Some(id.clone());
        }
    }
    if let Some(id) = clicked {
        app.select_scene(id);
    }
}

fn paint_big_pane(
    ui: &mut Ui,
    r: Rect,
    badge: &str,
    accent: Color32,
    tex: Option<&TextureHandle>,
    empty_msg: &str,
) {
    let painter = ui.painter().clone();
    painter.rect_filled(r, 6.0, Color32::from_gray(12));
    match tex {
        Some(t) => {
            let [tw, th] = t.size();
            let aspect = tw as f32 / th.max(1) as f32;
            let fitted = fit_rect(r, aspect);
            painter.image(
                t.id(),
                fitted,
                Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        None => {
            painter.text(
                r.center(),
                Align2::CENTER_CENTER,
                empty_msg,
                egui::FontId::proportional(15.0),
                Color32::from_gray(150),
            );
        }
    }
    // Etiqueta da vista (estilo do palco: cor de sinal + nome).
    let tag = Rect::from_min_size(r.min + Vec2::new(8.0, 8.0), Vec2::new(96.0, 20.0));
    painter.rect_filled(tag, 4.0, accent.gamma_multiply(0.85));
    painter.text(
        tag.center(),
        Align2::CENTER_CENTER,
        badge,
        egui::FontId::proportional(11.0),
        Color32::WHITE,
    );
    painter.rect_stroke(
        r,
        6.0,
        egui::Stroke::new(1.0, accent.gamma_multiply(0.6)),
        egui::StrokeKind::Inside,
    );
}

/// Corta um texto longo com reticências (sem quebrar caracteres UTF-8).
fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{head}…")
}

// ------------------------------------------------------------------ Estatísticas

fn show_stats_window(app: &mut PrismCastNativeApp, ctx: &egui::Context) {
    let mut open = app.stats_open;
    egui::Window::new(tr("Estatísticas"))
        .open(&mut open)
        .default_width(400.0)
        .resizable(true)
        .collapsible(false)
        .show(ctx, |ui| show_stats_body(app, ui));
    app.stats_open = open;
    if open {
        // Métricas de memória e disco mudam sem evento: atualiza ao menos uma vez por segundo.
        ctx.request_repaint_after(Duration::from_secs(1));
    }
}

fn show_stats_body(app: &PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let muted = prism.palette.text_muted;
    let secondary = prism.palette.text_secondary;
    let primary = prism.palette.text_primary;
    let t = &app.telemetry;

    let section = |ui: &mut Ui, title: &str| {
        ui.add_space(6.0);
        ui.label(theme::text(ui, title, 11.0, FontWeight::Semibold, muted));
        ui.add_space(2.0);
    };
    let row = |ui: &mut Ui, label: &str, value: String, color: Color32| {
        ui.label(theme::text(ui, label, 12.0, FontWeight::Regular, secondary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(theme::num_text(ui, value, 12.0, FontWeight::Medium, color));
        });
        ui.end_row();
    };

    section(ui, tr("DESEMPENHO"));
    egui::Grid::new("stats_perf")
        .num_columns(2)
        .spacing([18.0, 5.0])
        .min_col_width(200.0)
        .show(ui, |ui| {
            let fps_ok = t.target_fps == 0 || t.compositor_fps >= t.target_fps as f32 * 0.95;
            let target = if t.target_fps == 0 {
                "—".to_string()
            } else {
                t.target_fps.to_string()
            };
            row(
                ui,
                tr("FPS atual / alvo"),
                format!("{} / {target}", fmt_dec(t.compositor_fps as f64, 1)),
                if fps_ok {
                    theme::METER_OK
                } else {
                    theme::METER_WARN
                },
            );
            row(
                ui,
                tr("Tempo de render (p95)"),
                format_ms(t.render_ms_p95),
                primary,
            );
            row(
                ui,
                tr("Quadros perdidos (sessão)"),
                t.dropped_frames.to_string(),
                if t.dropped_frames > 0 {
                    theme::METER_WARN
                } else {
                    primary
                },
            );
            row(
                ui,
                tr("Memória do processo"),
                process_rss_bytes().map_or_else(|| "—".to_string(), format_bytes),
                primary,
            );
            let rec_dir = recording_folder(app);
            row(
                ui,
                tr("Espaço livre na gravação"),
                free_disk_bytes(&rec_dir).map_or_else(|| "—".to_string(), format_bytes),
                primary,
            );
        });

    section(ui, tr("DESTINOS"));
    if app.multistream.destinations.is_empty() {
        ui.label(theme::text(
            ui,
            tr("Nenhum destino ao vivo"),
            12.0,
            FontWeight::Regular,
            muted,
        ));
    } else {
        egui::Grid::new("stats_dest")
            .num_columns(3)
            .spacing([14.0, 5.0])
            .show(ui, |ui| {
                for d in &app.multistream.destinations {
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
                    let color = match level {
                        crate::native_ui::motion::HealthLevel::Good => theme::METER_OK,
                        crate::native_ui::motion::HealthLevel::Warning => theme::METER_WARN,
                        crate::native_ui::motion::HealthLevel::Critical => theme::METER_CLIP,
                    };
                    ui.horizontal(|ui| {
                        theme::status_dot(ui, color, false);
                        ui.label(theme::text(
                            ui,
                            truncate(&name, 18),
                            12.0,
                            FontWeight::Medium,
                            primary,
                        ));
                    });
                    ui.label(theme::text(
                        ui,
                        format!(
                            "{} · {} kbps · {}",
                            destination_state_label(&d.state),
                            d.bitrate_kbps,
                            format_bytes(d.bytes_sent)
                        ),
                        12.0,
                        FontWeight::Regular,
                        secondary,
                    ));
                    ui.label(theme::num_text(
                        ui,
                        format!("{} {}", tr("Conectado há"), theme::format_hms(d.uptime_sec)),
                        12.0,
                        FontWeight::Regular,
                        secondary,
                    ));
                    ui.end_row();
                }
            });
        ui.label(theme::text(
            ui,
            tr("Quadros perdidos por destino não são medidos nesta versão."),
            10.5,
            FontWeight::Regular,
            muted,
        ));
    }

    section(ui, tr("GRAVAÇÃO"));
    let rec = &app.recorder;
    let (rec_label, rec_color) = if rec.recording {
        if rec.paused {
            (tr("Pausada"), theme::METER_WARN)
        } else {
            (tr("Gravando"), theme::METER_OK)
        }
    } else {
        (tr("Parada"), muted)
    };
    egui::Grid::new("stats_rec")
        .num_columns(2)
        .spacing([18.0, 5.0])
        .min_col_width(200.0)
        .show(ui, |ui| {
            row(ui, tr("Estado"), rec_label.to_string(), rec_color);
            row(
                ui,
                tr("Tempo"),
                theme::format_hms(rec.recordingDurationSec),
                primary,
            );
            let size = rec
                .recordingPath
                .as_deref()
                .and_then(|p| std::fs::metadata(p).ok())
                .map_or_else(|| "—".to_string(), |m| format_bytes(m.len()));
            row(ui, tr("Tamanho do arquivo"), size, primary);
        });

    ui.add_space(8.0);
    ui.label(theme::text(
        ui,
        tr("CPU do processo não é medida nesta versão."),
        10.5,
        FontWeight::Regular,
        muted,
    ));
}

fn destination_state_label(state: &str) -> &'static str {
    match state {
        "live" => tr("No ar"),
        "connecting" => tr("Conectando"),
        "reconnecting" => tr("Reconectando"),
        "error" => tr("Erro"),
        _ => tr("Parado"),
    }
}

/// Pasta de gravação efetiva (mesma regra do gravador: configurada ou a pasta de vídeos padrão).
fn recording_folder(app: &PrismCastNativeApp) -> PathBuf {
    app.settings
        .recording_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::video_dir().map(|d| d.join("PrismCast")))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Espaço livre em bytes no volume de `dir` (sobe até achar uma pasta existente).
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[allow(clippy::unnecessary_cast)]
fn free_disk_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let mut probe = dir;
    while !probe.exists() {
        probe = probe.parent()?;
    }
    let c = std::ffi::CString::new(probe.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` preenche a struct apontada; `c` é uma string C válida e terminada em NUL.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: ponteiros válidos durante a chamada (ver acima).
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// Windows (e demais sistemas): sem API de espaço livre habilitada nesta build.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn free_disk_bytes(_dir: &Path) -> Option<u64> {
    None
}

/// Memória residente do processo (Linux, via `/proc`).
#[cfg(target_os = "linux")]
fn process_rss_bytes() -> Option<u64> {
    let s = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = s.lines().find(|l| l.starts_with("VmRSS:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb * 1024)
}

/// Demais sistemas: medição de memória não habilitada nesta build.
#[cfg(not(target_os = "linux"))]
fn process_rss_bytes() -> Option<u64> {
    None
}

// ------------------------------------------------------------------ Matemática e formatação (puras)

/// Maior tamanho com a proporção `aspect` (largura / altura) que cabe em `cw × ch`, sem cortar.
pub(crate) fn fit_size(cw: f32, ch: f32, aspect: f32) -> (f32, f32) {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        16.0 / 9.0
    };
    let cw = cw.max(0.0);
    let ch = ch.max(0.0);
    if cw <= 0.0 || ch <= 0.0 {
        return (0.0, 0.0);
    }
    if cw / ch > aspect {
        (ch * aspect, ch)
    } else {
        (cw, cw / aspect)
    }
}

/// Retângulo letterbox centralizado dentro de `container`.
pub(crate) fn fit_rect(container: Rect, aspect: f32) -> Rect {
    let (w, h) = fit_size(container.width(), container.height(), aspect);
    Rect::from_center_size(container.center(), Vec2::new(w, h))
}

/// Número com casas decimais e vírgula (padrão pt-BR).
pub(crate) fn fmt_dec(v: f64, decimals: usize) -> String {
    format!("{v:.decimals$}").replace('.', ",")
}

/// Tamanho legível em base 1024 (B, KB, MB, GB, TB), com vírgula decimal.
pub(crate) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut idx = 0;
    while v >= 1024.0 && idx < UNITS.len() - 1 {
        v /= 1024.0;
        idx += 1;
    }
    format!("{} {}", fmt_dec(v, 1), UNITS[idx])
}

/// Milissegundos com uma casa decimal ("—" quando zerado ou inválido).
pub(crate) fn format_ms(ms: f32) -> String {
    if ms.is_finite() && ms > 0.0 {
        format!("{} ms", fmt_dec(ms as f64, 1))
    } else {
        "—".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(egui::pos2(x, y), Vec2::new(w, h))
    }

    #[test]
    fn fit_size_letterboxes_without_cropping() {
        // Mais largo que a proporção: limita pela altura.
        let (w, h) = fit_size(1920.0, 1080.0, 16.0 / 9.0);
        assert!((w - 1920.0).abs() < 0.01 && (h - 1080.0).abs() < 0.01);
        // Mais alto: barras em cima e embaixo.
        let (w, h) = fit_size(1000.0, 1000.0, 16.0 / 9.0);
        assert!((w - 1000.0).abs() < 0.01 && (h - 562.5).abs() < 0.01);
        // Vertical 9:16 dentro de 16:9.
        let (w, h) = fit_size(1600.0, 900.0, 9.0 / 16.0);
        assert!((h - 900.0).abs() < 0.01 && (w - 506.25).abs() < 0.01);
    }

    #[test]
    fn fit_size_handles_degenerate_input() {
        assert_eq!(fit_size(0.0, 100.0, 1.0), (0.0, 0.0));
        assert_eq!(fit_size(100.0, -5.0, 1.0), (0.0, 0.0));
        let (w, h) = fit_size(160.0, 90.0, f32::NAN);
        assert!((w - 160.0).abs() < 0.01 && (h - 90.0).abs() < 0.01);
    }

    #[test]
    fn fit_rect_is_centered() {
        let rect = fit_rect(r(0.0, 0.0, 1000.0, 1000.0), 16.0 / 9.0);
        assert!((rect.center().x - 500.0).abs() < 0.01);
        assert!((rect.center().y - 500.0).abs() < 0.01);
    }

    #[test]
    fn multiview_without_tiles_gives_top_row_full_height() {
        let area = r(0.0, 0.0, 1200.0, 700.0);
        let l = multiview_layout(area, 0);
        assert!(l.tiles.is_empty());
        assert!(l.preview.height() > 300.0);
        assert!(l.program.height() > 300.0);
        assert!(area.contains_rect(l.preview) && area.contains_rect(l.program));
    }

    #[test]
    fn multiview_places_every_tile_inside_the_area() {
        let area = r(0.0, 0.0, 1280.0, 720.0);
        for n in 0..=10 {
            let l = multiview_layout(area, n);
            assert_eq!(l.tiles.len(), n.min(MULTIVIEW_MAX_TILES));
            for t in &l.tiles {
                assert!(
                    area.contains_rect(*t),
                    "miniatura fora da área com n={n}: {t:?}"
                );
            }
            // Vistas grandes não se sobrepõem às miniaturas.
            for t in &l.tiles {
                assert!(!l.preview.intersects(*t) && !l.program.intersects(*t));
            }
        }
    }

    #[test]
    fn multiview_eight_tiles_form_two_rows_of_four() {
        let l = multiview_layout(r(0.0, 0.0, 1280.0, 720.0), 8);
        let ys: std::collections::BTreeSet<i32> =
            l.tiles.iter().map(|t| t.min.y.round() as i32).collect();
        assert_eq!(ys.len(), 2);
        let row0 = l
            .tiles
            .iter()
            .filter(|t| t.min.y.round() as i32 == *ys.iter().next().unwrap())
            .count();
        assert_eq!(row0, 4);
    }

    #[test]
    fn format_bytes_uses_binary_units_and_comma() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1536), "1,5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5,0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3,0 GB");
    }

    #[test]
    fn format_ms_and_dec_use_comma() {
        assert_eq!(format_ms(0.0), "—");
        assert_eq!(format_ms(f32::NAN), "—");
        assert_eq!(format_ms(16.66), "16,7 ms");
        assert_eq!(fmt_dec(59.94, 1), "59,9");
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("Câmera frontal", 6), "Câmer…");
        assert_eq!(truncate("ok", 6), "ok");
    }

    #[test]
    fn stage_ids_map_to_the_right_source() {
        assert_eq!(source_for_stage("stage_preview"), ProjectorSource::Preview);
        assert_eq!(source_for_stage("stage_v"), ProjectorSource::Vertical);
        assert_eq!(source_for_stage("stage_h"), ProjectorSource::Program);
        assert_eq!(
            source_for_stage("stage_program_ro"),
            ProjectorSource::Program
        );
    }
}

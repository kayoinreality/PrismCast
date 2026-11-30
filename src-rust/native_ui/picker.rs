//! Modal "Adicionar fonte" (SPEC §3.6): 820×500 (até 92% da janela), centralizado sobre um scrim.
//!
//! - Categorias à esquerda; à direita, busca e grade de 3 colunas.
//! - Janela e Tela Inteira mostram miniaturas nativas ao vivo (`capture`), com resolução em mono.
//! - As demais categorias mostram cartões com ícone grande, mapeados para as ações de criação que
//!   já existiam no menu "Adicionar fonte" (`SourceType`, fontes de plugin).
//! - Selecionar um item mostra o contorno de 2 px; duplo clique adiciona. Esc ou clique fora fecha.

use crate::capture::{self, NativeSourceEntry};
use crate::native_ui::i18n::tr;
use crate::native_ui::icons::{paint_icon, Icon};
use crate::native_ui::theme::{self, Btn, BtnOpts, GlassKind};
use crate::protocol::{SourceKind, SourceType};
use egui::{
    pos2, vec2, Align2, Color32, ColorImage, Context, CornerRadius, FontId, Margin, Pos2, Rect,
    Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use egui_prismglass::{FontWeight, PrismContextExt, ThemeMode};
use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};

#[derive(Debug, Clone)]
pub enum PickerPurpose {
    AddNewSource,
    RebindItem { item_id: String },
}

#[derive(Debug, Clone)]
pub struct PickerSelection {
    pub purpose: PickerPurpose,
    pub source_id: String,
    pub source_name: String,
    pub kind: SourceKind,
}

/// Categoria da coluna da esquerda do modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddCategory {
    Window,
    Screen,
    Camera,
    Media,
    Image,
    Text,
    Widget,
    Scene,
    Ndi,
}

impl AddCategory {
    /// Ordem da coluna da esquerda (SPEC §3.6).
    pub const ALL: [AddCategory; 9] = [
        AddCategory::Window,
        AddCategory::Screen,
        AddCategory::Camera,
        AddCategory::Media,
        AddCategory::Image,
        AddCategory::Text,
        AddCategory::Widget,
        AddCategory::Scene,
        AddCategory::Ndi,
    ];

    fn title(self) -> String {
        match self {
            Self::Window => tr("Janela").to_string(),
            Self::Screen => tr("Tela inteira").to_string(),
            Self::Camera => tr("Câmera").to_string(),
            Self::Media => tr("Vídeo e mídia").to_string(),
            Self::Image => tr("Imagem").to_string(),
            Self::Text => tr("Texto").to_string(),
            Self::Widget => tr("Widget do kit").to_string(),
            Self::Scene => tr("Outra cena").to_string(),
            Self::Ndi => tr("NDI").to_string(),
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Window => Icon::Window,
            Self::Screen => Icon::Monitor,
            Self::Camera => Icon::Camera,
            Self::Media => Icon::Replay,
            Self::Image => Icon::Image,
            Self::Text => Icon::Text,
            Self::Widget => Icon::Widgets,
            Self::Scene => Icon::Layers,
            Self::Ndi => Icon::Network,
        }
    }

    /// Tipo de captura nativa da categoria, quando é Janela ou Tela.
    fn capture_kind(self) -> Option<SourceKind> {
        match self {
            Self::Window => Some(SourceKind::Window),
            Self::Screen => Some(SourceKind::Screen),
            _ => None,
        }
    }

    /// Nome curto da categoria para `PRISMCAST_DEBUG_OPEN=addsource:<nome>`.
    pub fn debug_key(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Screen => "screen",
            Self::Camera => "camera",
            Self::Media => "media",
            Self::Image => "image",
            Self::Text => "text",
            Self::Widget => "widget",
            Self::Scene => "scene",
            Self::Ndi => "ndi",
        }
    }

    fn from_capture(kind: SourceKind) -> Self {
        match kind {
            SourceKind::Window => Self::Window,
            SourceKind::Screen => Self::Screen,
        }
    }
}

/// Fonte de plugin oferecida na categoria "Widget do kit".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginChoice {
    pub plugin_id: String,
    pub kind: String,
    pub label: String,
}

/// Escolha de uma fonte que não é captura nativa (cria a fonte com o tipo indicado).
#[derive(Debug, Clone, PartialEq)]
pub enum SimpleChoice {
    Source(SourceType),
    Plugin(PluginChoice),
}

/// Resultado do modal: uma captura nativa escolhida ou uma fonte a criar.
#[derive(Debug, Clone)]
pub enum PickerOutcome {
    Capture(PickerSelection),
    Simple(SimpleChoice),
}

/// Cartão de uma categoria que não é captura nativa.
struct SimpleCard {
    choice: SimpleChoice,
    title: String,
    desc: String,
    icon: Icon,
}

/// Cartões de uma categoria (ações de criação existentes; SPEC §3.6).
fn simple_cards(cat: AddCategory, plugins: &[PluginChoice]) -> Vec<SimpleCard> {
    let one = |choice: SimpleSpec| SimpleCard {
        choice: SimpleChoice::Source(choice.0),
        title: choice.1,
        desc: choice.2,
        icon: choice.3,
    };
    match cat {
        AddCategory::Camera => vec![one((
            SourceType::CameraInput,
            tr("Câmera").to_string(),
            tr("Webcam ou capturadora de vídeo").to_string(),
            Icon::Camera,
        ))],
        AddCategory::Media => vec![one((
            SourceType::MediaSource,
            tr("Arquivo de mídia").to_string(),
            tr("Vídeo ou áudio do seu computador").to_string(),
            Icon::Replay,
        ))],
        AddCategory::Image => vec![
            one((
                SourceType::ImageSource,
                tr("Imagem (PNG / JPG / WebP)").to_string(),
                tr("Uma imagem estática").to_string(),
                Icon::Image,
            )),
            one((
                SourceType::ImageSlideshow,
                tr("Slideshow de imagens").to_string(),
                tr("Várias imagens em sequência").to_string(),
                Icon::Columns,
            )),
            one((
                SourceType::ColorSource,
                tr("Cor sólida").to_string(),
                tr("Um quadro de uma cor").to_string(),
                Icon::Swatch,
            )),
        ],
        AddCategory::Text => vec![one((
            SourceType::TextSource,
            tr("Texto").to_string(),
            tr("Texto estático ou que muda").to_string(),
            Icon::Text,
        ))],
        AddCategory::Widget => {
            let mut v = vec![one((
                SourceType::BrowserSource,
                tr("Widget HTML / URL").to_string(),
                tr("Página local ou endereço web").to_string(),
                Icon::Globe,
            ))];
            v.extend(plugins.iter().map(|pc| SimpleCard {
                choice: SimpleChoice::Plugin(pc.clone()),
                title: pc.label.clone(),
                desc: tr("Fonte de plugin").to_string(),
                icon: Icon::Bolt,
            }));
            v
        }
        AddCategory::Scene => vec![one((
            SourceType::SceneSource,
            tr("Cena").to_string(),
            tr("Mostra outra cena dentro desta").to_string(),
            Icon::Layers,
        ))],
        AddCategory::Ndi => vec![one((
            SourceType::NdiSource,
            tr("Fonte NDI").to_string(),
            tr("Recebe um fluxo NDI da rede").to_string(),
            Icon::Network,
        ))],
        AddCategory::Window | AddCategory::Screen => Vec::new(),
    }
}

type SimpleSpec = (SourceType, String, String, Icon);

/// Estado do modal "Adicionar fonte" (e do seletor de janela para reatribuir um item).
pub struct SourcePickerModal {
    pub open: bool,
    pub purpose: PickerPurpose,
    pub category: AddCategory,
    pub search: String,
    pub selected_id: Option<String>,
    pub selected_simple: Option<SimpleChoice>,
    pub entries: Vec<NativeSourceEntry>,
    pub loading: bool,
    plugins: Vec<PluginChoice>,
    pending_rx: Option<Receiver<Vec<NativeSourceEntry>>>,
    thumb_textures: HashMap<String, TextureHandle>,
}

impl Default for SourcePickerModal {
    fn default() -> Self {
        Self {
            open: false,
            purpose: PickerPurpose::AddNewSource,
            category: AddCategory::Window,
            search: String::new(),
            selected_id: None,
            selected_simple: None,
            entries: Vec::new(),
            loading: false,
            plugins: Vec::new(),
            pending_rx: None,
            thumb_textures: HashMap::new(),
        }
    }
}

impl SourcePickerModal {
    /// Abre o modal numa categoria de captura (Janela ou Tela), como o seletor antigo.
    pub fn open(
        &mut self,
        purpose: PickerPurpose,
        initial_tab: SourceKind,
        current_id: Option<String>,
    ) {
        self.open_with(
            purpose,
            AddCategory::from_capture(initial_tab),
            Vec::new(),
            current_id,
        );
    }

    /// Depuração de capturas: seleciona o primeiro cartão da categoria atual.
    pub fn debug_select_first(&mut self) {
        self.selected_simple = simple_cards(self.category, &self.plugins)
            .into_iter()
            .next()
            .map(|c| c.choice);
    }

    /// Abre o modal "Adicionar fonte" na categoria indicada, com as fontes de plugin disponíveis.
    pub fn open_add(&mut self, category: AddCategory, plugins: Vec<PluginChoice>) {
        self.open_with(PickerPurpose::AddNewSource, category, plugins, None);
    }

    fn open_with(
        &mut self,
        purpose: PickerPurpose,
        category: AddCategory,
        plugins: Vec<PluginChoice>,
        current_id: Option<String>,
    ) {
        self.open = true;
        self.purpose = purpose;
        self.category = category;
        self.plugins = plugins;
        self.search.clear();
        self.selected_id = current_id;
        self.selected_simple = None;
        self.refresh();
    }

    pub fn refresh(&mut self) {
        self.loading = true;
        let (tx, rx) = mpsc::channel();
        self.pending_rx = Some(rx);
        std::thread::Builder::new()
            .name("prismcast-source-enum".to_string())
            .spawn(move || {
                let list = capture::list_native_sources_with_thumbs();
                let _ = tx.send(list);
            })
            .ok();
    }

    fn poll_results(&mut self, ctx: &Context) {
        if let Some(ref rx) = self.pending_rx {
            if let Ok(list) = rx.try_recv() {
                self.loading = false;
                self.pending_rx = None;
                self.thumb_textures.clear();

                for entry in &list {
                    if let Some(ref th) = entry.thumb {
                        if th.width > 0
                            && th.height > 0
                            && th.rgba.len() == (th.width as usize) * (th.height as usize) * 4
                        {
                            let img = ColorImage::from_rgba_unmultiplied(
                                [th.width as usize, th.height as usize],
                                &th.rgba,
                            );
                            let tex = ctx.load_texture(
                                format!("thumb::{}", entry.source.id),
                                img,
                                TextureOptions::LINEAR,
                            );
                            self.thumb_textures.insert(entry.source.id.clone(), tex);
                        }
                    }
                }

                if self.selected_id.is_none() {
                    if let Some(first) = list
                        .iter()
                        .find(|e| Some(e.source.kind) == self.category.capture_kind())
                    {
                        self.selected_id = Some(first.source.id.clone());
                    }
                }
                self.entries = list;
                ctx.request_repaint();
            }
        }
    }

    /// Desenha o modal e devolve a escolha quando o usuário adiciona (ou duplo clique).
    pub fn show(&mut self, ctx: &Context) -> Option<PickerOutcome> {
        // Fade de entrada/saída: precisa rodar mesmo com o modal fechado para animar o fechamento.
        let fade = crate::native_ui::motion::fade_scale_in(
            ctx,
            egui::Id::NULL.with("source_picker_fade"),
            self.open,
        );
        if !self.open {
            return None;
        }
        self.poll_results(ctx);

        let p = theme::palette(ctx);
        let screen = ctx.content_rect();
        let mut result: Option<PickerOutcome> = None;
        let mut close_now = false;

        // Scrim: escurece o estúdio e fecha ao clicar fora.
        egui::Area::new(egui::Id::unique("add_source_scrim"))
            .fixed_pos(screen.min)
            .order(egui::Order::Middle)
            .show(ctx, |ui| {
                let (_, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                let scrim = match ctx.prism_theme().mode {
                    ThemeMode::Dark => Color32::from_black_alpha(150),
                    ThemeMode::Light => Color32::from_rgba_unmultiplied(15, 18, 26, 86),
                };
                ui.painter()
                    .rect_filled(screen, 0.0, scrim.gamma_multiply(fade));
                if resp.clicked() {
                    close_now = true;
                }
            });

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_now = true;
        }

        // 820×500 sem passar de 92% da janela.
        let w = 820.0_f32.min(screen.width() * 0.92);
        let h = 500.0_f32.min(screen.height() * 0.92);
        let origin = pos2(screen.center().x - w * 0.5, screen.center().y - h * 0.5);
        let capture_only = matches!(self.purpose, PickerPurpose::RebindItem { .. });
        let nav_w = 176.0;

        egui::Area::new(egui::Id::unique("add_source_modal"))
            .fixed_pos(origin)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_opacity(fade);
                ui.set_width(w);
                ui.set_height(h);
                theme::glass_frame_show(ui, GlassKind::Modal, Margin::ZERO, |ui| {
                    ui.set_width(w);
                    ui.set_height(h);
                    ui.allocate_ui_with_layout(
                        vec2(w, h),
                        egui::Layout::left_to_right(egui::Align::Min),
                        |ui| {
                            // Coluna de categorias (176 px, hairline à direita).
                            ui.allocate_ui_with_layout(
                                vec2(nav_w, h),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.add_space(14.0);
                                    ui.horizontal(|ui| {
                                        ui.add_space(18.0);
                                        ui.label(theme::text(
                                            ui,
                                            tr("Adicionar fonte"),
                                            14.0,
                                            FontWeight::Semibold,
                                            p.fg,
                                        ));
                                    });
                                    ui.add_space(8.0);
                                    for cat in AddCategory::ALL {
                                        let is_capture = cat.capture_kind().is_some();
                                        if capture_only && !is_capture {
                                            continue;
                                        }
                                        let on = self.category == cat;
                                        if category_row(ui, cat, on, &p).clicked() && !on {
                                            self.category = cat;
                                            self.selected_simple = None;
                                            if cat.capture_kind().is_some()
                                                && self.entries.is_empty()
                                                && !self.loading
                                            {
                                                self.refresh();
                                            }
                                        }
                                    }
                                },
                            );
                            let divider_x = ui.cursor().min.x;
                            ui.painter().vline(
                                divider_x,
                                ui.max_rect().y_range(),
                                Stroke::new(1.0, p.line),
                            );

                            // Coluna principal: busca, grade e rodapé.
                            ui.allocate_ui_with_layout(
                                vec2(w - nav_w, h),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(w - nav_w);
                                    self.main_column(
                                        ui,
                                        &p,
                                        w - nav_w,
                                        h,
                                        &mut result,
                                        &mut close_now,
                                    );
                                },
                            );
                        },
                    );
                });
            });

        if result.is_some() {
            close_now = true;
        }
        if close_now {
            self.open = false;
        }
        result
    }

    /// Busca, grade (capturas ou cartões) e rodapé da coluna principal.
    #[allow(clippy::too_many_arguments)]
    fn main_column(
        &mut self,
        ui: &mut egui::Ui,
        p: &theme::Palette,
        col_w: f32,
        col_h: f32,
        result: &mut Option<PickerOutcome>,
        close_now: &mut bool,
    ) {
        let pad = 16.0;
        let inner_w = col_w - pad * 2.0;

        // Busca + atualizar (só nas categorias de captura).
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            ui.add_space(pad);
            ui.allocate_ui_with_layout(
                vec2(inner_w, 28.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let hint = if self.category.capture_kind().is_some() {
                        tr("Filtrar janelas")
                    } else {
                        tr("Filtrar fontes")
                    };
                    ui.allocate_ui_with_layout(
                        vec2(
                            if self.category.capture_kind().is_some() {
                                inner_w - 168.0
                            } else {
                                inner_w
                            },
                            28.0,
                        ),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| theme::search_field(ui, &mut self.search, hint),
                    );
                    if self.category.capture_kind().is_some() {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let lbl = if self.loading {
                                tr("Atualizando…")
                            } else {
                                tr("Atualizar prévias")
                            };
                            if theme::button(
                                ui,
                                lbl,
                                BtnOpts::new(Btn::Secondary)
                                    .icon(Icon::Refresh)
                                    .small()
                                    .enabled(!self.loading),
                            )
                            .clicked()
                            {
                                self.refresh();
                            }
                        });
                    }
                },
            );
        });
        ui.add_space(12.0);

        // Grade.
        let body_h = (col_h - 14.0 - 28.0 - 12.0 - 52.0 - 1.0).max(120.0);
        let query = self.search.trim().to_lowercase();
        let grid_w = inner_w;
        egui::ScrollArea::vertical()
            .max_height(body_h)
            .auto_shrink([false, false])
            .id_salt("add_source_grid")
            .show(ui, |ui| {
                ui.add_space(0.0);
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.allocate_ui_with_layout(
                        vec2(grid_w, body_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            if let Some(kind) = self.category.capture_kind() {
                                self.capture_grid(ui, p, grid_w, kind, &query, result, close_now);
                            } else {
                                self.simple_grid(ui, p, grid_w, &query, result, close_now);
                            }
                        },
                    );
                });
            });

        // Rodapé: Cancelar + primário "Adicionar “{nome}”".
        let prism = ui.ctx().prism_theme();
        theme::hairline(ui, &prism);
        ui.horizontal(|ui| {
            ui.add_space(pad);
            ui.set_height(52.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(pad);
                let name = self.selected_name();
                let (label, enabled) = match (&name, &self.purpose) {
                    (_, PickerPurpose::RebindItem { .. }) => (
                        if self.category == AddCategory::Screen {
                            tr("Usar esta tela").to_string()
                        } else {
                            tr("Usar esta janela").to_string()
                        },
                        name.is_some(),
                    ),
                    (Some(n), _) => (format!("{} “{}”", tr("Adicionar"), truncate(n, 26)), true),
                    (None, _) => (tr("Adicionar").to_string(), false),
                };
                if theme::button(
                    ui,
                    &label,
                    BtnOpts::new(Btn::Accent).enabled(enabled).small(),
                )
                .clicked()
                {
                    *result = self.confirm_outcome();
                }
                if theme::button(ui, tr("Cancelar"), BtnOpts::new(Btn::Ghost).small()).clicked() {
                    *close_now = true;
                }
            });
        });
    }

    /// Nome do item escolhido (captura ou cartão), para o rótulo do botão primário.
    fn selected_name(&self) -> Option<String> {
        if let Some(e) = self.selected_entry() {
            return Some(e.source.name.clone());
        }
        self.selected_simple.as_ref().map(|c| match c {
            SimpleChoice::Source(t) => simple_title_for(*t, &self.plugins),
            SimpleChoice::Plugin(pc) => pc.label.clone(),
        })
    }

    /// Captura selecionada, se ela pertence à categoria atual.
    fn selected_entry(&self) -> Option<&NativeSourceEntry> {
        let id = self.selected_id.as_deref()?;
        let kind = self.category.capture_kind()?;
        self.entries
            .iter()
            .find(|e| e.source.id == id && e.source.kind == kind)
    }

    fn confirm_outcome(&self) -> Option<PickerOutcome> {
        if let Some(e) = self.selected_entry() {
            return Some(PickerOutcome::Capture(PickerSelection {
                purpose: self.purpose.clone(),
                source_id: e.source.id.clone(),
                source_name: e.source.name.clone(),
                kind: e.source.kind,
            }));
        }
        self.selected_simple.clone().map(PickerOutcome::Simple)
    }

    /// Grade de miniaturas nativas (Janela ou Tela): 3 colunas, selecionada com contorno 2 px.
    #[allow(clippy::too_many_arguments)]
    fn capture_grid(
        &mut self,
        ui: &mut egui::Ui,
        p: &theme::Palette,
        grid_w: f32,
        kind: SourceKind,
        query: &str,
        result: &mut Option<PickerOutcome>,
        close_now: &mut bool,
    ) {
        if self.loading && self.entries.is_empty() {
            ui.add_space(64.0);
            ui.vertical_centered(|ui| {
                ui.spinner();
                ui.add_space(8.0);
                ui.label(theme::text(
                    ui,
                    tr("Capturando miniaturas nativas das telas e janelas…"),
                    12.5,
                    FontWeight::Regular,
                    p.fg_2,
                ));
            });
            return;
        }
        let filtered: Vec<(String, String, Option<(u32, u32)>)> = self
            .entries
            .iter()
            .filter(|e| e.source.kind == kind)
            .filter(|e| query.is_empty() || e.source.name.to_lowercase().contains(query))
            .map(|e| (e.source.id.clone(), e.source.name.clone(), e.resolution))
            .collect();
        if filtered.is_empty() {
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                ui.label(theme::text(
                    ui,
                    tr("Nenhuma fonte encontrada nesta aba."),
                    14.0,
                    FontWeight::Semibold,
                    p.fg,
                ));
                ui.add_space(4.0);
                ui.label(theme::text(
                    ui,
                    tr("Abra o jogo ou programa que deseja capturar e clique em Atualizar prévias."),
                    12.0,
                    FontWeight::Regular,
                    p.fg_3,
                ));
            });
            return;
        }
        let cols = 3usize;
        let gap = 12.0;
        let card_w = ((grid_w - gap * (cols as f32 - 1.0)) / cols as f32).max(120.0);
        for row in filtered.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (id, name, res) in row {
                    let is_selected = self.selected_id.as_deref() == Some(id.as_str());
                    let (rect, resp) = ui.allocate_exact_size(
                        vec2(card_w, card_w * 10.0 / 16.0 + 46.0),
                        Sense::click(),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if ui.is_rect_visible(rect) {
                        let thumb =
                            Rect::from_min_size(rect.min, vec2(card_w, card_w * 10.0 / 16.0));
                        paint_thumb(ui, &thumb, is_selected, self.thumb_textures.get(id), kind);
                        paint_card_labels(
                            ui,
                            p,
                            rect,
                            thumb,
                            name,
                            res.map(|(w, h)| format!("{w}×{h}")),
                            is_selected,
                        );
                    }
                    if resp.clicked() {
                        self.selected_id = Some(id.clone());
                        self.selected_simple = None;
                    }
                    if resp.double_clicked() {
                        self.selected_id = Some(id.clone());
                        *result = self.confirm_outcome();
                        *close_now = true;
                    }
                }
            });
            ui.add_space(gap);
        }
    }

    /// Grade de cartões para as demais categorias (ícone grande, nome e descrição).
    #[allow(clippy::too_many_arguments)]
    fn simple_grid(
        &mut self,
        ui: &mut egui::Ui,
        p: &theme::Palette,
        grid_w: f32,
        query: &str,
        result: &mut Option<PickerOutcome>,
        close_now: &mut bool,
    ) {
        let cards: Vec<SimpleCard> = simple_cards(self.category, &self.plugins)
            .into_iter()
            .filter(|c| {
                query.is_empty()
                    || c.title.to_lowercase().contains(query)
                    || c.desc.to_lowercase().contains(query)
            })
            .collect();
        if cards.is_empty() {
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                ui.label(theme::text(
                    ui,
                    tr("Nada encontrado"),
                    14.0,
                    FontWeight::Semibold,
                    p.fg,
                ));
            });
            return;
        }
        let cols = 3usize;
        let gap = 12.0;
        let card_w = ((grid_w - gap * (cols as f32 - 1.0)) / cols as f32).max(120.0);
        for row in cards.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for card in row {
                    let is_selected = self.selected_simple.as_ref() == Some(&card.choice);
                    let (rect, resp) = ui.allocate_exact_size(
                        vec2(card_w, card_w * 10.0 / 16.0 + 46.0),
                        Sense::click(),
                    );
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if ui.is_rect_visible(rect) {
                        let tile =
                            Rect::from_min_size(rect.min, vec2(card_w, card_w * 10.0 / 16.0));
                        paint_icon_tile(ui, &tile, is_selected, card.icon, p);
                        paint_card_labels(
                            ui,
                            p,
                            rect,
                            tile,
                            &card.title,
                            Some(card.desc.clone()),
                            is_selected,
                        );
                    }
                    if resp.clicked() {
                        self.selected_simple = Some(card.choice.clone());
                        self.selected_id = None;
                    }
                    if resp.double_clicked() {
                        self.selected_simple = Some(card.choice.clone());
                        *result = self.confirm_outcome();
                        *close_now = true;
                    }
                }
            });
            ui.add_space(gap);
        }
    }
}

/// Título de um tipo simples (para o rótulo do botão primário).
fn simple_title_for(t: SourceType, plugins: &[PluginChoice]) -> String {
    let _ = plugins;
    simple_cards(
        match t {
            SourceType::CameraInput => AddCategory::Camera,
            SourceType::MediaSource => AddCategory::Media,
            SourceType::ImageSource | SourceType::ImageSlideshow | SourceType::ColorSource => {
                AddCategory::Image
            }
            SourceType::TextSource => AddCategory::Text,
            SourceType::SceneSource => AddCategory::Scene,
            SourceType::NdiSource => AddCategory::Ndi,
            _ => AddCategory::Widget,
        },
        &[],
    )
    .into_iter()
    .find(|c| c.choice == SimpleChoice::Source(t))
    .map(|c| c.title)
    .unwrap_or_default()
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        format!(
            "{}…",
            s.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    } else {
        s.to_string()
    }
}

/// Linha da coluna de categorias: 32 px, raio 8; ativa em `ink_3` com texto `fg`.
fn category_row(
    ui: &mut egui::Ui,
    cat: AddCategory,
    on: bool,
    p: &theme::Palette,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(nav_row_w(), 32.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let inner = rect.shrink2(vec2(8.0, 0.0));
        let painter = ui.painter();
        if on {
            painter.rect_filled(inner, CornerRadius::same(8), p.ink_3);
        } else if resp.hovered() {
            painter.rect_filled(inner, CornerRadius::same(8), p.ink_1);
        }
        let ic = Rect::from_center_size(
            pos2(inner.left() + 18.0, inner.center().y),
            Vec2::splat(16.0),
        );
        paint_icon(painter, ic, cat.icon(), if on { p.fg } else { p.fg_3 });
        let g = painter.layout_no_wrap(
            cat.title(),
            theme::font(
                ui,
                13.0,
                if on {
                    FontWeight::Medium
                } else {
                    FontWeight::Regular
                },
            ),
            if on { p.fg } else { p.fg_2 },
        );
        painter.galley(
            pos2(inner.left() + 34.0, inner.center().y - g.size().y * 0.5),
            g,
            p.fg,
        );
    }
    resp
}

fn nav_row_w() -> f32 {
    176.0 - 16.0
}

/// Miniatura nativa (ou marca de texto enquanto não chega): aspecto fixo 16:10, raio 8.
fn paint_thumb(
    ui: &egui::Ui,
    thumb: &Rect,
    selected: bool,
    tex: Option<&TextureHandle>,
    kind: SourceKind,
) {
    let p = theme::palette(ui.ctx());
    let painter = ui.painter();
    let cr = CornerRadius::same(8);
    painter.rect_filled(*thumb, cr, theme::media_well_fill(&ui.ctx().prism_theme()));
    if let Some(tex) = tex {
        let tex_sz = tex.size_vec2();
        let aspect = if tex_sz.y > 0.0 {
            tex_sz.x / tex_sz.y
        } else {
            16.0 / 9.0
        };
        let box_aspect = thumb.width() / thumb.height();
        let fit = if aspect > box_aspect {
            let w = thumb.width();
            Rect::from_center_size(thumb.center(), vec2(w, w / aspect))
        } else {
            let h = thumb.height();
            Rect::from_center_size(thumb.center(), vec2(h * aspect, h))
        };
        painter.image(
            tex.id(),
            fit,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    } else {
        let tag = if kind == SourceKind::Screen {
            "MONITOR"
        } else {
            tr("JANELA")
        };
        painter.text(
            thumb.center(),
            Align2::CENTER_CENTER,
            tag,
            FontId::monospace(11.0),
            p.fg_4,
        );
    }
    let stroke_col = if selected { p.fg } else { p.line_2 };
    let stroke_w = if selected { 2.0 } else { 1.0 };
    painter.rect_stroke(
        *thumb,
        cr,
        Stroke::new(stroke_w, stroke_col),
        StrokeKind::Inside,
    );
}

/// Cartão sem miniatura: quadro `ink_1` com ícone grande centralizado.
fn paint_icon_tile(ui: &egui::Ui, tile: &Rect, selected: bool, icon: Icon, p: &theme::Palette) {
    let painter = ui.painter();
    let cr = CornerRadius::same(8);
    painter.rect_filled(*tile, cr, p.ink_1);
    let ic = Rect::from_center_size(tile.center(), Vec2::splat(30.0));
    paint_icon(painter, ic, icon, if selected { p.fg } else { p.fg_3 });
    let stroke_col = if selected { p.fg } else { p.line_2 };
    let stroke_w = if selected { 2.0 } else { 1.0 };
    painter.rect_stroke(
        *tile,
        cr,
        Stroke::new(stroke_w, stroke_col),
        StrokeKind::Inside,
    );
}

/// Nome (12 px) e linha de detalhe em mono `fg_4` (resolução ou descrição) abaixo do quadro.
fn paint_card_labels(
    ui: &egui::Ui,
    p: &theme::Palette,
    rect: Rect,
    tile: Rect,
    name: &str,
    detail: Option<String>,
    selected: bool,
) {
    let painter = ui.painter();
    let name_s = truncate(name, 28);
    let name_g = painter.layout_no_wrap(
        name_s,
        theme::font(
            ui,
            12.0,
            if selected {
                FontWeight::Medium
            } else {
                FontWeight::Regular
            },
        ),
        if selected { p.fg } else { p.fg_2 },
    );
    painter.galley(pos2(rect.left(), tile.bottom() + 8.0), name_g, p.fg);
    if let Some(d) = detail {
        let dg = painter.layout_no_wrap(d, theme::num_font(ui, 10.5, FontWeight::Regular), p.fg_4);
        painter.galley(pos2(rect.left(), tile.bottom() + 25.0), dg, p.fg);
    }
}

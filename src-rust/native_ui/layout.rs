//! Operações sobre o layout dos docks do Estúdio (faixa inferior, barra lateral e ocultos).
//!
//! O modelo serializado (`DockId`, `DockLayout`) fica em `protocol`, porque é persistido nas
//! configurações e precisa existir mesmo sem a interface nativa. Aqui ficam as mudanças
//! (mover, ordenar, ocultar), as larguras das colunas e o estado do arraste de um dock.

use super::i18n::tr;
use super::RightTab;
use crate::protocol::{default_dock_area_is_bottom, DockId, DockLayout};
use egui::{Context, Id, Pos2};

/// Espaço entre colunas da faixa inferior (também é a alça de arraste).
pub const DOCK_GAP: f32 = 8.0;
/// Largura mínima de uma coluna da faixa inferior ao redimensionar.
pub const DOCK_MIN_W: f32 = 180.0;

/// Área do workspace onde um dock pode morar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockArea {
    Bottom,
    Right,
}

/// Ação de menu sobre um dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockAction {
    /// Move o dock para o fim da outra área.
    ToArea(DockArea),
    /// Desloca o dock uma posição dentro da sua lista (-1 esquerda/cima, +1 direita/baixo).
    Order(isize),
    Hide,
    Show,
}

/// Título do dock (usado em cabeçalhos, abas e no menu "Painéis").
pub fn dock_title(id: DockId) -> &'static str {
    match id {
        DockId::Scenes => tr("Cenas"),
        DockId::Sources => tr("Fontes"),
        DockId::Mixer => tr("Mixer"),
        DockId::Properties => tr("Propriedades"),
        DockId::Chat => tr("Chat"),
    }
}

impl RightTab {
    /// Dock mostrado por esta aba da barra lateral.
    pub fn dock(self) -> DockId {
        match self {
            RightTab::Properties => DockId::Properties,
            RightTab::Chat => DockId::Chat,
            RightTab::Scenes => DockId::Scenes,
            RightTab::Sources => DockId::Sources,
            RightTab::Mixer => DockId::Mixer,
        }
    }

    pub fn from_dock(id: DockId) -> Self {
        match id {
            DockId::Properties => RightTab::Properties,
            DockId::Chat => RightTab::Chat,
            DockId::Scenes => RightTab::Scenes,
            DockId::Sources => RightTab::Sources,
            DockId::Mixer => RightTab::Mixer,
        }
    }
}

impl DockLayout {
    /// Área em que o dock está, ou `None` se estiver oculto.
    pub fn area_of(&self, id: DockId) -> Option<DockArea> {
        if self.bottom.contains(&id) {
            Some(DockArea::Bottom)
        } else if self.right.contains(&id) {
            Some(DockArea::Right)
        } else {
            None
        }
    }

    fn remove(&mut self, id: DockId) {
        self.bottom.retain(|d| *d != id);
        self.right.retain(|d| *d != id);
        self.hidden.retain(|d| *d != id);
    }

    /// Insere o dock numa área e posição (o índice vale para a lista sem o próprio dock).
    pub fn insert_at(&mut self, id: DockId, area: DockArea, index: usize) {
        self.remove(id);
        let list = match area {
            DockArea::Bottom => &mut self.bottom,
            DockArea::Right => &mut self.right,
        };
        let at = index.min(list.len());
        list.insert(at, id);
        self.column_widths.clear();
    }

    /// Aplica uma ação de menu sobre o dock.
    pub fn apply(&mut self, id: DockId, action: DockAction) {
        match action {
            DockAction::ToArea(area) => {
                if self.area_of(id) != Some(area) {
                    let end = match area {
                        DockArea::Bottom => self.bottom.len(),
                        DockArea::Right => self.right.len(),
                    };
                    self.insert_at(id, area, end);
                }
            }
            DockAction::Order(delta) => {
                let list = if self.bottom.contains(&id) {
                    &mut self.bottom
                } else if self.right.contains(&id) {
                    &mut self.right
                } else {
                    return;
                };
                if let Some(pos) = list.iter().position(|d| *d == id) {
                    let target = pos as isize + delta;
                    if (0..list.len() as isize).contains(&target) {
                        list.swap(pos, target as usize);
                        self.column_widths.clear();
                    }
                }
            }
            DockAction::Hide => {
                if !self.hidden.contains(&id) {
                    self.remove(id);
                    self.hidden.push(id);
                    self.column_widths.clear();
                }
            }
            DockAction::Show => {
                if self.hidden.contains(&id) {
                    let area = if default_dock_area_is_bottom(id) {
                        DockArea::Bottom
                    } else {
                        DockArea::Right
                    };
                    let end = match area {
                        DockArea::Bottom => self.bottom.len(),
                        DockArea::Right => self.right.len(),
                    };
                    self.insert_at(id, area, end);
                }
            }
        }
    }
}

/// Larguras (px) das colunas da faixa inferior para os docks `docks`, em ordem.
///
/// `total` é a largura disponível da faixa, sem os espaçamentos. Sem arraste de splitter,
/// usa o cálculo automático que reproduz o layout original (Cenas | Fontes | Mixer).
pub fn bottom_column_widths(layout: &DockLayout, docks: &[DockId], total: f32) -> Vec<f32> {
    let n = docks.len();
    if n == 0 {
        return Vec::new();
    }
    let avail = (total - DOCK_GAP * (n as f32 - 1.0)).max(0.0);
    let weights_valid = layout.column_widths.len() == layout.bottom.len();
    if weights_valid {
        let picked: Option<Vec<f32>> = docks
            .iter()
            .map(|d| {
                layout
                    .bottom
                    .iter()
                    .position(|b| b == d)
                    .map(|p| layout.column_widths[p])
            })
            .collect();
        if let Some(w) = picked {
            let sum: f32 = w.iter().sum();
            if sum > 0.0 {
                return w.iter().map(|x| avail * x / sum).collect();
            }
        }
    }
    if n == 1 {
        return vec![avail];
    }
    if docks == [DockId::Scenes, DockId::Sources, DockId::Mixer] {
        let scenes = (total * 0.26).clamp(200.0, 300.0);
        let sources = (total * 0.34).clamp(240.0, 400.0);
        let mixer = (total - scenes - sources - DOCK_GAP * 2.0).max(240.0);
        return vec![scenes, sources, mixer];
    }
    vec![avail / n as f32; n]
}

/// Aplica um arraste do splitter entre as colunas `idx` e `idx + 1` (`dx` em px).
pub fn drag_column_splitter(
    layout: &mut DockLayout,
    docks: &[DockId],
    total: f32,
    idx: usize,
    dx: f32,
) {
    if idx + 1 >= docks.len() {
        return;
    }
    let mut px = bottom_column_widths(layout, docks, total);
    let pair = px[idx] + px[idx + 1];
    if pair < DOCK_MIN_W * 2.0 {
        return;
    }
    let left = (px[idx] + dx).clamp(DOCK_MIN_W, pair - DOCK_MIN_W);
    px[idx] = left;
    px[idx + 1] = pair - left;
    let avail: f32 = px.iter().sum::<f32>().max(1.0);
    let fallback = 1.0 / layout.bottom.len().max(1) as f32;
    let mut weights = vec![fallback; layout.bottom.len()];
    if layout.column_widths.len() == layout.bottom.len() {
        weights.clone_from(&layout.column_widths);
    }
    for (d, w) in docks.iter().zip(px.iter()) {
        if let Some(p) = layout.bottom.iter().position(|b| b == d) {
            weights[p] = w / avail;
        }
    }
    layout.column_widths = weights;
}

/// Arraste de um dock pelo cabeçalho, guardado na memória do egui entre os quadros.
#[derive(Debug, Clone, Copy)]
pub struct DockDrag {
    pub id: DockId,
    pub pos: Option<Pos2>,
}

fn drag_key() -> Id {
    Id::unique("prismcast_dock_drag")
}

pub fn drag_get(ctx: &Context) -> Option<DockDrag> {
    ctx.data(|d| d.get_temp::<DockDrag>(drag_key()))
}

pub fn drag_set(ctx: &Context, drag: Option<DockDrag>) {
    match drag {
        Some(v) => ctx.data_mut(|d| {
            d.insert_temp(drag_key(), v);
        }),
        None => ctx.data_mut(|d| {
            d.remove::<DockDrag>(drag_key());
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ALL_DOCKS;

    fn assert_each_once(layout: &DockLayout) {
        let mut all: Vec<DockId> = layout
            .bottom
            .iter()
            .chain(layout.right.iter())
            .chain(layout.hidden.iter())
            .copied()
            .collect();
        all.sort_by_key(|d| ALL_DOCKS.iter().position(|x| x == d));
        assert_eq!(all, ALL_DOCKS.to_vec(), "cada dock deve aparecer uma vez");
    }

    #[test]
    fn default_layout_matches_original_arrangement() {
        let l = DockLayout::default();
        assert_eq!(
            l.bottom,
            vec![DockId::Scenes, DockId::Sources, DockId::Mixer]
        );
        assert_eq!(l.right, vec![DockId::Properties, DockId::Chat]);
        assert!(l.hidden.is_empty());
        assert!(l.column_widths.is_empty());
        assert_each_once(&l);
    }

    #[test]
    fn normalize_drops_duplicates_and_adds_missing_docks() {
        let mut l = DockLayout {
            bottom: vec![DockId::Mixer, DockId::Mixer, DockId::Scenes],
            right: vec![DockId::Chat],
            hidden: vec![DockId::Chat],
            bottom_height: 9_000.0,
            right_width: f32::NAN,
            column_widths: vec![1.0],
        };
        l.normalize();
        // Chat já aparece em `right`, então a cópia em `hidden` é descartada.
        assert_eq!(
            l.bottom,
            vec![DockId::Mixer, DockId::Scenes, DockId::Sources]
        );
        assert_eq!(l.right, vec![DockId::Chat, DockId::Properties]);
        assert!(l.hidden.is_empty());
        assert_each_once(&l);
        assert_eq!(l.bottom_height, 560.0);
        assert_eq!(l.right_width, 320.0);
        assert!(
            l.column_widths.is_empty(),
            "pesos com tamanho errado são descartados"
        );
    }

    #[test]
    fn unknown_ids_are_dropped_when_reading_json() {
        let json = r#"{"bottom":["mixer","estatisticas","scenes"],"right":["chat"],"hidden":[]}"#;
        let mut l: DockLayout = serde_json::from_str(json).expect("ids desconhecidos não quebram");
        l.normalize();
        assert_eq!(l.bottom[0], DockId::Mixer);
        assert_eq!(l.bottom[1], DockId::Scenes);
        assert_eq!(l.right, vec![DockId::Chat, DockId::Properties]);
        assert_each_once(&l);
    }

    #[test]
    fn moves_between_areas_and_order() {
        let mut l = DockLayout::default();
        l.apply(DockId::Mixer, DockAction::ToArea(DockArea::Right));
        assert_eq!(l.bottom, vec![DockId::Scenes, DockId::Sources]);
        assert_eq!(
            l.right,
            vec![DockId::Properties, DockId::Chat, DockId::Mixer]
        );
        l.apply(DockId::Mixer, DockAction::Order(-1));
        assert_eq!(
            l.right,
            vec![DockId::Properties, DockId::Mixer, DockId::Chat]
        );
        // Fora dos limites não faz nada.
        l.apply(DockId::Properties, DockAction::Order(-1));
        assert_eq!(l.right[0], DockId::Properties);
        assert_each_once(&l);
    }

    #[test]
    fn hide_and_show_restore_default_area() {
        let mut l = DockLayout::default();
        l.apply(DockId::Sources, DockAction::Hide);
        assert_eq!(l.hidden, vec![DockId::Sources]);
        assert_eq!(l.area_of(DockId::Sources), None);
        assert_each_once(&l);
        l.apply(DockId::Sources, DockAction::Show);
        assert!(l.hidden.is_empty());
        assert_eq!(l.area_of(DockId::Sources), Some(DockArea::Bottom));
        assert_each_once(&l);
    }

    #[test]
    fn insert_at_index_ignores_own_position() {
        let mut l = DockLayout::default();
        l.insert_at(DockId::Scenes, DockArea::Bottom, 2);
        assert_eq!(
            l.bottom,
            vec![DockId::Sources, DockId::Mixer, DockId::Scenes]
        );
        assert_each_once(&l);
    }

    #[test]
    fn automatic_widths_reproduce_original_split() {
        let l = DockLayout::default();
        let w = bottom_column_widths(&l, &l.bottom, 1600.0);
        assert_eq!(w, vec![300.0, 400.0, 1600.0 - 300.0 - 400.0 - 16.0]);
        let single = bottom_column_widths(&l, &[DockId::Scenes], 900.0);
        assert_eq!(single, vec![900.0]);
    }

    #[test]
    fn splitter_drag_respects_minimums() {
        let mut l = DockLayout::default();
        drag_column_splitter(
            &mut l,
            &[DockId::Scenes, DockId::Sources, DockId::Mixer],
            1400.0,
            0,
            -5_000.0,
        );
        let w = bottom_column_widths(&l, &l.bottom, 1400.0);
        assert!(
            (w[0] - DOCK_MIN_W).abs() < 0.5,
            "coluna esquerda não passa do mínimo: {w:?}"
        );
        let total: f32 = w.iter().sum();
        assert!((total - (1400.0 - 16.0)).abs() < 0.5);
        assert_eq!(l.column_widths.len(), 3);
    }
}

// ------------------------------------------------------------------ Faixas de resolução

/// Faixa de largura **lógica** da janela (pixels físicos ÷ `pixels_per_point`).
///
/// 1920×1080 a 150% no Windows = 1280×720 lógicos: sempre decida o layout por estas faixas,
/// nunca por pixels físicos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WidthClass {
    /// < 1280: trilho lateral, Mixer vai para as abas da direita, barra superior compacta.
    S,
    /// 1280–1439: trilho lateral, menus agrupados em "☰ Menu".
    M,
    /// 1440–1919.
    L,
    /// ≥ 1920.
    Xl,
}

/// Faixa de altura lógica da janela.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HeightClass {
    /// ≤ 700: docks inferiores viram uma única coluna com abas.
    Short,
    /// 701–800: linhas mais compactas (28 px).
    Compact,
    /// > 800.
    Regular,
}

/// Métricas de layout calculadas uma vez por frame e consultadas por chrome, estúdio e docks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutMetrics {
    pub width: f32,
    pub height: f32,
    pub wclass: WidthClass,
    pub hclass: HeightClass,
}

impl LayoutMetrics {
    pub fn from_size(width: f32, height: f32) -> Self {
        let wclass = if width >= 1920.0 {
            WidthClass::Xl
        } else if width >= 1440.0 {
            WidthClass::L
        } else if width >= 1280.0 {
            WidthClass::M
        } else {
            WidthClass::S
        };
        let hclass = if height <= 700.0 {
            HeightClass::Short
        } else if height <= 800.0 {
            HeightClass::Compact
        } else {
            HeightClass::Regular
        };
        Self {
            width,
            height,
            wclass,
            hclass,
        }
    }

    /// Métricas da janela atual (área de conteúdo em pontos lógicos).
    pub fn from_ctx(ctx: &Context) -> Self {
        let r = ctx.content_rect();
        Self::from_size(r.width(), r.height())
    }

    /// Barra lateral esquerda deve ser recolhida em trilho de ícones automaticamente.
    pub fn sidebar_rail(&self) -> bool {
        self.wclass <= WidthClass::M
    }

    /// Largura padrão (máxima sugerida) do painel direito.
    pub fn right_panel_width(&self) -> f32 {
        match self.wclass {
            WidthClass::Xl => 360.0,
            WidthClass::L => 320.0,
            WidthClass::M => 300.0,
            WidthClass::S => 280.0,
        }
    }

    /// Altura padrão das linhas de lista/controles.
    pub fn row_height(&self) -> f32 {
        if self.hclass == HeightClass::Regular {
            32.0
        } else {
            28.0
        }
    }
}

#[cfg(test)]
mod metrics_tests {
    use super::*;

    #[test]
    fn classes() {
        let m = LayoutMetrics::from_size(1280.0, 720.0);
        assert_eq!(m.wclass, WidthClass::M);
        assert_eq!(m.hclass, HeightClass::Compact);
        assert_eq!(LayoutMetrics::from_size(1279.0, 700.0).wclass, WidthClass::S);
        assert_eq!(LayoutMetrics::from_size(1279.0, 700.0).hclass, HeightClass::Short);
        assert_eq!(LayoutMetrics::from_size(2560.0, 1440.0).wclass, WidthClass::Xl);
    }
}

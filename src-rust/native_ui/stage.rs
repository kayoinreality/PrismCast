//! Palco interativo nativo (`16:9`, `9:16` Dual Output e Modo Estúdio) estilizado com `egui-prismglass`.
//!
//! - Exibe a textura GPU ao vivo produzida pelo compositor Rust (`wgpu` / software)
//!   dentro de um monitor broadcast com moldura 3D glassmorphism.
//! - Seleção por clique (ordem Z), arrastar com snap magnético nas bordas/centro,
//!   4 alças de redimensionamento (`Shift` solta proporção, `Alt` recorta),
//!   menu de contexto no botão direito e atalhos de teclado (setas + Delete).
//! - Nunca desenha botão flutuante sobre fontes ativas no palco.

use crate::capture::CaptureStatus;
use crate::compositor::{capture_key_for_item, CANVAS_H, CANVAS_V};
use crate::native_ui::i18n::tr;
use crate::native_ui::theme;
use crate::native_ui::theme::RichTextWeight;
use crate::protocol::{Scene, SceneItem, SourceTransform, SourceType};
use crate::scene_groups;
use egui::{
    Align2, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle,
    Ui, Vec2,
};
use egui_prismglass::{
    paint_glass_surface, GlassButton, GlassCard, GlassElevation, PrismContextExt,
};
use std::collections::HashMap;

const SNAP_THRESHOLD: f32 = 0.012;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CornerHandle {
    Nw,
    Ne,
    Sw,
    Se,
}

/// Distância (px) da alça de rotação acima do topo do item.
const ROTATE_HANDLE_OFFSET: f32 = 26.0;
/// Passo de snap da rotação com Shift (graus).
const ROTATE_SNAP_DEG: f32 = 15.0;

#[derive(Debug, Clone)]
enum DragOp {
    Rotate {
        item_id: String,
        center: Pos2,
        start_pointer_deg: f32,
        start_rot: f32,
        orig: SourceTransform,
    },
    Move {
        item_id: String,
        start_rel: Pos2,
        orig: SourceTransform,
        /// Demais membros da seleção múltipla (grupo): recebem o mesmo deslocamento.
        others: Vec<(String, SourceTransform)>,
    },
    Resize {
        item_id: String,
        corner: CornerHandle,
        start_rel: Pos2,
        orig: SourceTransform,
        crop_mode: bool,
    },
    /// Rotação de toda a seleção múltipla em torno do centro da caixa do grupo.
    GroupRotate {
        center_px: Pos2,
        center_norm: (f32, f32),
        start_pointer_deg: f32,
        members: Vec<(String, SourceTransform)>,
    },
    /// Redimensionamento de toda a seleção múltipla pela caixa do grupo.
    GroupResize {
        corner: CornerHandle,
        start_rel: Pos2,
        from: scene_groups::Bounds,
        members: Vec<(String, SourceTransform)>,
    },
}

/// Seleção múltipla com alças: caixa envolvente e membros (id e transformação atual).
struct GroupSel {
    bounds: scene_groups::Bounds,
    members: Vec<(String, SourceTransform)>,
}

#[derive(Debug, Clone)]
pub enum StageAction {
    Select(Option<String>),
    UpdateTransform {
        item_id: String,
        vertical: bool,
        transform: SourceTransform,
        commit_undo: bool,
    },
    BringForward(String),
    SendBackward(String),
    FillCanvas {
        item_id: String,
        vertical: bool,
    },
    CenterCanvas {
        item_id: String,
        vertical: bool,
    },
    ToggleLock(String),
    /// Abre um projetor da origem deste palco (`id_salt` do `show_stage_viewport`).
    OpenProjector(String),
    /// Abre um projetor de cena (cena de prévia no palco de prévia, ativa nos demais).
    OpenSceneProjector(String),
    RemoveItem(String),
    OpenPickerForNewScreen,
    OpenPickerForNewWindow,
    OpenPickerForItem(String),
}

#[derive(Default)]
pub struct StageInteraction {
    drag: Option<DragOp>,
    snap_x: Option<f32>,
    snap_y: Option<f32>,
    hover_id: Option<String>,
    /// Seleção múltipla vinda da Fontes (grupo). Com mais de um item: move juntos, sem alças.
    pub multi_ids: Vec<String>,
}

fn snap_axis(val: f32, targets: &[(f32, f32)]) -> (f32, Option<f32>) {
    for &(pos, guide) in targets {
        if (val - pos).abs() < SNAP_THRESHOLD {
            return (pos, Some(guide));
        }
    }
    (val, None)
}

fn tf_of(item: &SceneItem, vertical: bool) -> &SourceTransform {
    if vertical {
        &item.vertical_transform
    } else {
        &item.transform
    }
}

fn item_rect_in_stage(stage: Rect, tf: &SourceTransform) -> Rect {
    Rect::from_min_size(
        Pos2::new(
            stage.left() + tf.x * stage.width(),
            stage.top() + tf.y * stage.height(),
        ),
        Vec2::new(
            (tf.width * stage.width()).max(8.0),
            (tf.height * stage.height()).max(8.0),
        ),
    )
}

/// Rotação do item em graus, sempre finita e em `0..360`.
fn rotation_of(tf: &SourceTransform) -> f32 {
    if tf.rotation_deg.is_finite() {
        tf.rotation_deg.rem_euclid(360.0)
    } else {
        0.0
    }
}

/// Gira `p` em torno de `c` pelo ângulo em graus (sentido horário na tela).
fn rotate_about(c: Pos2, p: Pos2, deg: f32) -> Pos2 {
    let (s, co) = deg.to_radians().sin_cos();
    let d = p - c;
    c + Vec2::new(d.x * co - d.y * s, d.x * s + d.y * co)
}

/// Verdadeiro se `p` cai dentro do retângulo `r` girado em torno do centro por `deg`.
fn rotated_contains(r: Rect, deg: f32, p: Pos2) -> bool {
    r.contains(rotate_about(r.center(), p, -deg))
}

/// Posição de um canto do retângulo já girado.
fn corner_pos_rotated(r: Rect, c: CornerHandle, deg: f32) -> Pos2 {
    rotate_about(r.center(), corner_pos(r, c), deg)
}

/// Posição da alça de rotação: acima do topo do item, acompanhando a rotação.
fn rotate_handle_pos(r: Rect, deg: f32) -> Pos2 {
    rotate_about(
        r.center(),
        Pos2::new(r.center().x, r.top() - ROTATE_HANDLE_OFFSET),
        deg,
    )
}

/// Converte um deslocamento normalizado do palco para o espaço local do item (sem rotação),
/// também normalizado. Usado para que as alças de redimensionamento sigam o item girado.
fn local_delta(dx: f32, dy: f32, stage: Rect, deg: f32) -> (f32, f32) {
    let px = dx * stage.width();
    let py = dy * stage.height();
    let (s, co) = (-deg).to_radians().sin_cos();
    let lx = px * co - py * s;
    let ly = px * s + py * co;
    (lx / stage.width().max(1.0), ly / stage.height().max(1.0))
}

/// Retângulo em pixels de uma caixa normalizada do palco (com tamanho mínimo, como os itens).
fn bounds_rect_in_stage(stage: Rect, b: scene_groups::Bounds) -> Rect {
    Rect::from_min_size(
        Pos2::new(
            stage.left() + b.x * stage.width(),
            stage.top() + b.y * stage.height(),
        ),
        Vec2::new(
            (b.w * stage.width()).max(8.0),
            (b.h * stage.height()).max(8.0),
        ),
    )
}

/// Contorno do retângulo girado (quatro cantos ligados).
fn rotated_outline(r: Rect, deg: f32, stroke: Stroke) -> egui::Shape {
    let pts: Vec<Pos2> = [
        r.left_top(),
        r.right_top(),
        r.right_bottom(),
        r.left_bottom(),
    ]
    .into_iter()
    .map(|p| rotate_about(r.center(), p, deg))
    .collect();
    egui::Shape::closed_line(pts, stroke)
}

fn corner_pos(r: Rect, c: CornerHandle) -> Pos2 {
    match c {
        CornerHandle::Nw => r.left_top(),
        CornerHandle::Ne => r.right_top(),
        CornerHandle::Sw => r.left_bottom(),
        CornerHandle::Se => r.right_bottom(),
    }
}

fn fit_aspect_rect(container: Rect, aspect: f32) -> Rect {
    let cw = container.width().max(1.0);
    let ch = container.height().max(1.0);
    let c_aspect = cw / ch;
    let (w, h) = if c_aspect > aspect {
        (ch * aspect, ch)
    } else {
        (cw, cw / aspect)
    };
    Rect::from_center_size(container.center(), Vec2::new(w, h))
}

#[allow(clippy::too_many_arguments)]
pub fn show_stage_viewport(
    ui: &mut Ui,
    id_salt: &str,
    label_badge: &str,
    badge_accent: Color32,
    texture: Option<&TextureHandle>,
    scene: Option<&Scene>,
    // Proporção do canvas horizontal (largura / altura) vinda de `VideoSettings` base.
    horizontal_aspect: f32,
    vertical: bool,
    editable: bool,
    selected_id: Option<&str>,
    capture_statuses: &HashMap<String, CaptureStatus>,
    interaction: &mut StageInteraction,
    actions: &mut Vec<StageAction>,
) {
    let prism = ui.ctx().prism_theme();
    // Cor de seleção: o destaque do tema, ou um neutro quando ele se confundiria com o TALLY.
    let sel_col = theme::selection_color(&prism);
    let avail = ui.available_rect_before_wrap();
    let aspect = if vertical {
        9.0 / 16.0
    } else {
        horizontal_aspect.max(0.1)
    };
    let stage_rect = fit_aspect_rect(avail.shrink2(Vec2::new(10.0, 10.0)), aspect);

    let resp = ui.allocate_rect(
        avail,
        if editable {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        },
    );
    let painter = ui.painter().clone();

    // Moldura 3D glassmorphism (`egui-prismglass`) ao redor do monitor broadcast
    let bezel_rect = stage_rect.expand(5.0);
    let bezel_tokens = prism
        .surface(GlassElevation::Elevated)
        .with_corner_radius((prism.radius.lg * prism.radius_scale).clamp(6.0, 20.0));
    paint_glass_surface(&painter, bezel_rect, &bezel_tokens);

    // Fundo escuro de referência do monitor de vídeo
    let well_cr = CornerRadius::same(((bezel_tokens.corner_radius - 4.0).max(4.0)) as u8);
    painter.rect_filled(stage_rect, well_cr, theme::media_well_fill(&prism));

    // Textura GPU ao vivo do compositor Rust
    if let Some(tex) = texture {
        painter.image(
            tex.id(),
            stage_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    }

    // Linha hairline sutil enquadrando a área útil de vídeo
    painter.rect_stroke(
        stage_rect,
        CornerRadius::same(4),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 18)),
        StrokeKind::Inside,
    );

    let mut visible_items: Vec<&SceneItem> = scene
        .map(|sc| {
            let mut list: Vec<&SceneItem> = sc
                .items
                .iter()
                .filter(|it| {
                    scene_groups::effective_visible(sc, it)
                        && it.source_type != SourceType::AudioInput
                        && it.source_type != SourceType::AudioOutput
                        && if vertical {
                            it.show_on_vertical
                        } else {
                            it.show_on_horizontal
                        }
                })
                .collect();
            list.sort_by_key(|it| tf_of(it, vertical).z_index);
            list
        })
        .unwrap_or_default();

    // Trava efetiva: item travado ou grupo travado.
    let is_locked =
        |it: &SceneItem| scene.map_or(it.locked, |sc| scene_groups::effective_locked(sc, it));
    let all_items: &[SceneItem] = scene.map_or(&[], |sc| sc.items.as_slice());
    let multi_ids: Vec<String> = interaction.multi_ids.clone();
    let multi = multi_ids.len() > 1;

    // Alças do grupo (seleção múltipla): só com todos os membros visíveis e destravados.
    let group_sel: Option<GroupSel> = if multi {
        let members: Vec<&SceneItem> = visible_items
            .iter()
            .copied()
            .filter(|it| multi_ids.contains(&it.id))
            .collect();
        let aspect_px = stage_rect.width() / stage_rect.height().max(1.0);
        if members.is_empty() || members.iter().any(|it| is_locked(it)) {
            None
        } else {
            scene_groups::group_bounds(members.iter().map(|it| tf_of(it, vertical)), aspect_px).map(
                |bounds| GroupSel {
                    bounds,
                    members: members
                        .iter()
                        .map(|it| (it.id.clone(), tf_of(it, vertical).clone()))
                        .collect(),
                },
            )
        }
    } else {
        None
    };

    let has_any_visual_source = visible_items.iter().any(|it| match it.source_type {
        SourceType::ColorSource | SourceType::TextSource | SourceType::BrowserSource => true,
        _ => {
            capture_key_for_item(it)
                .and_then(|k| capture_statuses.get(&k))
                .copied()
                == Some(CaptureStatus::Ok)
        }
    });

    // Só exibe prompt vazio se a CENA INTEIRA não tiver nenhuma fonte visual ativa
    if editable && !has_any_visual_source && visible_items.is_empty() {
        let card_w = (stage_rect.width() - 32.0).clamp(240.0, 350.0);
        let card_rect = Rect::from_center_size(stage_rect.center(), Vec2::new(card_w, 134.0));
        let mut child_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(card_rect)
                .id_salt((id_salt, "empty_stage")),
        );
        GlassCard::new()
            .elevation(GlassElevation::Floating)
            .padding(egui::Margin::symmetric(18, 14))
            .fill_width(true)
            .show(&mut child_ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(tr("Cena vazia"))
                            .size(15.5)
                            .semibold()
                            .color(prism.palette.text_primary),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(tr("Adicione uma tela ou janela nativa para começar"))
                            .size(11.8)
                            .color(prism.palette.text_secondary),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let btn_group_w = 248.0;
                        let pad = ((ui.available_width() - btn_group_w) * 0.5).max(0.0);
                        ui.add_space(pad);
                        if theme::tally_button(ui, tr("+ Captura de tela")).clicked() {
                            actions.push(StageAction::OpenPickerForNewScreen);
                        }
                        if ui
                            .add(
                                GlassButton::secondary(tr("+ Janela"))
                                    .pill(true)
                                    .min_size(Vec2::new(88.0, 32.0)),
                            )
                            .clicked()
                        {
                            actions.push(StageAction::OpenPickerForNewWindow);
                        }
                    });
                });
            });
    }

    // Rótulo do viewport (PROGRAMA / PRÉVIA / 9:16) no canto superior direito, para não
    // colidir com o rótulo da fonte selecionada (que fica à esquerda).
    {
        let f = theme::font(ui, 10.0, egui_prismglass::FontWeight::Semibold);
        let w = painter
            .layout_no_wrap(label_badge.to_owned(), f, Color32::WHITE)
            .size()
            .x
            + 24.0;
        let anchor = Pos2::new(stage_rect.right() - w - 8.0, stage_rect.top() + 8.0);
        // Fora do ar o chamador passa o destaque do tema; ele vira a cor de seleção segura.
        // O vermelho TALLY (ao vivo) passa intacto.
        let badge_dot = if badge_accent == prism.palette.accent {
            sel_col
        } else {
            badge_accent
        };
        theme::paint_viewport_tag(&painter, ui, anchor, label_badge, badge_dot);
    }

    if !editable {
        return;
    }

    let to_rel = |p: Pos2| -> Pos2 {
        Pos2::new(
            (p.x - stage_rect.left()) / stage_rect.width().max(1.0),
            (p.y - stage_rect.top()) / stage_rect.height().max(1.0),
        )
    };

    let to_rel_point = |p: Pos2| -> (f32, f32) {
        let r = to_rel(p);
        (r.x, r.y)
    };

    let hit_test = |pos: Pos2, items: &[&SceneItem]| -> Option<String> {
        for it in items.iter().rev() {
            let tf = tf_of(it, vertical);
            let r = item_rect_in_stage(stage_rect, tf);
            if rotated_contains(r, rotation_of(tf), pos) {
                return Some(it.id.clone());
            }
        }
        None
    };

    if interaction.drag.is_none() {
        interaction.hover_id = resp
            .hover_pos()
            .filter(|p| stage_rect.contains(*p))
            .and_then(|p| hit_test(p, &visible_items));
    }

    // Início de arrasto (alça de redimensionamento ou corpo da fonte)
    if resp.drag_started_by(egui::PointerButton::Primary) {
        if let Some(pointer) =
            ui.input(|i| i.pointer.press_origin().or_else(|| i.pointer.hover_pos()))
        {
            let mut started_handle = false;
            if let Some(sel_id) = selected_id.filter(|_| !multi) {
                if let Some(sel_item) = visible_items.iter().find(|it| it.id == sel_id) {
                    if !is_locked(sel_item) {
                        let tf = tf_of(sel_item, vertical);
                        let deg = rotation_of(tf);
                        let r = item_rect_in_stage(stage_rect, tf);
                        if rotate_handle_pos(r, deg).distance(pointer) <= 12.0 {
                            interaction.drag = Some(DragOp::Rotate {
                                item_id: sel_item.id.clone(),
                                center: r.center(),
                                start_pointer_deg: (pointer - r.center()).angle().to_degrees(),
                                start_rot: deg,
                                orig: tf.clone(),
                            });
                            started_handle = true;
                        }
                        let corners = [
                            CornerHandle::Nw,
                            CornerHandle::Ne,
                            CornerHandle::Sw,
                            CornerHandle::Se,
                        ];
                        for corner in corners {
                            if started_handle {
                                break;
                            }
                            if corner_pos_rotated(r, corner, deg).distance(pointer) <= 12.0 {
                                let alt = ui.input(|i| i.modifiers.alt);
                                interaction.drag = Some(DragOp::Resize {
                                    item_id: sel_item.id.clone(),
                                    corner,
                                    start_rel: to_rel(pointer),
                                    orig: tf_of(sel_item, vertical).clone(),
                                    crop_mode: alt,
                                });
                                started_handle = true;
                                break;
                            }
                        }
                    }
                }
            }
            // Alças do grupo: rotação e redimensionamento da seleção inteira.
            if let (Some(gsel), false) = (&group_sel, started_handle) {
                let gr = bounds_rect_in_stage(stage_rect, gsel.bounds);
                let first = gsel
                    .members
                    .first()
                    .map(|(id, tf)| (id.clone(), tf.clone()));
                if rotate_handle_pos(gr, 0.0).distance(pointer) <= 12.0 {
                    // Desfazer registrado uma vez, no início do arrasto.
                    if let Some((id, tf)) = first {
                        actions.push(StageAction::UpdateTransform {
                            item_id: id,
                            vertical,
                            transform: tf,
                            commit_undo: true,
                        });
                    }
                    interaction.drag = Some(DragOp::GroupRotate {
                        center_px: gr.center(),
                        center_norm: to_rel_point(gr.center()),
                        start_pointer_deg: (pointer - gr.center()).angle().to_degrees(),
                        members: gsel.members.clone(),
                    });
                    started_handle = true;
                } else {
                    for corner in [
                        CornerHandle::Nw,
                        CornerHandle::Ne,
                        CornerHandle::Sw,
                        CornerHandle::Se,
                    ] {
                        if corner_pos(gr, corner).distance(pointer) <= 12.0 {
                            if let Some((id, tf)) = first {
                                actions.push(StageAction::UpdateTransform {
                                    item_id: id,
                                    vertical,
                                    transform: tf,
                                    commit_undo: true,
                                });
                            }
                            interaction.drag = Some(DragOp::GroupResize {
                                corner,
                                start_rel: to_rel(pointer),
                                from: gsel.bounds,
                                members: gsel.members.clone(),
                            });
                            started_handle = true;
                            break;
                        }
                    }
                }
            }
            if !started_handle && stage_rect.contains(pointer) {
                if let Some(hit_id) = hit_test(pointer, &visible_items) {
                    // Arrastar um membro da seleção de grupo move todos sem desfazer a seleção.
                    let in_multi = multi && multi_ids.contains(&hit_id);
                    if !in_multi {
                        actions.push(StageAction::Select(Some(hit_id.clone())));
                    }
                    if let Some(item) = visible_items.iter().find(|it| it.id == hit_id) {
                        if !is_locked(item) {
                            let others: Vec<(String, SourceTransform)> = if in_multi {
                                all_items
                                    .iter()
                                    .filter(|o| o.id != item.id && multi_ids.contains(&o.id))
                                    .filter(|o| !is_locked(o))
                                    .map(|o| (o.id.clone(), tf_of(o, vertical).clone()))
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            if !others.is_empty() {
                                // Registra o desfazer no início do arrasto (o fim não o repete).
                                actions.push(StageAction::UpdateTransform {
                                    item_id: item.id.clone(),
                                    vertical,
                                    transform: tf_of(item, vertical).clone(),
                                    commit_undo: true,
                                });
                            }
                            interaction.drag = Some(DragOp::Move {
                                item_id: item.id.clone(),
                                start_rel: to_rel(pointer),
                                orig: tf_of(item, vertical).clone(),
                                others,
                            });
                        }
                    }
                } else {
                    actions.push(StageAction::Select(None));
                }
            }
        }
    } else if resp.clicked() {
        if let Some(pointer) = resp.interact_pointer_pos() {
            if stage_rect.contains(pointer) {
                let hit = hit_test(pointer, &visible_items);
                actions.push(StageAction::Select(hit));
            }
        }
    }

    // Atualização durante arrasto
    if resp.dragged_by(egui::PointerButton::Primary) {
        if let (Some(drag), Some(pointer)) = (&interaction.drag, resp.interact_pointer_pos()) {
            let cur_rel = to_rel(pointer);
            let shift = ui.input(|i| i.modifiers.shift);
            match drag {
                DragOp::Rotate {
                    item_id,
                    center,
                    start_pointer_deg,
                    start_rot,
                    orig,
                } => {
                    let cur_deg = (pointer - *center).angle().to_degrees();
                    let mut deg = start_rot + (cur_deg - start_pointer_deg);
                    if shift {
                        deg = (deg / ROTATE_SNAP_DEG).round() * ROTATE_SNAP_DEG;
                    }
                    let mut next = orig.clone();
                    next.rotation_deg = deg.rem_euclid(360.0);
                    actions.push(StageAction::UpdateTransform {
                        item_id: item_id.clone(),
                        vertical,
                        transform: next,
                        commit_undo: false,
                    });
                }
                DragOp::Move {
                    item_id,
                    start_rel,
                    orig,
                    others,
                } => {
                    let dx = cur_rel.x - start_rel.x;
                    let dy = cur_rel.y - start_rel.y;
                    let raw_x = orig.x + dx;
                    let raw_y = orig.y + dy;
                    let x_targets = [
                        (0.0, 0.0),
                        (1.0 - orig.width, 1.0),
                        (0.5 - orig.width * 0.5, 0.5),
                    ];
                    let y_targets = [
                        (0.0, 0.0),
                        (1.0 - orig.height, 1.0),
                        (0.5 - orig.height * 0.5, 0.5),
                    ];
                    let (nx, gx) = snap_axis(raw_x, &x_targets);
                    let (ny, gy) = snap_axis(raw_y, &y_targets);
                    interaction.snap_x = gx;
                    interaction.snap_y = gy;
                    let mut next = orig.clone();
                    next.x = nx;
                    next.y = ny;
                    actions.push(StageAction::UpdateTransform {
                        item_id: item_id.clone(),
                        vertical,
                        transform: next,
                        commit_undo: false,
                    });
                    // Os demais membros seguem o mesmo deslocamento (já com snap aplicado).
                    let (ddx, ddy) = (nx - orig.x, ny - orig.y);
                    for (oid, otf) in others {
                        let mut o_next = otf.clone();
                        o_next.x += ddx;
                        o_next.y += ddy;
                        actions.push(StageAction::UpdateTransform {
                            item_id: oid.clone(),
                            vertical,
                            transform: o_next,
                            commit_undo: false,
                        });
                    }
                }
                DragOp::Resize {
                    item_id,
                    corner,
                    start_rel,
                    orig,
                    crop_mode,
                } => {
                    let (dx, dy) = local_delta(
                        cur_rel.x - start_rel.x,
                        cur_rel.y - start_rel.y,
                        stage_rect,
                        rotation_of(orig),
                    );
                    let mut next = orig.clone();
                    if *crop_mode {
                        let ow = orig.width.max(0.05);
                        let oh = orig.height.max(0.05);
                        match corner {
                            CornerHandle::Nw => {
                                next.crop_left = Some(
                                    (orig.crop_left.unwrap_or(0.0) + dx / ow).clamp(0.0, 0.85),
                                );
                                next.crop_top =
                                    Some((orig.crop_top.unwrap_or(0.0) + dy / oh).clamp(0.0, 0.85));
                            }
                            CornerHandle::Ne => {
                                next.crop_right = Some(
                                    (orig.crop_right.unwrap_or(0.0) - dx / ow).clamp(0.0, 0.85),
                                );
                                next.crop_top =
                                    Some((orig.crop_top.unwrap_or(0.0) + dy / oh).clamp(0.0, 0.85));
                            }
                            CornerHandle::Sw => {
                                next.crop_left = Some(
                                    (orig.crop_left.unwrap_or(0.0) + dx / ow).clamp(0.0, 0.85),
                                );
                                next.crop_bottom = Some(
                                    (orig.crop_bottom.unwrap_or(0.0) - dy / oh).clamp(0.0, 0.85),
                                );
                            }
                            CornerHandle::Se => {
                                next.crop_right = Some(
                                    (orig.crop_right.unwrap_or(0.0) - dx / ow).clamp(0.0, 0.85),
                                );
                                next.crop_bottom = Some(
                                    (orig.crop_bottom.unwrap_or(0.0) - dy / oh).clamp(0.0, 0.85),
                                );
                            }
                        }
                    } else {
                        let aspect_orig = (orig.width / orig.height.max(0.02)).max(0.05);
                        let (mut nx, mut ny) = (orig.x, orig.y);
                        let (nw, nh);
                        match corner {
                            CornerHandle::Se => {
                                nw = (orig.width + dx).max(0.05);
                                nh = if shift {
                                    (orig.height + dy).max(0.05)
                                } else {
                                    nw / aspect_orig
                                };
                            }
                            CornerHandle::Sw => {
                                nw = (orig.width - dx).max(0.05);
                                nh = if shift {
                                    (orig.height + dy).max(0.05)
                                } else {
                                    nw / aspect_orig
                                };
                                nx = orig.x + (orig.width - nw);
                            }
                            CornerHandle::Ne => {
                                nw = (orig.width + dx).max(0.05);
                                nh = if shift {
                                    (orig.height - dy).max(0.05)
                                } else {
                                    nw / aspect_orig
                                };
                                ny = orig.y + (orig.height - nh);
                            }
                            CornerHandle::Nw => {
                                nw = (orig.width - dx).max(0.05);
                                nh = if shift {
                                    (orig.height - dy).max(0.05)
                                } else {
                                    nw / aspect_orig
                                };
                                nx = orig.x + (orig.width - nw);
                                ny = orig.y + (orig.height - nh);
                            }
                        }
                        next.x = nx;
                        next.y = ny;
                        next.width = nw;
                        next.height = nh;
                    }
                    actions.push(StageAction::UpdateTransform {
                        item_id: item_id.clone(),
                        vertical,
                        transform: next,
                        commit_undo: false,
                    });
                }
                DragOp::GroupRotate {
                    center_px,
                    center_norm,
                    start_pointer_deg,
                    members,
                } => {
                    let cur_deg = (pointer - *center_px).angle().to_degrees();
                    let mut delta = cur_deg - start_pointer_deg;
                    if shift {
                        delta = (delta / ROTATE_SNAP_DEG).round() * ROTATE_SNAP_DEG;
                    }
                    let aspect_px = stage_rect.width() / stage_rect.height().max(1.0);
                    for (oid, otf) in members {
                        let next =
                            scene_groups::rotate_member_about(otf, *center_norm, delta, aspect_px);
                        actions.push(StageAction::UpdateTransform {
                            item_id: oid.clone(),
                            vertical,
                            transform: next,
                            commit_undo: false,
                        });
                    }
                }
                DragOp::GroupResize {
                    corner,
                    start_rel,
                    from,
                    members,
                } => {
                    let dx = cur_rel.x - start_rel.x;
                    let dy = cur_rel.y - start_rel.y;
                    // Quais bordas acompanham o ponteiro (a oposta fica ancorada).
                    let (left_moves, top_moves) = match corner {
                        CornerHandle::Nw => (true, true),
                        CornerHandle::Ne => (false, true),
                        CornerHandle::Sw => (true, false),
                        CornerHandle::Se => (false, false),
                    };
                    let (l, r) = if left_moves {
                        (from.x + dx, from.x + from.w)
                    } else {
                        (from.x, from.x + from.w + dx)
                    };
                    let (t, b) = if top_moves {
                        (from.y + dy, from.y + from.h)
                    } else {
                        (from.y, from.y + from.h + dy)
                    };
                    // Mesma regra dos itens: Shift solta a proporção.
                    let aspect_orig = (from.w / from.h.max(0.02)).max(0.05);
                    let nw = (r - l).max(0.02);
                    let nh = if shift {
                        (b - t).max(0.02)
                    } else {
                        nw / aspect_orig
                    };
                    let nx = if left_moves {
                        from.x + from.w - nw
                    } else {
                        from.x
                    };
                    let ny = if top_moves {
                        from.y + from.h - nh
                    } else {
                        from.y
                    };
                    let to = scene_groups::Bounds {
                        x: nx,
                        y: ny,
                        w: nw,
                        h: nh,
                    };
                    let tfs: Vec<SourceTransform> =
                        members.iter().map(|(_, tf)| tf.clone()).collect();
                    let moved = scene_groups::fit_group_to_box(&tfs, *from, to);
                    for ((oid, _), next) in members.iter().zip(moved) {
                        actions.push(StageAction::UpdateTransform {
                            item_id: oid.clone(),
                            vertical,
                            transform: next,
                            commit_undo: false,
                        });
                    }
                }
            }
        }
    }

    if resp.drag_stopped() {
        if let Some(drag) = interaction.drag.take() {
            // Alças do grupo já aplicaram o valor final durante o arrasto.
            let end = match drag {
                DragOp::Move {
                    item_id, others, ..
                } => {
                    let g = !others.is_empty();
                    Some((item_id, g))
                }
                DragOp::Resize { item_id, .. } | DragOp::Rotate { item_id, .. } => {
                    Some((item_id, false))
                }
                DragOp::GroupRotate { .. } | DragOp::GroupResize { .. } => None,
            };
            if let Some((item_id, group_move)) = end {
                if let Some(it) = visible_items.iter().find(|i| i.id == item_id) {
                    actions.push(StageAction::UpdateTransform {
                        item_id,
                        vertical,
                        transform: tf_of(it, vertical).clone(),
                        commit_undo: !group_move,
                    });
                }
            }
        }
        interaction.snap_x = None;
        interaction.snap_y = None;
    }

    // Setas do teclado movem a fonte selecionada (1 px do canvas; Shift = 10 px).
    // Só atua com o ponteiro sobre o palco e sem campo de texto em foco.
    if resp.hovered() && interaction.drag.is_none() && !ui.ctx().egui_wants_keyboard_input() {
        if let Some(sel_id) = selected_id {
            if let Some(sel_item) = visible_items.iter().find(|it| it.id == sel_id) {
                if !is_locked(sel_item) {
                    let (cw, ch) = if vertical {
                        (CANVAS_V.0 as f32, CANVAS_V.1 as f32)
                    } else {
                        (CANVAS_H.0 as f32, CANVAS_H.1 as f32)
                    };
                    let step = if ui.input(|i| i.modifiers.shift) {
                        10.0
                    } else {
                        1.0
                    };
                    let (mut ddx, mut ddy) = (0.0f32, 0.0f32);
                    ui.input(|i| {
                        if i.key_pressed(egui::Key::ArrowLeft) {
                            ddx -= step;
                        }
                        if i.key_pressed(egui::Key::ArrowRight) {
                            ddx += step;
                        }
                        if i.key_pressed(egui::Key::ArrowUp) {
                            ddy -= step;
                        }
                        if i.key_pressed(egui::Key::ArrowDown) {
                            ddy += step;
                        }
                    });
                    if ddx != 0.0 || ddy != 0.0 {
                        // Com seleção múltipla (grupo), move todos os membros desbloqueados juntos.
                        let targets: Vec<&SceneItem> = if multi {
                            all_items
                                .iter()
                                .filter(|i| multi_ids.contains(&i.id) && !is_locked(i))
                                .collect()
                        } else {
                            vec![sel_item]
                        };
                        for (idx, it) in targets.into_iter().enumerate() {
                            let mut next = tf_of(it, vertical).clone();
                            next.x += ddx / cw;
                            next.y += ddy / ch;
                            actions.push(StageAction::UpdateTransform {
                                item_id: it.id.clone(),
                                vertical,
                                transform: next,
                                commit_undo: idx == 0,
                            });
                        }
                    }
                }
            }
        }
    }

    // Menu de contexto (botão direito)
    resp.context_menu(|ui| {
        if ui
            .button(crate::native_ui::i18n::tr("Abrir projetor"))
            .clicked()
        {
            actions.push(StageAction::OpenProjector(id_salt.to_string()));
            ui.close();
        }
        if ui
            .button(crate::native_ui::i18n::tr("Abrir projetor de cena"))
            .clicked()
        {
            actions.push(StageAction::OpenSceneProjector(id_salt.to_string()));
            ui.close();
        }
        ui.separator();
        let target_id = interaction
            .hover_id
            .clone()
            .or_else(|| selected_id.map(str::to_string));
        if let Some(tid) = target_id {
            if let Some(item) = visible_items.iter().find(|it| it.id == tid) {
                ui.label(
                    RichText::new(&item.name)
                        .semibold()
                        .color(prism.palette.text_primary),
                );
                ui.separator();
                if matches!(
                    item.source_type,
                    SourceType::ScreenCapture | SourceType::WindowCapture
                ) && ui.button(tr("Trocar tela / janela…")).clicked()
                {
                    actions.push(StageAction::OpenPickerForItem(tid.clone()));
                    ui.close();
                }
                if ui.button(tr("Tela cheia (100%)")).clicked() {
                    actions.push(StageAction::FillCanvas {
                        item_id: tid.clone(),
                        vertical,
                    });
                    ui.close();
                }
                if ui.button(tr("Centralizar no palco")).clicked() {
                    actions.push(StageAction::CenterCanvas {
                        item_id: tid.clone(),
                        vertical,
                    });
                    ui.close();
                }
                ui.separator();
                if ui.button(tr("Trazer para frente")).clicked() {
                    actions.push(StageAction::BringForward(tid.clone()));
                    ui.close();
                }
                if ui.button(tr("Enviar para trás")).clicked() {
                    actions.push(StageAction::SendBackward(tid.clone()));
                    ui.close();
                }
                let lock_txt = if is_locked(item) {
                    tr("Destravar posição")
                } else {
                    tr("Travar posição")
                };
                if ui.button(lock_txt).clicked() {
                    actions.push(StageAction::ToggleLock(tid.clone()));
                    ui.close();
                }
                ui.separator();
                if ui
                    .button(RichText::new(tr("Remover fonte")).color(theme::SPEC_RED))
                    .clicked()
                {
                    actions.push(StageAction::RemoveItem(tid));
                    ui.close();
                }
            }
        } else {
            if ui.button(tr("+ Adicionar captura de tela…")).clicked() {
                actions.push(StageAction::OpenPickerForNewScreen);
                ui.close();
            }
            if ui.button(tr("+ Adicionar captura de janela…")).clicked() {
                actions.push(StageAction::OpenPickerForNewWindow);
                ui.close();
            }
        }
    });

    // Guias magnéticas de snap (accent do tema / turquesa espectral)
    if let Some(gx) = interaction.snap_x {
        let x = stage_rect.left() + gx * stage_rect.width();
        painter.line_segment(
            [
                Pos2::new(x, stage_rect.top()),
                Pos2::new(x, stage_rect.bottom()),
            ],
            Stroke::new(1.3_f32, prism.palette.accent),
        );
    }
    if let Some(gy) = interaction.snap_y {
        let y = stage_rect.top() + gy * stage_rect.height();
        painter.line_segment(
            [
                Pos2::new(stage_rect.left(), y),
                Pos2::new(stage_rect.right(), y),
            ],
            Stroke::new(1.3_f32, prism.palette.accent),
        );
    }

    // Contorno de hover
    if let Some(ref hid) = interaction.hover_id {
        if Some(hid.as_str()) != selected_id {
            if let Some(it) = visible_items.iter().find(|i| &i.id == hid) {
                let tf = tf_of(it, vertical);
                let r = item_rect_in_stage(stage_rect, tf);
                painter.add(rotated_outline(
                    r,
                    rotation_of(tf),
                    Stroke::new(1.2_f32, sel_col.gamma_multiply(0.7)),
                ));
            }
        }
    }

    // Contorno dos demais membros da seleção múltipla (grupo)
    if multi {
        for it in visible_items
            .iter()
            .filter(|it| multi_ids.contains(&it.id) && Some(it.id.as_str()) != selected_id)
        {
            let tf = tf_of(it, vertical);
            let r = item_rect_in_stage(stage_rect, tf);
            painter.add(rotated_outline(
                r,
                rotation_of(tf),
                Stroke::new(1.2_f32, sel_col.gamma_multiply(0.7)),
            ));
        }
    }

    // Caixa do grupo (seleção múltipla) com alças de redimensionamento e rotação
    if let Some(gsel) = &group_sel {
        let gr = bounds_rect_in_stage(stage_rect, gsel.bounds);
        let accent = sel_col;
        painter.add(rotated_outline(gr, 0.0, Stroke::new(1.6_f32, accent)));
        let rot_handle = rotate_handle_pos(gr, 0.0);
        painter.line_segment(
            [Pos2::new(gr.center().x, gr.top()), rot_handle],
            Stroke::new(1.4_f32, accent),
        );
        painter.circle(
            rot_handle,
            6.0,
            Color32::WHITE,
            Stroke::new(1.4_f32, accent),
        );
        for corner in [
            CornerHandle::Nw,
            CornerHandle::Ne,
            CornerHandle::Sw,
            CornerHandle::Se,
        ] {
            let hr = Rect::from_center_size(corner_pos(gr, corner), Vec2::splat(9.5));
            painter.rect_filled(hr, CornerRadius::same(3), Color32::WHITE);
            painter.rect_stroke(
                hr,
                CornerRadius::same(3),
                Stroke::new(1.4_f32, accent),
                StrokeKind::Outside,
            );
        }
    }

    // Seleção ativa + 4 alças de redimensionamento
    if let Some(sel_id) = selected_id {
        if let Some(sel_item) = visible_items.iter().find(|it| it.id == sel_id) {
            let tf = tf_of(sel_item, vertical);
            let deg = rotation_of(tf);
            let r = item_rect_in_stage(stage_rect, tf);
            let is_missing = capture_key_for_item(sel_item)
                .and_then(|k| capture_statuses.get(&k))
                .copied()
                == Some(CaptureStatus::Missing);
            let border_col = if is_locked(sel_item) {
                prism.palette.text_secondary
            } else if is_missing {
                theme::SPEC_RED
            } else {
                sel_col
            };
            let on_border = {
                let [r8, g8, b8, _] = border_col.to_srgba_unmultiplied();
                let luma = 0.2126 * f32::from(r8) + 0.7152 * f32::from(g8) + 0.0722 * f32::from(b8);
                if luma > 160.0 {
                    Color32::from_rgb(14, 15, 16)
                } else {
                    Color32::WHITE
                }
            };

            painter.add(rotated_outline(r, deg, Stroke::new(1.8_f32, border_col)));

            let mut tag = sel_item.name.clone();
            if is_locked(sel_item) {
                tag.push_str(&format!(" · {}", tr("travada")));
            } else if is_missing {
                tag.push_str(&format!(" · {}", tr("janela fechada")));
            }
            let tag_font = theme::font(ui, 11.0, egui_prismglass::FontWeight::Medium);
            let tag_galley = painter.layout_no_wrap(tag.clone(), tag_font.clone(), Color32::WHITE);
            let tag_w = (tag_galley.size().x + 16.0).clamp(56.0, 260.0);
            let tag_y = if r.top() - 24.0 > stage_rect.top() {
                r.top() - 24.0
            } else {
                r.top() + 5.0
            };
            let tag_rect =
                Rect::from_min_size(Pos2::new(r.left() + 3.0, tag_y), Vec2::new(tag_w, 20.0));
            painter.rect_filled(tag_rect, CornerRadius::same(6), border_col);
            painter.text(
                tag_rect.center(),
                Align2::CENTER_CENTER,
                tag,
                tag_font,
                on_border,
            );

            if !is_locked(sel_item) && !multi {
                // Haste e alça de rotação acima do topo do item
                let top_mid = rotate_about(r.center(), Pos2::new(r.center().x, r.top()), deg);
                let rot_handle = rotate_handle_pos(r, deg);
                painter.line_segment([top_mid, rot_handle], Stroke::new(1.4_f32, border_col));
                painter.circle(
                    rot_handle,
                    6.0,
                    Color32::WHITE,
                    Stroke::new(1.4_f32, border_col),
                );

                for corner in [
                    CornerHandle::Nw,
                    CornerHandle::Ne,
                    CornerHandle::Sw,
                    CornerHandle::Se,
                ] {
                    let cp = corner_pos_rotated(r, corner, deg);
                    let hr = Rect::from_center_size(cp, Vec2::splat(9.5));
                    painter.rect_filled(hr, CornerRadius::same(3), Color32::WHITE);
                    painter.rect_stroke(
                        hr,
                        CornerRadius::same(3),
                        Stroke::new(1.4_f32, border_col),
                        StrokeKind::Outside,
                    );
                }
            }
        }
    }

    visible_items.clear();
}

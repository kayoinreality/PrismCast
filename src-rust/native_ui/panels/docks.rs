//! Docks de Cenas, Fontes e Mixer de Áudio + modal de filtros DSP.

#[allow(unused_imports)]
use super::*;
use crate::native_ui::layout::{self, DockAction, DockArea, DockDrag};
use crate::native_ui::GroupAction;
use crate::protocol::{DockId, SceneGroup};
use egui::{Color32, Sense};

// ------------------------------------------------------------------ Dock: Cenas

/// Alça de arraste e menu ⋯ do cabeçalho de um dock (também usados pela barra lateral).
///
/// Arrastar a alça move o dock para a faixa inferior ou para a barra lateral (soltar sobre a
/// área destacada). O menu tem as mesmas ações em forma de lista.
pub(crate) fn dock_actions(app: &mut PrismCastNativeApp, ui: &mut Ui, id: DockId) {
    let ctx = ui.ctx().clone();
    let prism = ctx.prism_theme();
    let color = prism.palette.text_muted;

    // Layout direita-para-esquerda: o menu é o item mais à direita, a alça fica à esquerda dele.
    let menu = ui.allocate_response(Vec2::new(22.0, 22.0), Sense::click());
    paint_grip(ui, menu.rect, color, 1, 3, 2.0);
    let menu = menu.on_hover_text(tr("Opções do dock"));
    let layout = app.settings.ui_appearance.dock_layout.clone();
    let mut action: Option<DockAction> = None;
    theme::show_glass_popup(&menu, |ui| {
        ui.set_min_width(210.0);
        let (area_label, target) = match layout.area_of(id) {
            Some(DockArea::Bottom) => (tr("Mover para a barra lateral"), DockArea::Right),
            _ => (tr("Mover para o dock inferior"), DockArea::Bottom),
        };
        if layout.area_of(id).is_some() && menu_entry(ui, Icon::Swap, area_label) {
            action = Some(DockAction::ToArea(target));
        }
        let list = match layout.area_of(id) {
            Some(DockArea::Bottom) => &layout.bottom,
            _ => &layout.right,
        };
        let pos = list.iter().position(|d| *d == id).unwrap_or(0);
        if pos > 0 && menu_entry(ui, Icon::ChevronLeft, tr("Mover para a esquerda")) {
            action = Some(DockAction::Order(-1));
        }
        if pos + 1 < list.len() && menu_entry(ui, Icon::ChevronRight, tr("Mover para a direita")) {
            action = Some(DockAction::Order(1));
        }
        if menu_entry(ui, Icon::EyeOff, tr("Ocultar")) {
            action = Some(DockAction::Hide);
        }
    });
    if let Some(a) = action {
        app.settings.ui_appearance.dock_layout.apply(id, a);
        app.persist_appearance();
    }

    // Alça de arraste: o estado fica em `layout::drag_*` e é resolvido ao soltar (em studio.rs).
    let grip = ui.allocate_response(Vec2::new(14.0, 22.0), Sense::drag());
    paint_grip(ui, grip.rect, color, 2, 3, 1.6);
    let grip = grip
        .on_hover_cursor(egui::CursorIcon::Grab)
        .on_hover_text(tr("Arraste para mover o dock"));
    if grip.drag_started() {
        layout::drag_set(
            &ctx,
            Some(DockDrag {
                id,
                pos: ctx.input(|i| i.pointer.latest_pos()),
            }),
        );
    } else if grip.dragged() {
        if let Some(mut drag) = layout::drag_get(&ctx).filter(|d| d.id == id) {
            drag.pos = ctx.input(|i| i.pointer.latest_pos());
            layout::drag_set(&ctx, Some(drag));
        }
    }
}

/// Pontos de uma alça (cols x rows), centrados em `rect`.
fn paint_grip(ui: &Ui, rect: egui::Rect, color: Color32, cols: usize, rows: usize, r: f32) {
    let painter = ui.painter();
    let gap = 4.0;
    let total_w = gap * (cols as f32 - 1.0).max(0.0);
    let total_h = gap * (rows as f32 - 1.0);
    let origin = rect.center() - Vec2::new(total_w / 2.0, total_h / 2.0);
    for c in 0..cols {
        for rr in 0..rows {
            let p = origin + Vec2::new(c as f32 * gap, rr as f32 * gap);
            painter.circle_filled(p, r, color);
        }
    }
}

pub(crate) fn transition_combo(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    theme::GlassCombo::from_id_salt("transition_combo")
        .width(104.0)
        .selected_text(transition_label(app.settings.scenes.transition_type))
        .show_ui(ui, |ui| {
            for t in [
                TransitionType::Cut,
                TransitionType::Fade,
                TransitionType::FadeToBlack,
                TransitionType::Slide,
                TransitionType::Stinger,
                TransitionType::LumaWipe,
                TransitionType::CustomShader,
            ] {
                if ui
                    .selectable_value(
                        &mut app.settings.scenes.transition_type,
                        t,
                        transition_label(t),
                    )
                    .clicked()
                {
                    app.persist_scenes();
                }
            }
        });
}

// ------------------------------------------------------------------ Linhas de lista (ações no hover)

/// Largura (e altura) de cada espaço de ação no fim de uma linha de lista.
const ROW_SLOT: f32 = 22.0;

/// Ação de ícone no fim de uma linha. `persistent` mantém o ícone sempre visível (estado
/// fora do padrão, como fonte oculta ou travada); os demais só aparecem no hover/seleção.
struct RowBtn {
    icon: Icon,
    tip: &'static str,
    active: bool,
    persistent: bool,
}

/// Revelação das ações de uma linha: `(mostrar, fade 0..=1)`. As ações aparecem quando o
/// mouse está sobre a linha ou quando ela está selecionada. Chame dentro de `list_row`.
fn row_reveal(ui: &Ui, key: &str, selected: bool) -> (bool, f32) {
    let row = ui.max_rect().expand2(Vec2::new(10.0, 0.0));
    let show = selected || ui.rect_contains_pointer(row);
    let id = egui::Id::unique(("row_reveal", key));
    (show, egui_prismglass::animate_hover(ui.ctx(), id, show))
}

/// Botão de ação de uma linha, com fade de opacidade; devolve `true` ao clicar.
fn row_slot(ui: &mut Ui, b: &RowBtn, fade: f32) -> bool {
    let opacity = if b.persistent { 1.0 } else { fade };
    if opacity < 0.04 {
        // Espaço reservado, sem desenhar nem aceitar clique.
        ui.allocate_space(Vec2::splat(ROW_SLOT));
        return false;
    }
    ui.scope(|ui| {
        ui.set_opacity(opacity);
        theme::icon_button_ex(ui, b.icon, b.tip, b.active, ROW_SLOT).clicked()
    })
    .inner
}

/// Desenha as ações no fim da linha (ordem da direita para a esquerda) e devolve o índice da
/// ação clicada e o x máximo que sobra para o nome. Os espaços são fixos a partir da borda
/// direita, então os ícones não pulam ao revelar; só o ponto da reticência do nome muda.
/// `reserve_min` força a reserva dos primeiros espaços; `after` desenha extras (ex.: chip) à
/// esquerda das ações.
fn row_actions(
    ui: &mut Ui,
    btns: &[RowBtn],
    reserve_min: usize,
    show: bool,
    fade: f32,
    after: impl FnOnce(&mut Ui),
) -> (Option<usize>, f32) {
    let full = ui.max_rect();
    let persistent_n = btns.iter().rposition(|b| b.persistent).map_or(0, |i| i + 1);
    let count = if show { btns.len() } else { persistent_n }.max(reserve_min.min(btns.len()));
    let mut clicked = None;
    let out = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(full)
            .layout(Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (i, b) in btns.iter().take(count).enumerate() {
                if row_slot(ui, b, fade) {
                    clicked = Some(i);
                }
            }
            after(ui);
        },
    );
    let used = out.response.rect;
    let left_max = if used.width() > 0.5 {
        used.min.x - 6.0
    } else {
        full.max.x
    };
    (clicked, left_max)
}

/// Área à esquerda das ações onde ficam ícone e nome (nunca invade as ações).
fn row_left_ui(ui: &mut Ui, left_max: f32, add: impl FnOnce(&mut Ui)) {
    let full = ui.max_rect();
    let left = egui::Rect::from_min_max(
        full.min,
        egui::pos2(left_max.max(full.min.x + 24.0), full.max.y),
    );
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(left)
            .layout(Layout::left_to_right(Align::Center)),
        add,
    );
}

/// Nome de linha que trunca com reticências ao faltar espaço (o nome completo vai no tooltip da linha).
fn row_name(ui: &mut Ui, text: egui::RichText) {
    ui.add(
        egui::Label::new(text)
            .truncate()
            .selectable(false)
            .show_tooltip_when_elided(false),
    );
}

pub(crate) fn show_scenes_dock(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let n = app.settings.scenes.scenes.len();
    let row_h = layout::LayoutMetrics::from_ctx(ui.ctx()).row_height();
    let pal = theme::pal(ui);

    theme::dock_header(ui, tr("Cenas"), None, &prism, |ui| {
        dock_actions(app, ui, DockId::Scenes);
        if theme::icon_button(ui, Icon::Plus, tr("Nova cena")).clicked() {
            app.adding_scene = true;
            app.new_scene_name = crate::native_ui::i18n::pick(
                format!("Cena {}", app.settings.scenes.scenes.len() + 1),
                format!("Scene {}", app.settings.scenes.scenes.len() + 1),
            );
        }
    });

    let active_id = app.settings.scenes.active_scene_id.clone();
    let preview_id = app.settings.scenes.preview_scene_id.clone();
    let studio_mode = app.settings.scenes.studio_mode;

    let mut select_scene: Option<String> = None;
    let mut delete_scene: Option<String> = None;
    let mut duplicate_scene: Option<String> = None;
    let mut start_rename: Option<(String, String)> = None;
    let mut scene_move: Option<(usize, usize)> = None;
    let mut commit_rename = false;

    egui::ScrollArea::vertical()
        .id_salt("scenes_scroll")
        .max_height((ui.available_height() - 40.0).max(80.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let mut reorder = theme::ReorderList::default();
            for (idx, scene) in app.settings.scenes.scenes.iter().enumerate() {
                let is_selected = if studio_mode {
                    scene.id == preview_id
                } else {
                    scene.id == active_id
                };
                let is_on_air = scene.id == active_id;
                let renaming = app
                    .renaming_scene
                    .as_ref()
                    .is_some_and(|(id, _)| *id == scene.id);

                let on_air = is_on_air && (studio_mode || app.multistream.active);
                let resp = theme::list_row(ui, is_selected, row_h, None, |ui| {
                    let full = ui.max_rect();
                    // Ponta direita: número da tecla, ou ponto vermelho quando a cena está no ar.
                    let tail = egui::Rect::from_min_max(
                        egui::pos2(full.max.x - 22.0, full.min.y),
                        full.max,
                    );
                    // Lixeira só no hover/seleção, à esquerda da ponta.
                    let (show, fade) = row_reveal(ui, &scene.id, is_selected);
                    let btns: Vec<RowBtn> = if n > 1 {
                        vec![RowBtn {
                            icon: Icon::Trash,
                            tip: tr("Remover cena"),
                            active: false,
                            persistent: false,
                        }]
                    } else {
                        Vec::new()
                    };
                    let actions_rect =
                        egui::Rect::from_min_max(full.min, egui::pos2(tail.min.x, full.max.y));
                    let (clicked, left_max) = ui
                        .scope_builder(egui::UiBuilder::new().max_rect(actions_rect), |ui| {
                            row_actions(ui, &btns, 0, show, fade, |_| {})
                        })
                        .inner;
                    if clicked.is_some() {
                        delete_scene = Some(scene.id.clone());
                    }
                    if on_air {
                        ui.painter()
                            .circle_filled(tail.center(), 3.0, theme::SPEC_RED);
                    } else {
                        ui.painter().text(
                            tail.center(),
                            Align2::CENTER_CENTER,
                            (idx + 1).to_string(),
                            theme::num_font(ui, 10.5, FontWeight::Regular),
                            pal.fg_4,
                        );
                    }
                    row_left_ui(ui, left_max - 4.0, |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        // Miniatura 30×17 (raio 3, borda LINE_2). Sem prévia da cena: retângulo INK_2.
                        let (thumb, _) =
                            ui.allocate_exact_size(egui::vec2(30.0, 17.0), Sense::hover());
                        ui.painter().rect_filled(thumb, 3.0, pal.ink_2);
                        ui.painter().rect_stroke(
                            thumb,
                            3.0,
                            egui::Stroke::new(1.0, pal.line_2),
                            egui::StrokeKind::Inside,
                        );
                        if renaming {
                            if let Some((_, buf)) = app.renaming_scene.as_mut() {
                                let r = ui.add(
                                    egui::TextEdit::singleline(buf)
                                        .desired_width(ui.available_width()),
                                );
                                r.request_focus();
                                if r.lost_focus() {
                                    commit_rename = true;
                                }
                            }
                        } else {
                            row_name(
                                ui,
                                theme::text(
                                    ui,
                                    scene.name.as_str(),
                                    12.5,
                                    if is_selected {
                                        FontWeight::Medium
                                    } else {
                                        FontWeight::Regular
                                    },
                                    if is_selected {
                                        prism.palette.text_primary
                                    } else {
                                        prism.palette.text_secondary
                                    },
                                ),
                            );
                        }
                    });
                });
                reorder.track(idx, &resp);
                theme::glass_context_menu(&resp, |ui| {
                    if ui.button(tr("Duplicar cena")).clicked() {
                        duplicate_scene = Some(scene.id.clone());
                        ui.close();
                    }
                });
                if resp.clicked() {
                    select_scene = Some(scene.id.clone());
                }
                if resp.double_clicked() {
                    start_rename = Some((scene.id.clone(), scene.name.clone()));
                }
                // O nome completo vai no tooltip (a linha trunca com reticências).
                resp.on_hover_text(
                    format!("{}\n", scene.name)
                        + (if idx < 9 {
                            crate::native_ui::i18n::pick(
                                format!(
                                "Clique ou tecle {} para selecionar · duplo clique para renomear",
                                idx + 1
                            ),
                                format!(
                                    "Click or press {} to select · double-click to rename",
                                    idx + 1
                                ),
                            )
                        } else {
                            tr("Clique para selecionar · duplo clique para renomear").to_string()
                        })
                        .as_str()
                        + tr(" · arraste para reordenar"),
                );
            }
            scene_move = reorder.finish(ui, &mut app.reorder_drag, "scenes");

            if app.adding_scene {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut app.new_scene_name)
                            .desired_width(ui.available_width() - 64.0)
                            .hint_text(tr("Nome da cena")),
                    );
                    r.request_focus();
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if (theme::icon_button_ex(ui, Icon::Check, tr("Criar"), true, 26.0).clicked()
                        || enter)
                        && !app.new_scene_name.trim().is_empty()
                    {
                        app.push_undo();
                        let new_id = format!("scene-{}", Uuid::new_v4());
                        app.settings.scenes.scenes.push(Scene {
                            id: new_id.clone(),
                            name: app.new_scene_name.trim().to_string(),
                            items: Vec::new(),
                            created_at: crate::native_ui::now_ms(),
                            transition_override: None,
                            groups: Vec::new(),
                        });
                        if studio_mode {
                            app.settings.scenes.preview_scene_id = new_id;
                        } else {
                            app.settings.scenes.active_scene_id = new_id.clone();
                            app.settings.scenes.preview_scene_id = new_id;
                        }
                        app.new_scene_name.clear();
                        app.adding_scene = false;
                        app.persist_scenes();
                    }
                    if theme::icon_button(ui, Icon::Close, tr("Cancelar")).clicked() || esc {
                        app.adding_scene = false;
                        app.new_scene_name.clear();
                    }
                });
            }
        });

    if let Some((from, to)) = scene_move {
        app.push_undo();
        theme::move_item(&mut app.settings.scenes.scenes, from, to);
        app.persist_scenes();
    }

    if let Some(r) = start_rename {
        app.renaming_scene = Some(r);
    }
    if commit_rename {
        if let Some((id, name)) = app.renaming_scene.take() {
            let name = name.trim().to_string();
            if !name.is_empty() {
                app.push_undo();
                if let Some(sc) = app.settings.scenes.scenes.iter_mut().find(|s| s.id == id) {
                    sc.name = name;
                }
                app.persist_scenes();
            }
        }
    }

    if let Some(id) = select_scene {
        app.select_scene(id);
    }

    if let Some(id) = duplicate_scene {
        duplicate_scene_in_place(app, &id);
    }

    if let Some(id) = delete_scene {
        app.push_undo();
        app.settings.scenes.scenes.retain(|s| s.id != id);
        if app.settings.scenes.active_scene_id == id {
            if let Some(first) = app.settings.scenes.scenes.first() {
                app.settings.scenes.active_scene_id = first.id.clone();
            }
        }
        if app.settings.scenes.preview_scene_id == id {
            app.settings.scenes.preview_scene_id = app.settings.scenes.active_scene_id.clone();
        }
        app.persist_scenes();
    }

    // Rodapé: transição (clicar abre os controles de tipo e duração).
    ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
        transition_footer(app, ui);
        theme::hairline(ui, &prism);
    });
}

/// Rodapé da doca de cenas: ícone e "Transição" em `FG_3`, tipo e duração em mono `FG_2` à direita,
/// numa linha só (reticências se faltar espaço). Clicar abre um popup com tipo e duração.
fn transition_footer(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let pal = theme::pal(ui);
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let label = ui.painter().layout_no_wrap(
            tr("Transição").to_owned(),
            theme::font(ui, 12.0, FontWeight::Regular),
            pal.fg_3,
        );
        let value = format!(
            "{} {} ms",
            transition_label(app.settings.scenes.transition_type),
            app.settings.scenes.transition_duration_ms
        );
        let cy = rect.center().y;
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, egui::CornerRadius::same(8), pal.ink_1);
        }
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + 15.0, cy),
            egui::vec2(14.0, 14.0),
        );
        crate::native_ui::icons::paint_icon(ui.painter(), icon_rect, Icon::Swap, pal.fg_3);
        ui.painter().galley(
            egui::pos2(rect.left() + 28.0, cy - label.size().y * 0.5),
            label.clone(),
            pal.fg_3,
        );
        // Valor à direita, truncado com reticências quando o dock está estreito.
        let budget = (rect.width() - 28.0 - label.size().x - 24.0).max(40.0);
        let mut job = egui::text::LayoutJob::simple_singleline(
            value,
            theme::num_font(ui, 11.5, FontWeight::Regular),
            pal.fg_2,
        );
        job.wrap.max_width = budget;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        job.wrap.overflow_character = Some('…');
        let value_g = ui.painter().layout_job(job);
        let pos = egui::pos2(
            rect.right() - 8.0 - value_g.size().x,
            cy - value_g.size().y * 0.5,
        );
        ui.painter().galley(pos, value_g, pal.fg_2);
    }
    theme::show_glass_popup(&resp, |ui| {
        ui.set_min_width(240.0);
        ui.label(theme::text(
            ui,
            tr("Transição entre cenas"),
            11.5,
            FontWeight::Medium,
            pal.fg_3,
        ));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(theme::text(
                ui,
                tr("Tipo"),
                12.0,
                FontWeight::Regular,
                pal.fg_2,
            ));
            transition_combo(app, ui);
        });
        ui.horizontal(|ui| {
            ui.label(theme::text(
                ui,
                tr("Duração"),
                12.0,
                FontWeight::Regular,
                pal.fg_2,
            ));
            if ui
                .add(
                    egui::DragValue::new(&mut app.settings.scenes.transition_duration_ms)
                        .range(50..=3000)
                        .speed(25)
                        .suffix(" ms"),
                )
                .changed()
            {
                app.persist_scenes();
            }
        });
    });
}

// ------------------------------------------------------------------ Dock: Fontes

/// Linha da lista de fontes: cabeçalho de grupo ou item (com recuo quando pertence a um grupo aberto).
enum SourceRow {
    Group(SceneGroup),
    Item { idx: usize, indent: bool },
}

/// Cópia profunda da cena `id` logo após a original: ids novos para a cena e os itens, e
/// grupos reassociados (`remap_for_duplicate`). A cópia não fica ativa.
fn duplicate_scene_in_place(app: &mut PrismCastNativeApp, id: &str) {
    let Some(pos) = app.settings.scenes.scenes.iter().position(|s| s.id == id) else {
        return;
    };
    app.push_undo();
    let mut copy = app.settings.scenes.scenes[pos].clone();
    copy.id = format!("scene-{}", Uuid::new_v4());
    copy.name = crate::native_ui::i18n::pick(
        format!("{} (cópia)", copy.name),
        format!("{} (copy)", copy.name),
    );
    copy.created_at = crate::native_ui::now_ms();
    for item in &mut copy.items {
        item.id = format!("item-{}", Uuid::new_v4());
    }
    crate::scene_groups::remap_for_duplicate(&mut copy);
    app.settings.scenes.scenes.insert(pos + 1, copy);
    app.persist_scenes();
}

pub(crate) fn show_sources_dock(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let row_h = layout::LayoutMetrics::from_ctx(ui.ctx()).row_height();
    let scene_name = app
        .editing_scene()
        .map(|s| s.name.clone())
        .unwrap_or_default();
    let pal = theme::pal(ui);

    let mut open_add_menu = None;
    theme::dock_header(
        ui,
        &format!("{} · {}", tr("Fontes"), scene_name),
        None,
        &prism,
        |ui| {
            dock_actions(app, ui, DockId::Sources);
            let r = theme::icon_button(ui, Icon::Plus, tr("Adicionar fonte"));
            open_add_menu = Some(r);
        },
    );
    if let Some(r) = open_add_menu {
        theme::show_glass_popup(&r, |ui| {
            ui.set_min_width(190.0);
            add_source_menu(app, ui);
        });
    }

    let (items_snapshot, groups): (Vec<SceneItem>, Vec<SceneGroup>) = app
        .editing_scene()
        .map(|sc| {
            let mut v = sc.items.clone();
            v.sort_by_key(|it| std::cmp::Reverse(it.transform.z_index));
            (v, sc.groups.clone())
        })
        .unwrap_or_default();
    let group_of = |it: &SceneItem| -> Option<SceneGroup> {
        let gid = it.group_id.as_deref()?;
        groups.iter().find(|g| g.id == gid).cloned()
    };

    // Ordem de exibição: itens soltos e grupos (no lugar do membro mais alto); membros sob o cabeçalho.
    let mut rows: Vec<SourceRow> = Vec::new();
    let mut emitted: Vec<String> = Vec::new();
    for (idx, it) in items_snapshot.iter().enumerate() {
        match group_of(it) {
            None => rows.push(SourceRow::Item { idx, indent: false }),
            Some(g) => {
                if !emitted.contains(&g.id) {
                    emitted.push(g.id.clone());
                    let collapsed = g.collapsed;
                    let gid = g.id.clone();
                    rows.push(SourceRow::Group(g));
                    if !collapsed {
                        for (j, m) in items_snapshot.iter().enumerate() {
                            if m.group_id.as_deref() == Some(gid.as_str()) {
                                rows.push(SourceRow::Item {
                                    idx: j,
                                    indent: true,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    let selection = app.effective_selection();
    let members_of = |gid: &str| -> Vec<String> {
        items_snapshot
            .iter()
            .filter(|m| m.group_id.as_deref() == Some(gid))
            .map(|m| m.id.clone())
            .collect()
    };
    let mut select_id: Option<(String, egui::Modifiers)> = None;
    let mut toggle_vis: Option<String> = None;
    let mut toggle_lock: Option<String> = None;
    let mut remove_id: Option<String> = None;
    let mut move_delta: Option<(String, i32)> = None;
    let mut source_move: Option<(usize, usize)> = None;
    let mut group_actions: Vec<GroupAction> = Vec::new();
    let mut begin_rename: Option<(String, String)> = None;
    let mut ask_delete: Option<String> = None;
    let mut rename_commit = false;
    // Ids dos itens (linhas arrastáveis) na ordem exibida.
    let mut item_rows: Vec<String> = Vec::new();

    egui::ScrollArea::vertical()
        .id_salt("sources_scroll")
        .max_height((ui.available_height() - 40.0).max(80.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            if items_snapshot.is_empty() {
                theme::empty_state(
                    ui,
                    Icon::Layers,
                    tr("Nenhuma fonte nesta cena"),
                    tr("Adicione uma tela, janela, imagem ou texto."),
                );
            }
            let mut reorder = theme::ReorderList::default();
            for row in rows {
                let (idx, indent) = match row {
                    SourceRow::Group(g) => {
                        let members = members_of(&g.id);
                        let group_selected =
                            !members.is_empty() && members.iter().all(|m| selection.contains(m));
                        let renaming = app
                            .renaming_group
                            .as_ref()
                            .is_some_and(|(id, _)| *id == g.id);
                        let resp =
                            theme::list_row(
                                ui,
                                group_selected,
                                row_h,
                                Some(prism.palette.accent),
                                |ui| {
                                    // Olho/cadeado: sempre visíveis só fora do padrão (oculto/travado), senão no hover.
                                    let (show, fade) = row_reveal(ui, &g.id, group_selected);
                                    let btns = [
                                        RowBtn {
                                            icon: if g.locked { Icon::Lock } else { Icon::Unlock },
                                            tip: tr("Travar / destravar grupo"),
                                            active: g.locked,
                                            persistent: g.locked,
                                        },
                                        RowBtn {
                                            icon: if g.visible { Icon::Eye } else { Icon::EyeOff },
                                            tip: tr("Mostrar / ocultar grupo"),
                                            active: false,
                                            persistent: !g.visible,
                                        },
                                    ];
                                    let (clicked, left_max) =
                                        row_actions(ui, &btns, 0, show, fade, |_| {});
                                    match clicked {
                                        Some(0) => group_actions
                                            .push(GroupAction::ToggleLock(g.id.clone())),
                                        Some(1) => group_actions
                                            .push(GroupAction::ToggleVisible(g.id.clone())),
                                        _ => {}
                                    }
                                    row_left_ui(ui, left_max, |ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        let chev = if g.collapsed {
                                            Icon::ChevronRight
                                        } else {
                                            Icon::ChevronDown
                                        };
                                        if theme::icon_button_ex(
                                            ui,
                                            chev,
                                            tr("Expandir / recolher"),
                                            false,
                                            ROW_SLOT,
                                        )
                                        .clicked()
                                        {
                                            group_actions
                                                .push(GroupAction::ToggleCollapsed(g.id.clone()));
                                        }
                                        let col = if !g.visible {
                                            prism.palette.text_muted
                                        } else {
                                            prism.palette.text_secondary
                                        };
                                        theme::icon(ui, Icon::Folder, 15.0, col);
                                        if renaming {
                                            if let Some((_, buf)) = app.renaming_group.as_mut() {
                                                let r = ui.add(
                                                    egui::TextEdit::singleline(buf)
                                                        .desired_width(ui.available_width()),
                                                );
                                                r.request_focus();
                                                if r.lost_focus() {
                                                    rename_commit = true;
                                                }
                                            }
                                        } else {
                                            row_name(
                                                ui,
                                                theme::text(
                                                    ui,
                                                    format!("{} ({})", g.name, members.len()),
                                                    12.5,
                                                    if group_selected {
                                                        FontWeight::Medium
                                                    } else {
                                                        FontWeight::Regular
                                                    },
                                                    if !g.visible {
                                                        prism.palette.text_muted
                                                    } else {
                                                        prism.palette.text_primary
                                                    },
                                                ),
                                            );
                                        }
                                    });
                                },
                            );
                        if resp.clicked() {
                            group_actions.push(GroupAction::SelectMembers(g.id.clone()));
                        }
                        theme::glass_context_menu(&resp, |ui| {
                            if ui.button(tr("Renomear grupo")).clicked() {
                                begin_rename = Some((g.id.clone(), g.name.clone()));
                                ui.close();
                            }
                            if ui.button(tr("Desagrupar")).clicked() {
                                group_actions.push(GroupAction::Ungroup(g.id.clone()));
                                ui.close();
                            }
                            if ui.button(tr("Remover grupo")).clicked() {
                                ask_delete = Some(g.id.clone());
                                ui.close();
                            }
                        });
                        resp.on_hover_text(format!(
                            "{} ({})\n{}",
                            g.name,
                            members.len(),
                            tr("Clique para selecionar os membros do grupo")
                        ));
                        continue;
                    }
                    SourceRow::Item { idx, indent } => (idx, indent),
                };

                let item = &items_snapshot[idx];
                let selected = selection.contains(&item.id);
                let item_group = group_of(item);
                let status = capture_key_for_item(item)
                    .and_then(|k| app.capture_statuses.get(&k))
                    .copied();
                let is_capture = matches!(
                    item.source_type,
                    SourceType::ScreenCapture | SourceType::WindowCapture
                );
                item_rows.push(item.id.clone());

                let resp = theme::list_row_selected_box(ui, selected, row_h, |ui| {
                    // Lixeira só no hover/seleção; olho e cadeado também ficam visíveis fora do padrão
                    // (fonte oculta/travada). Reordenar é por arraste (e ↑↓ no menu de contexto).
                    let (show, fade) = row_reveal(ui, &item.id, selected);
                    let btns = [
                        RowBtn {
                            icon: Icon::Trash,
                            tip: tr("Remover fonte"),
                            active: false,
                            persistent: false,
                        },
                        RowBtn {
                            icon: if item.locked {
                                Icon::Lock
                            } else {
                                Icon::Unlock
                            },
                            tip: tr("Travar / destravar"),
                            active: item.locked,
                            persistent: item.locked,
                        },
                        RowBtn {
                            icon: if item.visible {
                                Icon::Eye
                            } else {
                                Icon::EyeOff
                            },
                            tip: tr("Mostrar / ocultar"),
                            active: false,
                            persistent: !item.visible,
                        },
                    ];
                    let (clicked, left_max) = row_actions(ui, &btns, 0, show, fade, |_| {});
                    match clicked {
                        Some(0) => remove_id = Some(item.id.clone()),
                        Some(1) => toggle_lock = Some(item.id.clone()),
                        Some(2) => toggle_vis = Some(item.id.clone()),
                        _ => {}
                    }
                    row_left_ui(ui, left_max, |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        if indent {
                            ui.add_space(16.0);
                        }
                        let icon_col = if !item.visible {
                            pal.fg_4
                        } else if selected {
                            pal.fg
                        } else {
                            pal.fg_3
                        };
                        let icon_resp =
                            theme::icon(ui, source_icon(item.source_type), 15.0, icon_col);
                        if is_capture {
                            // Ponto de status da captura no canto do ícone: verde = capturando,
                            // âmbar = janela fechada, vermelho = erro, cinza = conectando.
                            let (col, tip) = match status {
                                Some(CaptureStatus::Ok) => (theme::METER_OK, tr("Capturando")),
                                Some(CaptureStatus::Missing) => {
                                    (theme::SPEC_AMBER, tr("Janela fechada"))
                                }
                                Some(CaptureStatus::Error) => {
                                    (theme::METER_CLIP, tr("Erro de captura"))
                                }
                                _ => (prism.palette.text_muted, tr("Conectando…")),
                            };
                            let c = icon_resp.rect.right_bottom() - Vec2::splat(1.0);
                            ui.painter().circle_filled(c, 5.0, col.gamma_multiply(0.28));
                            ui.painter().circle_filled(c, 3.0, col);
                            icon_resp.on_hover_text(format!(
                                "{}: {}",
                                tr("Status da captura"),
                                tip
                            ));
                        }
                        row_name(
                            ui,
                            theme::text(
                                ui,
                                item.name.as_str(),
                                12.5,
                                if selected {
                                    FontWeight::Medium
                                } else {
                                    FontWeight::Regular
                                },
                                if !item.visible {
                                    pal.fg_4
                                } else if selected {
                                    pal.fg
                                } else {
                                    pal.fg_2
                                },
                            ),
                        );
                    });
                });
                reorder.track(item_rows.len() - 1, &resp);
                if resp.clicked() {
                    select_id = Some((item.id.clone(), ui.input(|i| i.modifiers)));
                }
                theme::glass_context_menu(&resp, |ui| {
                    ui.set_min_width(190.0);
                    if menu_entry(ui, Icon::ChevronUp, tr("Subir camada")) {
                        move_delta = Some((item.id.clone(), 1));
                        ui.close();
                    }
                    if menu_entry(ui, Icon::ChevronDown, tr("Descer camada")) {
                        move_delta = Some((item.id.clone(), -1));
                        ui.close();
                    }
                    theme::menu_separator(ui);
                    if selection.len() >= 2 && ui.button(tr("Agrupar itens selecionados")).clicked()
                    {
                        group_actions.push(GroupAction::Create(selection.clone()));
                        ui.close();
                    }
                    if !groups.is_empty() {
                        ui.menu_button(tr("Mover para o grupo"), |ui| {
                            for g in &groups {
                                if item_group.as_ref().is_some_and(|cur| cur.id == g.id) {
                                    continue;
                                }
                                if ui.button(truncate(&g.name, 24)).clicked() {
                                    group_actions.push(GroupAction::SetItemGroup {
                                        item_id: item.id.clone(),
                                        group_id: Some(g.id.clone()),
                                    });
                                    ui.close();
                                }
                            }
                        });
                    }
                    if item_group.is_some() && ui.button(tr("Remover do grupo")).clicked() {
                        group_actions.push(GroupAction::SetItemGroup {
                            item_id: item.id.clone(),
                            group_id: None,
                        });
                        ui.close();
                    }
                });
                // O nome completo vai no tooltip (a linha trunca com reticências).
                resp.on_hover_text(format!(
                    "{}\n{} · {}",
                    item.name,
                    source_type_badge(item.source_type),
                    tr("arraste para mudar a camada")
                ));
            }
            source_move = reorder.finish(ui, &mut app.reorder_drag, "sources");
        });

    if let Some((from, to)) = source_move {
        // `from`/`to` são índices entre as linhas de itens exibidas (após remover `from`, como `move_item`).
        // O item é reposicionado na lista visível; na ordem completa ele entra antes do vizinho que
        // passou a seguí-lo, mantendo os itens ocultos pelo recolhimento de grupos no lugar.
        if from < item_rows.len() {
            let moved = item_rows[from].clone();
            let mut visible_after = item_rows.clone();
            theme::move_item(&mut visible_after, from, to);
            let mut order: Vec<String> = items_snapshot.iter().map(|i| i.id.clone()).collect();
            order.retain(|i| *i != moved);
            let mpos = visible_after.iter().position(|i| *i == moved).unwrap_or(0);
            let insert_at = if let Some(next) = visible_after.get(mpos + 1) {
                order.iter().position(|i| i == next).unwrap_or(order.len())
            } else if mpos > 0 {
                let prev = &visible_after[mpos - 1];
                order
                    .iter()
                    .position(|i| i == prev)
                    .map_or(order.len(), |p| p + 1)
            } else {
                order.len()
            };
            order.insert(insert_at.min(order.len()), moved);
            app.push_undo();
            if let Some(sc) = app.editing_scene_mut() {
                let n = order.len() as i32;
                for (pos, id) in order.iter().enumerate() {
                    if let Some(it) = sc.items.iter_mut().find(|i| &i.id == id) {
                        it.transform.z_index = n - 1 - pos as i32;
                        it.vertical_transform.z_index = n - 1 - pos as i32;
                    }
                }
            }
            app.persist_scenes();
        }
    }
    if let Some((id, mods)) = select_id {
        // Ctrl/Cmd alterna o item na seleção; Shift seleciona do item de referência até ele.
        let mut sel = app.effective_selection();
        if mods.command {
            if let Some(p) = sel.iter().position(|i| *i == id) {
                sel.remove(p);
            } else {
                sel.push(id.clone());
            }
            let primary = if sel.contains(&id) {
                Some(id.clone())
            } else {
                sel.last().cloned()
            };
            app.set_selection(sel, primary);
        } else if mods.shift && app.selected_item_id.is_some() {
            let anchor = app.selected_item_id.clone().unwrap_or_default();
            match (
                item_rows.iter().position(|i| *i == anchor),
                item_rows.iter().position(|i| *i == id),
            ) {
                (Some(a), Some(b)) => {
                    let (lo, hi) = (a.min(b), a.max(b));
                    app.set_selection(item_rows[lo..=hi].to_vec(), Some(id));
                }
                _ => app.set_selection(vec![id.clone()], Some(id)),
            }
        } else {
            app.set_selection(vec![id.clone()], Some(id));
        }
        app.right_tab = RightTab::Properties;
    }
    if let Some(id) = toggle_vis {
        app.push_undo();
        if let Some(sc) = app.editing_scene_mut() {
            if let Some(it) = sc.items.iter_mut().find(|i| i.id == id) {
                it.visible = !it.visible;
            }
        }
        app.persist_scenes();
    }
    if let Some(id) = toggle_lock {
        app.apply_stage_actions(vec![StageAction::ToggleLock(id)]);
    }
    if let Some(id) = remove_id {
        app.apply_stage_actions(vec![StageAction::RemoveItem(id)]);
    }
    if let Some((id, delta)) = move_delta {
        app.push_undo();
        if let Some(sc) = app.editing_scene_mut() {
            if let Some(it) = sc.items.iter_mut().find(|i| i.id == id) {
                it.transform.z_index = (it.transform.z_index + delta).max(0);
                it.vertical_transform.z_index = (it.vertical_transform.z_index + delta).max(0);
            }
        }
        app.persist_scenes();
    }
    if let Some((gid, name)) = begin_rename {
        app.renaming_group = Some((gid, name));
    }
    if rename_commit {
        if let Some((gid, name)) = app.renaming_group.take() {
            group_actions.push(GroupAction::Rename {
                group_id: gid,
                name,
            });
        }
    }
    if let Some(gid) = ask_delete {
        app.pending_group_delete = Some(gid);
    }
    app.apply_group_actions(group_actions);

    // Confirmação ao remover grupo: remover os membros também, só desagrupar ou cancelar.
    if let Some(gid) = app.pending_group_delete.clone() {
        let name = groups
            .iter()
            .find(|g| g.id == gid)
            .map(|g| g.name.clone())
            .unwrap_or_default();
        let mut open = true;
        // `None` = cancelar; `Some(b)` = remover o grupo (com `b` para os membros).
        let mut decision: Option<Option<bool>> = None;
        theme::glass_modal_scrim(ui.ctx(), "remove_group");
        egui::Window::new(tr("Remover grupo"))
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(theme::glass_modal_frame())
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                theme::glass_window_bg(ui);
                ui.label(format!("“{name}”"));
                ui.label(tr("Os itens do grupo devem ser removidos também?"));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("Só desagrupar")).clicked() {
                        decision = Some(Some(false));
                    }
                    if ui.button(tr("Remover itens também")).clicked() {
                        decision = Some(Some(true));
                    }
                    if ui.button(tr("Cancelar")).clicked() {
                        decision = Some(None);
                    }
                });
            });
        match decision {
            Some(Some(delete_members)) => {
                app.pending_group_delete = None;
                app.apply_group_actions(vec![GroupAction::Delete {
                    group_id: gid,
                    delete_members,
                }]);
            }
            Some(None) => app.pending_group_delete = None,
            None if !open => app.pending_group_delete = None,
            None => {}
        }
    }

    // Rodapé: um único botão secundário pequeno; abre o mesmo menu de adicionar fonte.
    ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
        let add = theme::button(
            ui,
            tr("Adicionar fonte"),
            BtnOpts::new(Btn::Secondary).icon(Icon::Plus).small(),
        );
        theme::show_glass_popup(&add, |ui| {
            ui.set_min_width(190.0);
            add_source_menu(app, ui);
        });
        theme::hairline(ui, &prism);
    });
}

pub(crate) fn menu_entry(ui: &mut Ui, ic: Icon, label: &str) -> bool {
    theme::menu_item(ui, theme::MenuItem::new(label).icon(ic)).clicked()
}

pub(crate) fn add_source_menu(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let mut close = false;
    if menu_entry(ui, Icon::Monitor, tr("Captura de tela")) {
        app.picker
            .open(PickerPurpose::AddNewSource, SourceKind::Screen, None);
        close = true;
    }
    if menu_entry(ui, Icon::Window, tr("Captura de janela")) {
        app.picker
            .open(PickerPurpose::AddNewSource, SourceKind::Window, None);
        close = true;
    }
    if menu_entry(ui, Icon::Image, tr("Imagem (PNG / JPG / WebP)")) {
        app.add_simple_source(SourceType::ImageSource);
        close = true;
    }
    if menu_entry(ui, Icon::Swatch, tr("Cor sólida")) {
        app.add_simple_source(SourceType::ColorSource);
        close = true;
    }
    if menu_entry(ui, Icon::Text, tr("Texto")) {
        app.add_simple_source(SourceType::TextSource);
        close = true;
    }
    super::settings_plugins::plugin_source_menu(app, ui);
    if menu_entry(ui, Icon::Globe, tr("Widget HTML / URL")) {
        app.add_simple_source(SourceType::BrowserSource);
        close = true;
    }
    if menu_entry(ui, Icon::Camera, tr("Câmera")) {
        app.add_simple_source(SourceType::CameraInput);
        close = true;
    }
    if menu_entry(ui, Icon::Replay, tr("Arquivo de mídia")) {
        app.add_simple_source(SourceType::MediaSource);
        close = true;
    }
    if menu_entry(ui, Icon::Network, tr("Fonte NDI")) {
        app.add_simple_source(SourceType::NdiSource);
        close = true;
    }
    if menu_entry(ui, Icon::Columns, tr("Slideshow de imagens")) {
        app.add_simple_source(SourceType::ImageSlideshow);
        close = true;
    }
    if menu_entry(ui, Icon::Layers, tr("Cena")) {
        app.add_simple_source(SourceType::SceneSource);
        close = true;
    }
    if close {
        ui.close();
    }
}

// ------------------------------------------------------------------ Dock: Mixer de Áudio

/// Largura de um canal no mixer vertical (SPEC §3.3).
const CH_W: f32 = 94.0;
/// Largura da coluna Saída, à direita, sobre fundo `INK_1`.
const MASTER_W: f32 = 96.0;
/// Altura mínima do corpo (medidores e fader) de um canal. Abaixo de ~80 px (doca baixa, 720 px)
/// o corpo encolhe até este piso para as faixas de texto e ícones continuarem visíveis.
const CH_BODY_MIN_H: f32 = 56.0;
/// Faixas fixas de um canal: nome, valor em dB e ícones (ou LUFS na Saída), com espaçamento.
const CH_NAME_H: f32 = 16.0;
const CH_VALUE_H: f32 = 14.0;
const CH_ICONS_H: f32 = 22.0;
const CH_GAP: f32 = 3.0;
const CH_RESERVED_H: f32 = CH_NAME_H + CH_VALUE_H + CH_ICONS_H + CH_GAP * 3.0;
/// Dois medidores de 4 px com 3 px entre eles; o fader de 26 px fica à direita, com 6 px de folga.
const METER_W: f32 = 4.0;
const METER_GAP: f32 = 3.0;
const FADER_GAP: f32 = 6.0;
const FADER_W: f32 = 26.0;
/// Lado dos botões de ícone de um canal (mudo, ajustes, remover).
const CH_BTN: f32 = 24.0;
/// Espaço entre botões de ícone de um canal.
const CH_BTN_GAP: f32 = 2.0;
/// Faixa da barra de rolagem horizontal dos canais (sai da altura do corpo).
const CH_SCROLL_BAR_H: f32 = 10.0;

/// Botão de mudo do canal: ícone vermelho com fundo vermelho 12% quando mudo.
fn mixer_mute_button(
    ui: &mut Ui,
    muted: bool,
    tooltip: &str,
    prism: &egui_prismglass::PrismTheme,
) -> egui::Response {
    let pal = theme::pal(ui);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(CH_BTN), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let radius = egui::CornerRadius::same(6);
        let col = if muted {
            ui.painter()
                .rect_filled(rect, radius, theme::SPEC_RED.gamma_multiply(0.12));
            theme::SPEC_RED
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, radius, theme::hover_fill(prism));
            pal.fg
        } else {
            pal.fg_3
        };
        crate::native_ui::icons::paint_icon(
            ui.painter(),
            egui::Rect::from_center_size(rect.center(), Vec2::splat(14.0)),
            if muted {
                Icon::VolumeMute
            } else {
                Icon::Volume
            },
            col,
        );
    }
    resp.on_hover_text(tooltip)
}

pub(crate) fn show_mixer_dock(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let pal = theme::pal(ui);
    let avail_w = ui.available_width();
    let reduce_motion = app.settings.ui_appearance.reduce_motion;

    // Cabeçalho: "+ Canal de app" (ícone em largura estreita), ⋯ e o chip 48K quando cabe.
    let compact_header = avail_w < 320.0;
    let mut add_channel = false;
    theme::dock_header(ui, tr("Mixer"), None, &prism, |ui| {
        dock_actions(app, ui, DockId::Mixer);
        let clicked = if compact_header {
            theme::icon_button(
                ui,
                Icon::Plus,
                tr("Canal de app — isola o áudio de um único programa (WASAPI / PipeWire)"),
            )
            .clicked()
        } else {
            theme::button(
                ui,
                tr("Canal de app"),
                BtnOpts::new(Btn::Ghost).icon(Icon::Plus).small(),
            )
            .on_hover_text(tr("Isola o áudio de um único programa (WASAPI / PipeWire)"))
            .clicked()
        };
        if clicked {
            add_channel = true;
        }
        if ui.available_width() >= 44.0 {
            theme::chip(ui, "48K", pal.fg_3);
        }
    });
    if add_channel {
        app.settings.audio_mixer.channels.push(AudioChannel {
            id: format!("app-{}", Uuid::new_v4()),
            kind: AudioChannelKind::App,
            name: tr("Aplicativo").to_string(),
            filters: AudioFilters::default_for(AudioChannelKind::App),
            ..Default::default()
        });
        app.persist_audio();
    }

    // Saída (bus de programa): pico com retenção e loudness BS.1770 (curto prazo, 3 s).
    let program = app.audio_levels.get(PROGRAM_BUS_LEVEL_ID).cloned();
    let prog_peak = program.as_ref().map(|l| l.peak_db).unwrap_or(-60.0);
    let prog_hold = theme::update_peak_hold(&mut app.peak_holds, PROGRAM_BUS_LEVEL_ID, prog_peak);
    let prog_hold = (!reduce_motion).then_some(prog_hold);

    let mut dirty = false;
    let mut open_filters: Option<String> = None;
    let mut remove_ch: Option<String> = None;

    // Altura do corpo: o que sobra da doca depois das faixas de texto, com um mínimo de medidor.
    let view_h = ui
        .available_height()
        .max(CH_RESERVED_H + CH_BODY_MIN_H + CH_SCROLL_BAR_H);
    let inner_h = view_h - CH_SCROLL_BAR_H;
    let body_h = (inner_h - CH_RESERVED_H).max(CH_BODY_MIN_H);
    let ch_area_w = (avail_w - MASTER_W).max(0.0);

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        // Canais em colunas, com rolagem horizontal quando não cabem (nunca sobrepõem a Saída).
        ui.allocate_ui(egui::vec2(ch_area_w, view_h), |ui| {
            egui::ScrollArea::horizontal()
                .id_salt("mixer_channels")
                .max_width(ch_area_w)
                .max_height(view_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if app.settings.audio_mixer.channels.is_empty() {
                        theme::empty_state(
                            ui,
                            Icon::Volume,
                            tr("Sem canais de áudio"),
                            tr("Adicione um canal de aplicativo."),
                        );
                    }
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        for ch in app.settings.audio_mixer.channels.iter_mut() {
                            let peak = app
                                .audio_levels
                                .get(&ch.id)
                                .map(|l| l.peak_db)
                                .unwrap_or(-60.0);
                            let hold = theme::update_peak_hold(&mut app.peak_holds, &ch.id, peak);
                            let hold = (!reduce_motion).then_some(hold);
                            let has_dsp = ch.filters.gate.enabled
                                || ch.filters.compressor.enabled
                                || ch.filters.eq_enabled
                                || ch.filters.limiter.enabled
                                || ch.filters.highpass_hz > 1.0;
                            let ch_icon = match ch.kind {
                                AudioChannelKind::Mic => Icon::Mic,
                                AudioChannelKind::App => Icon::Window,
                                _ => Icon::Volume,
                            };
                            let muted = ch.muted;
                            let name_color = if muted { pal.fg_4 } else { pal.fg };
                            let name_text = ch.name.clone();
                            let column = ui.allocate_ui_with_layout(
                                egui::vec2(CH_W, inner_h),
                                Layout::top_down(Align::Min),
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    // Nome: ícone do tipo e texto com reticências (nome completo no tooltip).
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(CH_W, CH_NAME_H),
                                        Layout::left_to_right(Align::Center),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = 4.0;
                                            ui.add_space(8.0);
                                            theme::icon(
                                                ui,
                                                ch_icon,
                                                12.0,
                                                if muted { pal.fg_4 } else { pal.fg_3 },
                                            );
                                            ui.add(
                                                egui::Label::new(theme::text(
                                                    ui,
                                                    name_text.as_str(),
                                                    11.0,
                                                    FontWeight::Medium,
                                                    name_color,
                                                ))
                                                .truncate(),
                                            )
                                            .on_hover_text(name_text.as_str());
                                        },
                                    );
                                    ui.add_space(CH_GAP);

                                    // Corpo: dois medidores (L/R, iguais: há um nível mono) e o fader.
                                    let (body, _) =
                                        ui.allocate_exact_size(egui::vec2(CH_W, body_h), Sense::hover());
                                    let group_w = METER_W * 2.0 + METER_GAP + FADER_GAP + FADER_W;
                                    let x0 = body.center().x - group_w * 0.5;
                                    let meter_l = egui::Rect::from_min_size(
                                        egui::pos2(x0, body.top()),
                                        egui::vec2(METER_W, body.height()),
                                    );
                                    let meter_r = meter_l.translate(egui::vec2(METER_W + METER_GAP, 0.0));
                                    let fader_rect = egui::Rect::from_min_size(
                                        egui::pos2(x0 + METER_W * 2.0 + METER_GAP + FADER_GAP, body.top()),
                                        egui::vec2(FADER_W, body.height()),
                                    );
                                    theme::paint_vertical_meter(ui, meter_l, peak, hold, muted);
                                    theme::paint_vertical_meter(ui, meter_r, peak, hold, muted);
                                    if theme::vertical_fader(
                                        ui,
                                        fader_rect,
                                        &mut ch.volume_db,
                                        -60.0..=12.0,
                                        muted,
                                    )
                                    .changed()
                                    {
                                        dirty = true;
                                    }
                                    ui.add_space(CH_GAP);

                                    // Valor em dB (mono), centrado.
                                    let (vrow, _) =
                                        ui.allocate_exact_size(egui::vec2(CH_W, CH_VALUE_H), Sense::hover());
                                    ui.painter().text(
                                        vrow.center(),
                                        Align2::CENTER_CENTER,
                                        format!("{:+.1} dB", ch.volume_db),
                                        theme::num_font(ui, 11.0, FontWeight::Medium),
                                        if muted { pal.fg_4 } else { pal.fg_2 },
                                    );
                                    ui.add_space(CH_GAP);

                                    // Ícones: mudo, filtros/ajustes e (canal de app) remover.
                                    let (irow, _) =
                                        ui.allocate_exact_size(egui::vec2(CH_W, CH_ICONS_H), Sense::hover());
                                    let is_app = ch.kind == AudioChannelKind::App;
                                    let n_btns = if is_app { 3.0 } else { 2.0 };
                                    let row_w = n_btns * CH_BTN + (n_btns - 1.0) * CH_BTN_GAP;
                                    ui.scope_builder(
                                        egui::UiBuilder::new()
                                            .max_rect(irow)
                                            .layout(Layout::left_to_right(Align::Center)),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.x = CH_BTN_GAP;
                                            ui.add_space(((CH_W - row_w) * 0.5).max(0.0));
                                            if mixer_mute_button(
                                                ui,
                                                muted,
                                                if muted {
                                                    tr("Ativar canal")
                                                } else {
                                                    tr("Silenciar canal")
                                                },
                                                &prism,
                                            )
                                            .clicked()
                                            {
                                                ch.muted = !ch.muted;
                                                dirty = true;
                                            }
                                            if theme::icon_button_ex(
                                                ui,
                                                Icon::Sliders,
                                                tr("Filtros DSP, EQ 3 bandas, compressor e VST3/CLAP"),
                                                has_dsp,
                                                CH_BTN,
                                            )
                                            .clicked()
                                            {
                                                open_filters = Some(ch.id.clone());
                                            }
                                            if is_app
                                                && theme::icon_button_ex(
                                                    ui,
                                                    Icon::Trash,
                                                    tr("Remover canal"),
                                                    false,
                                                    CH_BTN,
                                                )
                                                .clicked()
                                            {
                                                remove_ch = Some(ch.id.clone());
                                            }
                                        },
                                    );
                                },
                            );
                            // Hairline entre canais.
                            let r = column.response.rect;
                            ui.painter().vline(
                                r.right() - 0.5,
                                r.y_range(),
                                egui::Stroke::new(1.0, pal.line),
                            );
                        }
                    });
                });
        });

        // Saída: à direita, fundo INK_1, escala mono (0, −12, −24, −48) ao lado do medidor e LUFS.
        ui.allocate_ui_with_layout(
            egui::vec2(MASTER_W, inner_h),
            Layout::top_down(Align::Min),
            |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let full = ui.max_rect();
                ui.painter().rect_filled(full, 0.0, pal.ink_1);
                ui.allocate_ui_with_layout(
                    egui::vec2(MASTER_W, CH_NAME_H),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.add_space(8.0);
                        theme::icon(ui, Icon::Broadcast, 12.0, pal.fg_3);
                        ui.label(theme::text(ui, tr("Saída"), 11.0, FontWeight::Medium, pal.fg));
                    },
                );
                ui.add_space(CH_GAP);
                let (body, _) = ui.allocate_exact_size(egui::vec2(MASTER_W, body_h), Sense::hover());
                let x0 = body.left() + (MASTER_W - (METER_W * 2.0 + METER_GAP + 4.0 + 18.0)) * 0.5;
                let meter_l = egui::Rect::from_min_size(
                    egui::pos2(x0, body.top()),
                    egui::vec2(METER_W, body.height()),
                );
                let meter_r = meter_l.translate(egui::vec2(METER_W + METER_GAP, 0.0));
                theme::paint_vertical_meter(ui, meter_l, prog_peak, prog_hold, false);
                theme::paint_vertical_meter(ui, meter_r, prog_peak, prog_hold, false);
                for (db, label) in [(0.0, "0"), (-12.0, "−12"), (-24.0, "−24"), (-48.0, "−48")] {
                    let y = body.bottom() - body.height() * theme::db_to_frac(db);
                    ui.painter().text(
                        egui::pos2(meter_r.right() + 4.0, y),
                        Align2::LEFT_CENTER,
                        label,
                        theme::num_font(ui, 9.0, FontWeight::Regular),
                        pal.fg_4,
                    );
                }
                ui.add_space(CH_GAP);
                let (vrow, _) = ui.allocate_exact_size(egui::vec2(MASTER_W, CH_VALUE_H), Sense::hover());
                // Silêncio (abaixo de −90 dBFS) ou sem leitura: traço, sem valor falso.
                let db_text = if program.is_some() && prog_peak > -90.0 {
                    format!("{prog_peak:.1} dB")
                } else {
                    "—".to_string()
                };
                ui.painter().text(
                    vrow.center(),
                    Align2::CENTER_CENTER,
                    db_text,
                    theme::num_font(ui, 11.0, FontWeight::Medium),
                    pal.fg_2,
                );
                ui.add_space(CH_GAP);
                let (lrow, _) = ui.allocate_exact_size(egui::vec2(MASTER_W, CH_ICONS_H), Sense::hover());
                let short = program.as_ref().and_then(|l| l.lufs_short_term);
                let lufs = format!("{} LUFS", theme::format_lufs(short));
                ui.painter().text(
                    lrow.center(),
                    Align2::CENTER_CENTER,
                    lufs,
                    theme::num_font(ui, 10.0, FontWeight::Regular),
                    pal.fg_3,
                );
            },
        );
    });

    if let Some(id) = remove_ch {
        app.settings.audio_mixer.channels.retain(|c| c.id != id);
        dirty = true;
    }
    if let Some(id) = open_filters {
        app.filter_channel_id = Some(id);
    }
    if dirty {
        app.persist_audio();
    }
}

pub(crate) fn show_audio_filters_modal(app: &mut PrismCastNativeApp, ctx: &Context, ch_id: &str) {
    let prism = ctx.prism_theme();
    let mut open = true;
    let mut dirty = false;
    let audio_before = app.settings.audio_mixer.channels.clone();
    let audio_options = super::settings_plugins::audio_filter_options(app);

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        open = false;
    }

    let screen_rect = ctx.content_rect();
    egui::Area::new(egui::Id::unique("audio_dsp_backdrop"))
        .fixed_pos(screen_rect.min)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let (_, resp) = ui.allocate_exact_size(screen_rect.size(), egui::Sense::click());
            let scrim = match prism.mode {
                ThemeMode::Dark => Color32::from_black_alpha(128),
                ThemeMode::Light => Color32::from_rgba_unmultiplied(15, 18, 26, 76),
            };
            ui.painter().rect_filled(screen_rect, 0.0, scrim);
            if resp.clicked() {
                open = false;
            }
        });

    egui::Window::new("audio_dsp_modal")
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .order(egui::Order::Foreground)
        .default_width(430.0)
        .frame(Frame::NONE.inner_margin(Margin::same(18)))
        .show(ctx, |ui| {
            let modal_bg = ui.painter().add(egui::Shape::Noop);

            let Some(ch) = app
                .settings
                .audio_mixer
                .channels
                .iter_mut()
                .find(|c| c.id == ch_id)
            else {
                ui.label(tr("Canal não encontrado."));
                return;
            };

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&ch.name)
                                .size(16.5)
                                .semibold()
                                .color(prism.palette.text_primary),
                        );
                        ui.add(GlassBadge::new("48 kHz DSP").variant(BadgeVariant::Accent));
                    });
                    ui.label(
                        RichText::new(tr(tr(
                            "Filtros em tempo real · Passa-alta, Gate, Compressor e EQ 3 bandas",
                        )))
                        .size(11.0)
                        .color(prism.palette.text_muted),
                    );
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button_ex(
                        ui,
                        crate::native_ui::icons::Icon::Close,
                        tr("Fechar (Esc)"),
                        false,
                        30.0,
                    )
                    .clicked()
                    {
                        open = false;
                    }
                });
            });
            ui.add_space(10.0);

            egui::ScrollArea::vertical()
                .max_height(460.0)
                .show(ui, |ui| {
                    // Pré-estágio & Roteamento
                    GlassCard::new()
                        .elevation(GlassElevation::Subtle)
                        .padding(Margin::same(12))
                        .fill_width(true)
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("ROTEAMENTO & GANHO"), &prism);
                            ui.add_space(6.0);

                            if ch.kind == AudioChannelKind::App {
                                let mut exe = ch.app_exe.clone().unwrap_or_default();
                                ui.horizontal(|ui| {
                                    ui.label(tr("Executável:"));
                                    if ui.text_edit_singleline(&mut exe).changed() {
                                        ch.app_exe = Some(exe);
                                        dirty = true;
                                    }
                                });
                                ui.add_space(4.0);
                            }

                            ui.horizontal(|ui| {
                                ui.label(tr("Monitoramento:"));
                                theme::GlassCombo::from_id_salt("audio_monitor_cb")
                                    .selected_text(match ch.monitor {
                                        AudioMonitorMode::Off => tr("Desligado"),
                                        AudioMonitorMode::Monitor => tr("Monitorar e enviar"),
                                        AudioMonitorMode::MonitorOnly => tr("Apenas monitorar"),
                                    })
                                    .show_ui(ui, |ui| {
                                        for (m, lbl) in [
                                            (AudioMonitorMode::Off, tr("Desligado")),
                                            (AudioMonitorMode::Monitor, tr("Monitorar e enviar")),
                                            (AudioMonitorMode::MonitorOnly, tr("Apenas monitorar")),
                                        ] {
                                            if ui
                                                .selectable_value(&mut ch.monitor, m, lbl)
                                                .clicked()
                                            {
                                                dirty = true;
                                            }
                                        }
                                    });
                            });
                            ui.add_space(6.0);

                            ui.horizontal(|ui| {
                                ui.label(tr("Faixas de áudio:"));
                                for track in 0..6u8 {
                                    let bit = 1u8 << track;
                                    let on = ch.tracks & bit != 0;
                                    let resp = ui
                                        .selectable_label(on, (track + 1).to_string())
                                        .on_hover_text(format!(
                                            "{} {}",
                                            tr("Incluir na faixa"),
                                            track + 1
                                        ));
                                    if resp.clicked() {
                                        ch.tracks ^= bit;
                                        dirty = true;
                                    }
                                }
                            });
                            ui.add_space(6.0);

                            if ui
                                .add(
                                    GlassSlider::new(&mut ch.filters.highpass_hz, 0.0..=300.0)
                                        .label(tr("Passa-alta"))
                                        .suffix(" Hz")
                                        .decimals(0),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                            if ui
                                .add(
                                    GlassSlider::new(&mut ch.filters.gain_db, -24.0..=24.0)
                                        .label(tr("Ganho"))
                                        .suffix(" dB")
                                        .decimals(1),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                            let mut sync_f = ch.sync_offset_ms as f32;
                            if ui
                                .add(
                                    GlassSlider::new(&mut sync_f, -950.0..=20_000.0)
                                        .label(tr("Atraso de sincronia"))
                                        .suffix(" ms")
                                        .decimals(0),
                                )
                                .changed()
                            {
                                ch.sync_offset_ms = sync_f.round() as i32;
                                dirty = true;
                            }
                            ui.add_space(6.0);

                            ui.horizontal(|ui| {
                                if ui
                                    .add(GlassToggle::new(&mut ch.mono).label(tr("Mono")))
                                    .on_hover_text(tr("Mistura L e R em mono antes do balanço"))
                                    .changed()
                                {
                                    dirty = true;
                                }
                            });
                            let balance_resp = ui.add(
                                GlassSlider::new(&mut ch.balance, -1.0..=1.0)
                                    .label(tr("Balanço"))
                                    .decimals(2),
                            );
                            if balance_resp.double_clicked() {
                                ch.balance = 0.0;
                                dirty = true;
                            } else if balance_resp.changed() {
                                dirty = true;
                            }
                            balance_resp.on_hover_text(tr("Duplo clique centraliza o balanço"));
                        });

                    ui.add_space(8.0);

                    // Dinâmica: Gate, Compressor e Limitador
                    GlassCard::new()
                        .elevation(GlassElevation::Subtle)
                        .padding(Margin::same(12))
                        .fill_width(true)
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("DINÂMICA"), &prism);
                            ui.add_space(6.0);

                            if ui
                                .add(
                                    GlassToggle::new(&mut ch.filters.gate.enabled)
                                        .label(tr("Noise Gate")),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                            if ch.filters.gate.enabled
                                && ui
                                    .add(
                                        GlassSlider::new(
                                            &mut ch.filters.gate.threshold_db,
                                            -80.0..=0.0,
                                        )
                                        .label(tr("Limiar Gate"))
                                        .suffix(" dB")
                                        .decimals(1),
                                    )
                                    .changed()
                            {
                                dirty = true;
                            }

                            ui.add_space(4.0);
                            if ui
                                .add(
                                    GlassToggle::new(&mut ch.filters.compressor.enabled)
                                        .label(tr("Compressor")),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                            if ch.filters.compressor.enabled {
                                if ui
                                    .add(
                                        GlassSlider::new(
                                            &mut ch.filters.compressor.threshold_db,
                                            -60.0..=0.0,
                                        )
                                        .label(tr("Threshold"))
                                        .suffix(" dB")
                                        .decimals(1),
                                    )
                                    .changed()
                                {
                                    dirty = true;
                                }
                                if ui
                                    .add(
                                        GlassSlider::new(
                                            &mut ch.filters.compressor.ratio,
                                            1.0..=16.0,
                                        )
                                        .label(tr("Ratio"))
                                        .suffix(":1")
                                        .decimals(1),
                                    )
                                    .changed()
                                {
                                    dirty = true;
                                }
                            }

                            ui.add_space(4.0);
                            if ui
                                .add(
                                    GlassToggle::new(&mut ch.filters.limiter.enabled)
                                        .label(tr("Limitador de pico")),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                        });

                    ui.add_space(8.0);

                    // Equalizador 3 bandas
                    GlassCard::new()
                        .elevation(GlassElevation::Subtle)
                        .padding(Margin::same(12))
                        .fill_width(true)
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("EQUALIZADOR 3 BANDAS"), &prism);
                            ui.add_space(6.0);
                            if ui
                                .add(
                                    GlassToggle::new(&mut ch.filters.eq_enabled)
                                        .label(tr("Ativar EQ paramétrico")),
                                )
                                .changed()
                            {
                                dirty = true;
                            }
                            if ch.filters.eq_enabled {
                                ui.add_space(4.0);
                                if ui
                                    .add(
                                        GlassSlider::new(&mut ch.filters.eq_low_db, -12.0..=12.0)
                                            .label(tr("Graves"))
                                            .suffix(" dB")
                                            .decimals(1),
                                    )
                                    .changed()
                                {
                                    dirty = true;
                                }
                                if ui
                                    .add(
                                        GlassSlider::new(&mut ch.filters.eq_mid_db, -12.0..=12.0)
                                            .label(tr("Médios"))
                                            .suffix(" dB")
                                            .decimals(1),
                                    )
                                    .changed()
                                {
                                    dirty = true;
                                }
                                if ui
                                    .add(
                                        GlassSlider::new(&mut ch.filters.eq_high_db, -12.0..=12.0)
                                            .label(tr("Agudos"))
                                            .suffix(" dB")
                                            .decimals(1),
                                    )
                                    .changed()
                                {
                                    dirty = true;
                                }
                            }
                        });
                    ui.add_space(10.0);
                    GlassCard::new()
                        .elevation(GlassElevation::Subtle)
                        .padding(Margin::same(12))
                        .fill_width(true)
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("FILTROS DE PLUGIN"), &prism);
                            ui.add_space(6.0);
                            let action = super::settings_plugins::plugin_filter_menu(
                                ui,
                                &format!("dsp-{ch_id}"),
                                &ch.plugin_filters,
                                &audio_options,
                                tr("Nenhum plugin com filtros de áudio ativo."),
                            );
                            if let Some(a) = action {
                                a.apply(&mut ch.plugin_filters);
                                dirty = true;
                            }
                        });
                });
            let card = ui.min_rect().expand(18.0);
            ui.painter().set(
                modal_bg,
                egui::Shape::Vec(theme::glass_shapes_ui(
                    ui,
                    card,
                    &prism.surface(GlassElevation::Floating),
                    false,
                    1.0,
                )),
            );
        });

    app.commit_audio_undo(&audio_before);
    if dirty {
        app.persist_audio();
    }
    if !open {
        app.filter_channel_id = None;
    }
}

//! Desfazer no palco: o passo de desfazer precisa guardar a posição **anterior** ao arrasto.
//!
//! Antes, mover/redimensionar/girar uma fonte só registrava o desfazer no fim do arrasto, quando
//! o item já estava na posição final; "Desfazer" então restaurava o mesmo estado e nada mudava.
//! Vale para o canvas 16:9 e para o 9:16 (transform vertical).

#![cfg(feature = "native-ui")]

use egui::{vec2, Color32, Pos2};
use egui_kittest::Harness;
use prismcast_core::native_ui::stage::{show_stage_viewport, StageAction, StageInteraction};
use prismcast_core::native_ui::theme;
use prismcast_core::protocol::{
    Scene, SceneItem, SourceTransform, SourceType, UiAppearanceSettings,
};
use std::collections::HashMap;

const ITEM: &str = "item-1";

fn scene() -> Scene {
    let tf = SourceTransform {
        x: 0.25,
        y: 0.25,
        width: 0.5,
        height: 0.5,
        ..SourceTransform::default()
    };
    Scene {
        id: "cena".into(),
        name: "Cena".into(),
        items: vec![SceneItem {
            id: ITEM.into(),
            source_id: "fonte".into(),
            name: "Fonte".into(),
            source_type: SourceType::default(),
            visible: true,
            transform: tf.clone(),
            vertical_transform: tf,
            show_on_horizontal: true,
            show_on_vertical: true,
            ..SceneItem::default()
        }],
        ..Scene::default()
    }
}

struct State {
    scene: Scene,
    vertical: bool,
    interaction: StageInteraction,
    actions: Vec<StageAction>,
    /// Área disponível ao palco no último quadro.
    stage_rect: Option<egui::Rect>,
}

fn harness(vertical: bool) -> Harness<'static, State> {
    let appearance = UiAppearanceSettings {
        animate_backdrop: false,
        real_blur: false,
        ..Default::default()
    };
    Harness::builder()
        .with_size(vec2(900.0, 700.0))
        .with_pixels_per_point(1.0)
        .build_ui_state(
            move |ui, st: &mut State| {
                theme::apply_prismcast_theme(ui.ctx(), &appearance);
                let before = ui.available_rect_before_wrap();
                let scene = st.scene.clone();
                show_stage_viewport(
                    ui,
                    "teste",
                    "PALCO",
                    Color32::WHITE,
                    None,
                    Some(&scene),
                    16.0 / 9.0,
                    st.vertical,
                    true,
                    Some(ITEM),
                    &HashMap::new(),
                    &mut st.interaction,
                    &mut st.actions,
                );
                st.stage_rect = Some(before);
                // Aplica as ações como o app faz, para o arrasto andar quadro a quadro.
                for a in &st.actions {
                    if let StageAction::UpdateTransform {
                        vertical,
                        transform,
                        ..
                    } = a
                    {
                        let it = &mut st.scene.items[0];
                        if *vertical {
                            it.vertical_transform = transform.clone();
                        } else {
                            it.transform = transform.clone();
                        }
                    }
                }
            },
            State {
                scene: scene(),
                vertical,
                interaction: StageInteraction::default(),
                actions: Vec::new(),
                stage_rect: None,
            },
        )
}

/// Arrasta o item a partir do centro do palco (o item está centralizado) e devolve todas as
/// ações emitidas, em ordem.
fn drag_center(vertical: bool) -> Vec<StageAction> {
    let mut h = harness(vertical);
    h.run_steps(2);
    // O palco é centralizado na área; o item ocupa o meio dele.
    let area = h.state().stage_rect.expect("área do palco");
    let center: Pos2 = area.center();
    let mut log = Vec::new();
    h.state_mut().actions.clear();

    h.hover_at(center);
    h.step();
    h.drag_at(center);
    h.step();
    for i in 1..=8 {
        h.hover_at(center + vec2(10.0 * i as f32, 6.0 * i as f32));
        h.step();
        log.append(&mut h.state_mut().actions);
    }
    h.drop_at(center + vec2(80.0, 48.0));
    h.step();
    h.step();
    log.append(&mut h.state_mut().actions);
    log
}

fn check(vertical: bool) {
    let log = drag_center(vertical);
    let transforms: Vec<(&SourceTransform, bool)> = log
        .iter()
        .filter_map(|a| match a {
            StageAction::UpdateTransform {
                transform,
                commit_undo,
                vertical: v,
                ..
            } if *v == vertical => Some((transform, *commit_undo)),
            _ => None,
        })
        .collect();
    assert!(
        transforms.iter().any(|(tf, _)| (tf.x - 0.25).abs() > 0.01),
        "o arrasto deveria mover o item (vertical={vertical}): {transforms:?}"
    );
    let commits: Vec<&SourceTransform> = transforms
        .iter()
        .filter(|(_, c)| *c)
        .map(|(tf, _)| *tf)
        .collect();
    assert_eq!(
        commits.len(),
        1,
        "um único passo de desfazer por arrasto (vertical={vertical}): {transforms:?}"
    );
    let saved = commits[0];
    assert!(
        (saved.x - 0.25).abs() < 1e-4 && (saved.y - 0.25).abs() < 1e-4,
        "o desfazer deve guardar a posição de antes do arrasto (0.25, 0.25), guardou ({}, {})",
        saved.x,
        saved.y
    );
    // O passo de desfazer vem antes de qualquer mudança.
    let first = transforms.first().expect("ações");
    assert!(
        first.1,
        "o primeiro UpdateTransform deve ser o registro do desfazer"
    );
}

#[test]
fn undo_step_keeps_position_before_drag_horizontal() {
    check(false);
}

#[test]
fn undo_step_keeps_position_before_drag_vertical() {
    check(true);
}

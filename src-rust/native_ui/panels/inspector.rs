//! Inspetor lateral: Propriedades da fonte selecionada e Multichat.

#[allow(unused_imports)]
use super::*;
use crate::protocol::{BlendMode, SourceTransform};

// ------------------------------------------------------------------ Sidebar Direita: Propriedades

pub(crate) fn show_properties_panel(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    // Canvas base (ver `VideoSettings`): o painel mostra a posição em pixels do canvas real.
    let base_w = app.settings.video.base_width as f32;
    let base_h = app.settings.video.base_height as f32;
    let prism = ui.ctx().prism_theme();

    let Some(sel_id) = app.selected_item_id.clone() else {
        ui.add_space(24.0);
        theme::empty_state(
            ui,
            Icon::Layers,
            tr("Nenhuma fonte selecionada"),
            "Clique em uma fonte no palco ou na lista de Fontes\npara editar posição, recorte e captura.",
        );
        ui.vertical_centered(|ui| {
            ui.horizontal(|ui| {
                ui.add_space(((ui.available_width() - 190.0) * 0.5).max(0.0));
                if theme::button(
                    ui,
                    tr("Tela"),
                    BtnOpts::new(Btn::Accent).icon(Icon::Monitor).small(),
                )
                .clicked()
                {
                    app.picker
                        .open(PickerPurpose::AddNewSource, SourceKind::Screen, None);
                }
                if theme::button(
                    ui,
                    tr("Janela"),
                    BtnOpts::new(Btn::Secondary).icon(Icon::Window).small(),
                )
                .clicked()
                {
                    app.picker
                        .open(PickerPurpose::AddNewSource, SourceKind::Window, None);
                }
            });
        });
        return;
    };

    let vertical = app.edit_vertical;
    let Some(item_snapshot) = app
        .editing_scene()
        .and_then(|sc| sc.items.iter().find(|i| i.id == sel_id))
        .cloned()
    else {
        return;
    };

    let status = capture_key_for_item(&item_snapshot)
        .and_then(|k| app.capture_statuses.get(&k))
        .copied();

    let mut dirty = false;
    let mut open_picker = false;
    let mut pick_image = false;
    let mut add_window_audio = false;
    // Mudanças de transformação aplicadas após o palco (com desfazer) e troca de cena de origem.
    let mut pending_tf: Option<(SourceTransform, bool)> = None;
    let mut pending_scene: Option<String> = None;
    let editing_id = app.editing_scene().map(|s| s.id.clone());
    let scene_options: Vec<(String, String)> = app
        .settings
        .scenes
        .scenes
        .iter()
        .filter(|s| Some(&s.id) != editing_id.as_ref())
        .map(|s| (s.id.clone(), s.name.clone()))
        .collect();

    egui::ScrollArea::vertical()
        .id_salt("props_scroll")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                theme::icon(
                    ui,
                    source_icon(item_snapshot.source_type),
                    18.0,
                    prism.palette.accent,
                );
                ui.label(theme::text(
                    ui,
                    truncate(&item_snapshot.name, 24),
                    15.0,
                    FontWeight::Semibold,
                    prism.palette.text_primary,
                ));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    theme::chip(
                        ui,
                        &source_type_badge(item_snapshot.source_type).to_uppercase(),
                        prism.palette.text_secondary,
                    );
                });
            });

            ui.add_space(8.0);

            // Seção específica por tipo de fonte
            if matches!(
                item_snapshot.source_type,
                SourceType::ScreenCapture | SourceType::WindowCapture
            ) {
                GlassCard::new()
                    .elevation(GlassElevation::Subtle)
                    .padding(Margin::same(11))
                    .fill_width(true)
                    .show(ui, |ui| {
                        let (badge_txt, badge_var) = match status {
                            Some(CaptureStatus::Ok) => {
                                (tr("Capturando nativamente"), BadgeVariant::Success)
                            }
                            Some(CaptureStatus::Missing) => {
                                (tr("Janela fechada"), BadgeVariant::Warning)
                            }
                            Some(CaptureStatus::Error) => {
                                (tr("Erro na captura"), BadgeVariant::Warm)
                            }
                            _ => (tr("Conectando captura…"), BadgeVariant::Neutral),
                        };
                        ui.add(GlassBadge::new(badge_txt).variant(badge_var).dot(true));
                        ui.add_space(8.0);
                        if theme::button(
                            ui,
                            tr("Trocar tela ou janela"),
                            BtnOpts::new(Btn::Secondary)
                                .icon(Icon::Monitor)
                                .small()
                                .min_width(ui.available_width()),
                        )
                        .clicked()
                        {
                            open_picker = true;
                        }
                        if item_snapshot.source_type == SourceType::WindowCapture {
                            ui.add_space(6.0);
                            let has_audio = item_snapshot.settings.audio_channel_id.is_some();
                            if theme::button(
                                ui,
                                if has_audio {
                                    tr("Áudio desta janela vinculado")
                                } else {
                                    tr("Capturar o áudio desta janela")
                                },
                                BtnOpts::new(Btn::Ghost)
                                    .icon(if has_audio { Icon::Check } else { Icon::Volume })
                                    .selected(has_audio)
                                    .enabled(!has_audio)
                                    .small()
                                    .min_width(ui.available_width()),
                            )
                            .clicked()
                            {
                                add_window_audio = true;
                            }
                        }
                    });
            } else if item_snapshot.source_type == SourceType::ImageSource {
                GlassCard::new()
                    .elevation(GlassElevation::Subtle)
                    .padding(Margin::same(11))
                    .fill_width(true)
                    .show(ui, |ui| {
                        let cur = item_snapshot
                            .settings
                            .path
                            .as_deref()
                            .unwrap_or(tr("Nenhuma imagem"));
                        ui.label(
                            RichText::new(cur)
                                .size(11.0)
                                .color(prism.palette.text_secondary),
                        );
                        ui.add_space(6.0);
                        if theme::button(
                            ui,
                            tr("Trocar arquivo de imagem…"),
                            BtnOpts::new(Btn::Secondary).icon(Icon::Folder).small(),
                        )
                        .clicked()
                        {
                            pick_image = true;
                        }
                    });
            }

            ui.add_space(8.0);

            if let Some(sc) = app.editing_scene_mut() {
                if let Some(it) = sc.items.iter_mut().find(|i| i.id == sel_id) {
                    if it.source_type == SourceType::SceneSource {
                        GlassCard::new()
                            .elevation(GlassElevation::Subtle)
                            .padding(Margin::same(10))
                            .fill_width(true)
                            .show(ui, |ui| {
                                ui.label(tr("Cena de origem"));
                                let current = it.settings.scene_id.clone().unwrap_or_default();
                                let current_name = scene_options
                                    .iter()
                                    .find(|(id, _)| *id == current)
                                    .map(|(_, name)| name.as_str())
                                    .unwrap_or(tr("Escolher cena…"));
                                egui::ComboBox::from_id_salt("scene_source_pick")
                                    .selected_text(current_name)
                                    .show_ui(ui, |ui| {
                                        if scene_options.is_empty() {
                                            ui.label(tr("Nenhuma outra cena disponível"));
                                        }
                                        for (id, name) in &scene_options {
                                            if ui.selectable_label(*id == current, name).clicked() {
                                                pending_scene = Some(id.clone());
                                            }
                                        }
                                    });
                            });
                        ui.add_space(8.0);
                    }
                    if it.source_type == SourceType::ColorSource {
                        GlassCard::new()
                            .elevation(GlassElevation::Subtle)
                            .padding(Margin::same(10))
                            .fill_width(true)
                            .show(ui, |ui| {
                                let mut hex = it
                                    .settings
                                    .color
                                    .clone()
                                    .unwrap_or_else(|| "#1c1c19".to_string());
                                ui.horizontal(|ui| {
                                    ui.label(tr("Cor HEX:"));
                                    if ui.text_edit_singleline(&mut hex).changed() {
                                        it.settings.color = Some(hex);
                                        dirty = true;
                                    }
                                });
                            });
                        ui.add_space(8.0);
                    }

                    if it.source_type == SourceType::BrowserSource {
                        GlassCard::new()
                            .elevation(GlassElevation::Subtle)
                            .padding(Margin::same(10))
                            .fill_width(true)
                            .show(ui, |ui| {
                                let mut url = it.settings.url.clone().unwrap_or_default();
                                ui.label(tr("URL do Widget:"));
                                if ui.text_edit_singleline(&mut url).changed() {
                                    it.settings.url = Some(url);
                                    dirty = true;
                                }
                            });
                        ui.add_space(8.0);
                    }

                    if it.source_type == SourceType::MediaSource {
                        dirty |= show_media_props(ui, it, &prism);
                        ui.add_space(8.0);
                    }
                    if it.source_type == SourceType::ImageSlideshow {
                        dirty |= show_slideshow_props(ui, it, &prism);
                        ui.add_space(8.0);
                    }
                    if it.source_type == SourceType::TextSource {
                        dirty |= show_text_file_props(ui, it, &prism);
                        ui.add_space(8.0);
                    }

                    let tf = if vertical {
                        &mut it.vertical_transform
                    } else {
                        &mut it.transform
                    };
                    let (cw, ch) = if vertical {
                        (base_h, base_w)
                    } else {
                        (base_w, base_h)
                    };

                    // Cartão de Posição & Dimensões
                    GlassCard::new()
                        .elevation(GlassElevation::Subtle)
                        .padding(Margin::same(11))
                        .fill_width(true)
                        .show(ui, |ui| {
                            theme::section_heading(
                                ui,
                                if vertical {
                                    tr("POSIÇÃO NO 9:16")
                                } else {
                                    tr("POSIÇÃO NO 16:9")
                                },
                                &prism,
                            );
                            ui.add_space(6.0);

                            let mut px_x = (tf.x * cw).round() as i32;
                            let mut px_y = (tf.y * ch).round() as i32;
                            let mut px_w = (tf.width * cw).round() as i32;
                            let mut px_h = (tf.height * ch).round() as i32;

                            egui::Grid::new("tf_grid")
                                .num_columns(4)
                                .spacing(Vec2::new(6.0, 6.0))
                                .show(ui, |ui| {
                                    ui.label("X");
                                    if ui.add(egui::DragValue::new(&mut px_x).speed(2)).changed() {
                                        tf.x = px_x as f32 / cw;
                                        dirty = true;
                                    }
                                    ui.label("Y");
                                    if ui.add(egui::DragValue::new(&mut px_y).speed(2)).changed() {
                                        tf.y = px_y as f32 / ch;
                                        dirty = true;
                                    }
                                    ui.end_row();
                                    ui.label("L");
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut px_w)
                                                .range(32..=7680)
                                                .speed(4),
                                        )
                                        .changed()
                                    {
                                        tf.width = px_w as f32 / cw;
                                        dirty = true;
                                    }
                                    ui.label("A");
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut px_h)
                                                .range(32..=7680)
                                                .speed(4),
                                        )
                                        .changed()
                                    {
                                        tf.height = px_h as f32 / ch;
                                        dirty = true;
                                    }
                                    ui.end_row();
                                });

                            ui.add_space(8.0);
                            ui.horizontal(|ui| {
                                if theme::button(
                                    ui,
                                    tr("Tela cheia"),
                                    BtnOpts::new(Btn::Secondary).small(),
                                )
                                .clicked()
                                {
                                    tf.x = 0.0;
                                    tf.y = 0.0;
                                    tf.width = 1.0;
                                    tf.height = 1.0;
                                    dirty = true;
                                }
                                if theme::button(
                                    ui,
                                    tr("Centralizar"),
                                    BtnOpts::new(Btn::Secondary).small(),
                                )
                                .clicked()
                                {
                                    tf.x = (1.0 - tf.width) * 0.5;
                                    tf.y = (1.0 - tf.height) * 0.5;
                                    dirty = true;
                                }
                            });
                        });

                    ui.add_space(8.0);

                    // Cartão de Transformação: rotação, espelhamento, mesclagem e alinhamento.
                    // Trabalha numa cópia e aplica depois do palco, para que o desfazer guarde o estado anterior.
                    let mut ntf = tf.clone();
                    let mut tf_changed: Option<bool> = None;
                    GlassCard::new()
                        .elevation(GlassElevation::Subtle)
                        .padding(Margin::same(11))
                        .fill_width(true)
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("TRANSFORMAÇÃO"), &prism);
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(tr("Rotação (°)"));
                                let mut rot = norm_deg(ntf.rotation_deg);
                                let r = ui.add(
                                    egui::DragValue::new(&mut rot)
                                        .range(0.0..=360.0)
                                        .speed(1.0)
                                        .max_decimals(1)
                                        .suffix("°"),
                                );
                                if r.changed() {
                                    ntf.rotation_deg = norm_deg(rot);
                                    // Arrastar gera um único passo de desfazer, ao soltar
                                    tf_changed = Some(!r.dragged());
                                }
                                if theme::button(
                                    ui,
                                    tr("Girar -90°"),
                                    BtnOpts::new(Btn::Secondary).small(),
                                )
                                .clicked()
                                {
                                    ntf.rotation_deg = norm_deg(ntf.rotation_deg - 90.0);
                                    tf_changed = Some(true);
                                }
                                if theme::button(
                                    ui,
                                    tr("Girar +90°"),
                                    BtnOpts::new(Btn::Secondary).small(),
                                )
                                .clicked()
                                {
                                    ntf.rotation_deg = norm_deg(ntf.rotation_deg + 90.0);
                                    tf_changed = Some(true);
                                }
                            });
                            ui.add_space(6.0);
                            if ui
                                .add(
                                    GlassToggle::new(&mut ntf.flip_x)
                                        .label(tr("Espelhar horizontal")),
                                )
                                .changed()
                            {
                                tf_changed = Some(true);
                            }
                            ui.add_space(4.0);
                            if ui
                                .add(
                                    GlassToggle::new(&mut ntf.flip_y)
                                        .label(tr("Espelhar vertical")),
                                )
                                .changed()
                            {
                                tf_changed = Some(true);
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(tr("Modo de mesclagem"));
                                let before = ntf.blend_mode;
                                egui::ComboBox::from_id_salt("tf_blend_mode")
                                    .selected_text(blend_label(ntf.blend_mode))
                                    .show_ui(ui, |ui| {
                                        for mode in BLEND_MODES {
                                            ui.selectable_value(
                                                &mut ntf.blend_mode,
                                                mode,
                                                blend_label(mode),
                                            );
                                        }
                                    });
                                if ntf.blend_mode != before {
                                    tf_changed = Some(true);
                                }
                            });
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(tr("ALINHAMENTO"))
                                    .size(10.5)
                                    .color(prism.palette.text_secondary),
                            );
                            let anchors = [
                                ("TL", tr("Superior esquerdo")),
                                ("T", tr("Superior")),
                                ("TR", tr("Superior direito")),
                                ("L", tr("Esquerda")),
                                ("•", tr("Centro")),
                                ("R", tr("Direita")),
                                ("BL", tr("Inferior esquerdo")),
                                ("B", tr("Inferior")),
                                ("BR", tr("Inferior direito")),
                            ];
                            egui::Grid::new("tf_anchor_grid")
                                .num_columns(3)
                                .spacing(Vec2::new(4.0, 4.0))
                                .show(ui, |ui| {
                                    for (idx, (label, tip)) in anchors.iter().enumerate() {
                                        let ax = (idx % 3) as f32 * 0.5;
                                        let ay = (idx / 3) as f32 * 0.5;
                                        if theme::button(
                                            ui,
                                            label,
                                            BtnOpts::new(Btn::Ghost).small().min_width(40.0),
                                        )
                                        .on_hover_text(*tip)
                                        .clicked()
                                        {
                                            ntf.x = ax * (1.0 - ntf.width);
                                            ntf.y = ay * (1.0 - ntf.height);
                                            tf_changed = Some(true);
                                        }
                                        if idx % 3 == 2 {
                                            ui.end_row();
                                        }
                                    }
                                });
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                if theme::button(
                                    ui,
                                    tr("Ajustar à tela"),
                                    BtnOpts::new(Btn::Secondary).small(),
                                )
                                .clicked()
                                {
                                    // Mantém a proporção atual da caixa e a centraliza no canvas
                                    let (wpx, hpx) = (ntf.width * cw, ntf.height * ch);
                                    if wpx > 0.0 && hpx > 0.0 {
                                        let scale = (cw / wpx).min(ch / hpx);
                                        ntf.width = wpx * scale / cw;
                                        ntf.height = hpx * scale / ch;
                                        ntf.x = (1.0 - ntf.width) * 0.5;
                                        ntf.y = (1.0 - ntf.height) * 0.5;
                                        tf_changed = Some(true);
                                    }
                                }
                                if theme::button(
                                    ui,
                                    tr("Esticar à tela"),
                                    BtnOpts::new(Btn::Secondary).small(),
                                )
                                .clicked()
                                {
                                    ntf.x = 0.0;
                                    ntf.y = 0.0;
                                    ntf.width = 1.0;
                                    ntf.height = 1.0;
                                    tf_changed = Some(true);
                                }
                                if theme::button(
                                    ui,
                                    tr("Centralizar"),
                                    BtnOpts::new(Btn::Secondary).small(),
                                )
                                .clicked()
                                {
                                    ntf.x = (1.0 - ntf.width) * 0.5;
                                    ntf.y = (1.0 - ntf.height) * 0.5;
                                    tf_changed = Some(true);
                                }
                                if theme::button(
                                    ui,
                                    tr("Redefinir transformação"),
                                    BtnOpts::new(Btn::Ghost).small(),
                                )
                                .clicked()
                                {
                                    // Volta ao estado padrão da fonte: tela cheia, sem giro, espelho,
                                    // recorte, opacidade cheia e mesclagem normal (z-index preservado).
                                    let z = ntf.z_index;
                                    ntf = SourceTransform {
                                        z_index: z,
                                        ..SourceTransform::default()
                                    };
                                    tf_changed = Some(true);
                                }
                            });
                        });
                    if let Some(commit) = tf_changed {
                        pending_tf = Some((ntf, commit));
                    }
                    ui.add_space(8.0);
                    // Cartão de Recorte
                    GlassCard::new()
                        .elevation(GlassElevation::Subtle)
                        .padding(Margin::same(11))
                        .fill_width(true)
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("RECORTE (%) · ALT + ARRASTAR"), &prism);
                            ui.add_space(6.0);
                            let mut ct = (tf.crop_top.unwrap_or(0.0) * 100.0).round();
                            let mut cb = (tf.crop_bottom.unwrap_or(0.0) * 100.0).round();
                            let mut cl = (tf.crop_left.unwrap_or(0.0) * 100.0).round();
                            let mut cr = (tf.crop_right.unwrap_or(0.0) * 100.0).round();

                            egui::Grid::new("crop_grid")
                                .num_columns(4)
                                .spacing(Vec2::new(6.0, 4.0))
                                .show(ui, |ui| {
                                    ui.label(tr("Topo"));
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut ct)
                                                .range(0.0..=85.0)
                                                .suffix("%"),
                                        )
                                        .changed()
                                    {
                                        tf.crop_top = Some(ct / 100.0);
                                        dirty = true;
                                    }
                                    ui.label(tr("Base"));
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut cb)
                                                .range(0.0..=85.0)
                                                .suffix("%"),
                                        )
                                        .changed()
                                    {
                                        tf.crop_bottom = Some(cb / 100.0);
                                        dirty = true;
                                    }
                                    ui.end_row();
                                    ui.label(tr("Esq"));
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut cl)
                                                .range(0.0..=85.0)
                                                .suffix("%"),
                                        )
                                        .changed()
                                    {
                                        tf.crop_left = Some(cl / 100.0);
                                        dirty = true;
                                    }
                                    ui.label(tr("Dir"));
                                    if ui
                                        .add(
                                            egui::DragValue::new(&mut cr)
                                                .range(0.0..=85.0)
                                                .suffix("%"),
                                        )
                                        .changed()
                                    {
                                        tf.crop_right = Some(cr / 100.0);
                                        dirty = true;
                                    }
                                    ui.end_row();
                                });
                        });

                    ui.add_space(8.0);

                    // Cartão de Estilo Visual da Fonte
                    GlassCard::new()
                        .elevation(GlassElevation::Subtle)
                        .padding(Margin::same(11))
                        .fill_width(true)
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("ESTILO DA CAMADA"), &prism);
                            ui.add_space(6.0);
                            let mut op_pct = tf.opacity * 100.0;
                            if ui
                                .add(
                                    GlassSlider::new(&mut op_pct, 0.0..=100.0)
                                        .label(tr("Opacidade"))
                                        .suffix("%")
                                        .decimals(0),
                                )
                                .changed()
                            {
                                tf.opacity = (op_pct / 100.0).clamp(0.0, 1.0);
                                dirty = true;
                            }
                            ui.add_space(4.0);
                            let mut rounded = it.settings.rounded.unwrap_or(false);
                            if ui
                                .add(
                                    GlassToggle::new(&mut rounded).label(tr("Cantos arredondados")),
                                )
                                .changed()
                            {
                                it.settings.rounded = Some(rounded);
                                dirty = true;
                            }
                        });
                }
            }
        });

    if let Some((transform, commit_undo)) = pending_tf {
        app.apply_stage_actions(vec![StageAction::UpdateTransform {
            item_id: sel_id.clone(),
            vertical,
            transform,
            commit_undo,
        }]);
        dirty = true;
    }
    if let Some(scene_id) = pending_scene {
        app.push_undo();
        if let Some(sc) = app.editing_scene_mut() {
            if let Some(it) = sc.items.iter_mut().find(|i| i.id == sel_id) {
                it.settings.scene_id = Some(scene_id);
                dirty = true;
            }
        }
    }
    if open_picker {
        app.apply_stage_actions(vec![StageAction::OpenPickerForItem(sel_id.clone())]);
    }
    if pick_image {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(tr("Imagens"), &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
            .pick_file()
        {
            if let Some(sc) = app.editing_scene_mut() {
                if let Some(it) = sc.items.iter_mut().find(|i| i.id == sel_id) {
                    it.settings.path = Some(path.to_string_lossy().to_string());
                    dirty = true;
                }
            }
        }
    }
    if add_window_audio {
        let ch_id = ensure_window_audio_channel(&mut app.settings, &item_snapshot.name);
        if let Some(sc) = app.editing_scene_mut() {
            if let Some(it) = sc.items.iter_mut().find(|i| i.id == sel_id) {
                it.settings.audio_channel_id = Some(ch_id);
            }
        }
        app.persist_audio();
        dirty = true;
        app.notify(tr("Canal de áudio isolado criado para esta janela."), false);
    }
    if dirty {
        app.persist_scenes();
    }
}

/// Modos de mesclagem oferecidos no inspetor, na ordem do menu.
const BLEND_MODES: [BlendMode; 7] = [
    BlendMode::Normal,
    BlendMode::Additive,
    BlendMode::Subtract,
    BlendMode::Screen,
    BlendMode::Multiply,
    BlendMode::Lighten,
    BlendMode::Darken,
];

fn blend_label(mode: BlendMode) -> &'static str {
    match mode {
        BlendMode::Normal => tr("Normal"),
        BlendMode::Additive => tr("Aditivo"),
        BlendMode::Subtract => tr("Subtrair"),
        BlendMode::Screen => tr("Clarear (Tela)"),
        BlendMode::Multiply => tr("Multiplicar"),
        BlendMode::Lighten => tr("Clarear (máximo)"),
        BlendMode::Darken => tr("Escurecer (mínimo)"),
    }
}

/// Normaliza um ângulo para `0..360` (valores não finitos viram 0).
fn norm_deg(v: f32) -> f32 {
    if v.is_finite() {
        v.rem_euclid(360.0)
    } else {
        0.0
    }
}

// ------------------------------------------------------------------ Fontes de arquivo, slideshow e texto

/// Caminhos da playlist de uma fonte de mídia (`extra["playlist"]`, ou `path` quando vazia).
fn media_playlist(it: &SceneItem) -> Vec<String> {
    let from_extra: Vec<String> = it
        .settings
        .extra
        .get("playlist")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if !from_extra.is_empty() {
        return from_extra;
    }
    it.settings.path.clone().into_iter().collect()
}

/// Grava a playlist; `path` segue sempre o primeiro item (usado na lista de fontes).
fn set_media_playlist(it: &mut SceneItem, list: Vec<String>) {
    it.settings.path = list.first().cloned();
    it.settings
        .extra
        .insert("playlist".to_string(), json!(list));
}

fn file_name_of(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(path)
        .to_string()
}

fn extra_bool_of(it: &SceneItem, key: &str, default: bool) -> bool {
    it.settings
        .extra
        .get(key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

/// Cartão de propriedades de um arquivo de mídia: playlist, loop, reinício e fechamento.
/// Devolve `true` quando algo mudou.
fn show_media_props(ui: &mut Ui, it: &mut SceneItem, prism: &egui_prismglass::PrismTheme) -> bool {
    let mut changed = false;
    GlassCard::new()
        .elevation(GlassElevation::Subtle)
        .padding(Margin::same(10))
        .fill_width(true)
        .show(ui, |ui| {
            theme::section_heading(ui, tr("ARQUIVO DE MÍDIA"), prism);
            ui.add_space(6.0);

            let mut list = media_playlist(it);
            let mut moved: Option<(usize, bool)> = None;
            let mut removed: Option<usize> = None;
            if list.is_empty() {
                ui.label(
                    RichText::new(tr("Nenhum arquivo selecionado"))
                        .size(11.0)
                        .color(prism.palette.text_secondary),
                );
            }
            for (i, path) in list.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("{}. {}", i + 1, truncate(&file_name_of(path), 22)))
                            .size(11.5)
                            .color(prism.palette.text_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if theme::icon_button(ui, Icon::Close, tr("Remover da playlist")).clicked()
                        {
                            removed = Some(i);
                        }
                        if theme::icon_button(ui, Icon::ChevronDown, tr("Mover para baixo"))
                            .clicked()
                        {
                            moved = Some((i, false));
                        }
                        if theme::icon_button(ui, Icon::ChevronUp, tr("Mover para cima")).clicked()
                        {
                            moved = Some((i, true));
                        }
                    });
                });
            }
            ui.add_space(4.0);
            if theme::button(
                ui,
                tr("Adicionar arquivo…"),
                BtnOpts::new(Btn::Secondary)
                    .icon(Icon::Plus)
                    .small()
                    .min_width(ui.available_width()),
            )
            .clicked()
            {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter(
                        tr("Vídeo e áudio"),
                        &[
                            "mp4", "mkv", "mov", "webm", "avi", "m4v", "mp3", "wav", "flac", "ogg",
                            "m4a", "aac",
                        ],
                    )
                    .pick_file()
                {
                    list.push(p.to_string_lossy().to_string());
                    changed = true;
                }
            }
            if let Some(i) = removed {
                list.remove(i);
                changed = true;
            } else if let Some((i, up)) = moved {
                let j = if up { i.checked_sub(1) } else { Some(i + 1) };
                if let Some(j) = j.filter(|j| *j < list.len()) {
                    list.swap(i, j);
                    changed = true;
                }
            }
            if changed {
                set_media_playlist(it, list);
            }

            ui.add_space(6.0);
            let mut loop_on = extra_bool_of(it, "loop", true);
            if ui
                .add(GlassToggle::new(&mut loop_on).label(tr("Repetir (loop)")))
                .changed()
            {
                it.settings.extra.insert("loop".to_string(), json!(loop_on));
                changed = true;
            }
            ui.add_space(4.0);
            let mut restart = it.settings.restart_on_show.unwrap_or(false);
            if ui
                .add(GlassToggle::new(&mut restart).label(tr("Reiniciar ao mostrar")))
                .changed()
            {
                it.settings.restart_on_show = Some(restart);
                changed = true;
            }
            ui.add_space(4.0);
            let mut close = extra_bool_of(it, "closeWhenInactive", false);
            if ui
                .add(GlassToggle::new(&mut close).label(tr("Fechar o arquivo quando inativo")))
                .changed()
            {
                it.settings
                    .extra
                    .insert("closeWhenInactive".to_string(), json!(close));
                changed = true;
            }
        });
    changed
}

/// Cartão do slideshow: pasta, tempo por slide, ordem aleatória e loop.
fn show_slideshow_props(
    ui: &mut Ui,
    it: &mut SceneItem,
    prism: &egui_prismglass::PrismTheme,
) -> bool {
    let mut changed = false;
    GlassCard::new()
        .elevation(GlassElevation::Subtle)
        .padding(Margin::same(10))
        .fill_width(true)
        .show(ui, |ui| {
            theme::section_heading(ui, tr("SLIDESHOW DE IMAGENS"), prism);
            ui.add_space(6.0);
            let folder = it
                .settings
                .path
                .clone()
                .unwrap_or_else(|| tr("Nenhuma pasta").to_string());
            ui.label(
                RichText::new(truncate(&folder, 40))
                    .size(11.0)
                    .color(prism.palette.text_secondary),
            );
            ui.add_space(6.0);
            if theme::button(
                ui,
                tr("Trocar pasta…"),
                BtnOpts::new(Btn::Secondary)
                    .icon(Icon::Folder)
                    .small()
                    .min_width(ui.available_width()),
            )
            .clicked()
            {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    it.settings.path = Some(dir.to_string_lossy().to_string());
                    changed = true;
                }
            }
            ui.add_space(6.0);
            let mut secs = it
                .settings
                .extra
                .get("slideDurationMs")
                .and_then(Value::as_u64)
                .unwrap_or(5000)
                .div_ceil(1000)
                .clamp(1, 600);
            ui.horizontal(|ui| {
                ui.label(tr("Tempo por slide:"));
                if ui
                    .add(egui::DragValue::new(&mut secs).range(1..=600).suffix(" s"))
                    .changed()
                {
                    it.settings
                        .extra
                        .insert("slideDurationMs".to_string(), json!(secs * 1000));
                    changed = true;
                }
            });
            ui.add_space(4.0);
            let mut loop_on = extra_bool_of(it, "loop", true);
            if ui
                .add(GlassToggle::new(&mut loop_on).label(tr("Repetir (loop)")))
                .changed()
            {
                it.settings.extra.insert("loop".to_string(), json!(loop_on));
                changed = true;
            }
            ui.add_space(4.0);
            let mut random = extra_bool_of(it, "random", false);
            if ui
                .add(GlassToggle::new(&mut random).label(tr("Ordem aleatória")))
                .changed()
            {
                it.settings
                    .extra
                    .insert("random".to_string(), json!(random));
                changed = true;
            }
        });
    changed
}

/// Cartão do texto: "Ler de arquivo" faz o texto acompanhar um arquivo (ex.: "tocando agora").
fn show_text_file_props(
    ui: &mut Ui,
    it: &mut SceneItem,
    prism: &egui_prismglass::PrismTheme,
) -> bool {
    let mut changed = false;
    GlassCard::new()
        .elevation(GlassElevation::Subtle)
        .padding(Margin::same(10))
        .fill_width(true)
        .show(ui, |ui| {
            theme::section_heading(ui, tr("TEXTO"), prism);
            ui.add_space(6.0);
            let current = it
                .settings
                .extra
                .get("textFile")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string);
            match &current {
                Some(path) => {
                    ui.label(
                        RichText::new(format!(
                            "{}: {}",
                            tr("Lendo de"),
                            truncate(&file_name_of(path), 28)
                        ))
                        .size(11.0)
                        .color(prism.palette.text_secondary),
                    );
                }
                None => {
                    ui.label(
                        RichText::new(tr("Texto fixo (digitado na fonte)"))
                            .size(11.0)
                            .color(prism.palette.text_secondary),
                    );
                }
            }
            ui.add_space(6.0);
            if theme::button(
                ui,
                tr("Ler de arquivo…"),
                BtnOpts::new(Btn::Secondary)
                    .icon(Icon::Text)
                    .small()
                    .min_width(ui.available_width()),
            )
            .clicked()
            {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter(tr("Texto"), &["txt", "md", "csv", "log"])
                    .pick_file()
                {
                    it.settings
                        .extra
                        .insert("textFile".to_string(), json!(p.to_string_lossy()));
                    changed = true;
                }
            }
            if current.is_some() {
                ui.add_space(4.0);
                if theme::button(
                    ui,
                    tr("Usar texto fixo"),
                    BtnOpts::new(Btn::Ghost)
                        .small()
                        .min_width(ui.available_width()),
                )
                .clicked()
                {
                    it.settings.extra.remove("textFile");
                    changed = true;
                }
            }
        });
    changed
}

// ------------------------------------------------------------------ Sidebar Direita: Multichat

pub(crate) fn show_chat_panel(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();

    theme::dock_header(ui, tr("Multichat ao vivo"), None, &prism, |ui| {
        if theme::icon_button(ui, Icon::Refresh, tr("Reconectar Twitch, YouTube e Kick")).clicked()
        {
            let engine = app.engine.clone();
            app.rt.spawn(async move {
                let _ = engine
                    .handle_command("multichat_reconnect", Value::Null)
                    .await;
            });
        }
    });

    let feed_h = (ui.available_height() - 46.0).max(120.0);
    egui::ScrollArea::vertical()
        .id_salt("multichat_feed")
        .stick_to_bottom(true)
        .max_height(feed_h)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.chat_messages.is_empty() {
                ui.add_space(24.0);
                theme::empty_state(
                    ui,
                    Icon::Chat,
                    tr("O chat aparece aqui"),
                    tr("Conecte Twitch, YouTube ou Kick em Destinos\npara acompanhar o chat unificado."),
                );
                ui.vertical_centered(|ui| {
                    if theme::button(
                        ui,
                        tr("Abrir Destinos"),
                        BtnOpts::new(Btn::Secondary).icon(Icon::Broadcast).small(),
                    )
                    .clicked()
                    {
                        app.active_tab = NavTab::Destinations;
                    }
                });
            }
            for msg in &app.chat_messages {
                let (plat_lbl, plat_col) = match msg.platform {
                    ChatPlatform::Twitch => ("TW", theme::TWITCH),
                    ChatPlatform::Youtube => ("YT", theme::YOUTUBE),
                    ChatPlatform::Kick => ("KK", theme::KICK),
                };
                let text_body: String = msg
                    .fragments
                    .iter()
                    .map(|f| match f {
                        ChatFragment::Text { text } => text.as_str(),
                        ChatFragment::Emote { name, .. } => name.as_str(),
                    })
                    .collect();

                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    theme::chip(ui, plat_lbl, plat_col);
                    ui.label(theme::text(
                        ui,
                        &msg.name,
                        12.5,
                        FontWeight::Semibold,
                        prism.palette.text_primary,
                    ));
                    ui.label(theme::text(
                        ui,
                        text_body,
                        12.5,
                        FontWeight::Regular,
                        prism.palette.text_secondary,
                    ));
                });
                ui.add_space(5.0);
            }
        });

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut app.chat_input)
                .desired_width((ui.available_width() - 40.0).max(80.0))
                .margin(Margin::symmetric(10, 7))
                .hint_text(tr("Enviar no chat da Twitch…")),
        );
        let send = (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            || theme::button(
                ui,
                "",
                BtnOpts::new(Btn::Accent).icon(Icon::Send).height(32.0),
            )
            .on_hover_text(tr("Enviar (Enter)"))
            .clicked();
        if send && !app.chat_input.trim().is_empty() {
            let text = app.chat_input.trim().to_string();
            app.chat_input.clear();
            let engine = app.engine.clone();
            let tx = app.bg_tx.clone();
            app.rt.spawn(async move {
                let res = engine
                    .handle_command("twitch_send_chat", json!({ "message": text }))
                    .await;
                if res.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                    let err = res
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or(tr("Conecte a Twitch em Destinos para enviar mensagens."));
                    let _ = tx.send(BgUiMsg::Toast {
                        message: err.to_string(),
                        is_error: true,
                    });
                }
            });
        }
    });
}

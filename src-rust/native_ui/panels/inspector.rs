//! Inspetor lateral: Propriedades da fonte selecionada e Multichat.

#[allow(unused_imports)]
use super::*;
use crate::protocol::{BlendMode, SourceSettings, SourceTransform, VideoFilter, VideoFilterKind};
use crate::text_source::{parse_rgba, text_capture_key};
use crate::video_filters::parse_hex_rgb;

/// Seção do inspetor sem cartão (SPEC §3.3): hairline acima, sem fundo nem borda. Só o padding
/// vertical vale; a largura é a do painel.
struct InspectorSection {
    pad: Margin,
}

impl InspectorSection {
    fn new() -> Self {
        Self {
            pad: Margin::symmetric(0, 12),
        }
    }

    fn padding(mut self, pad: Margin) -> Self {
        self.pad = Margin {
            left: 0,
            right: 0,
            top: pad.top.max(10),
            bottom: pad.bottom.max(12),
        };
        self
    }

    fn show<R>(self, ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
        let p = theme::palette(ui.ctx());
        let (rule, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
        ui.painter()
            .hline(rule.x_range(), rule.top(), egui::Stroke::new(1.0, p.line));
        Frame::NONE
            .inner_margin(self.pad)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(ui)
            })
            .inner
    }
}

// ------------------------------------------------------------------ Sidebar Direita: Propriedades

pub(crate) fn show_properties_panel(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    // Canvas base (ver `VideoSettings`): o painel mostra a posição em pixels do canvas real.
    let base_w = app.settings.video.base_width as f32;
    let base_h = app.settings.video.base_height as f32;
    let prism = ui.ctx().prism_theme();

    let Some(sel_id) = app.selected_item_id.clone() else {
        ui.add_space(28.0);
        ui.vertical_centered(|ui| {
            ui.label(theme::text(
                ui,
                tr("Selecione uma fonte no palco ou na lista"),
                12.5,
                FontWeight::Regular,
                prism.palette.text_muted,
            ));
            ui.add_space(12.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(((ui.available_width() - 190.0) * 0.5).max(0.0));
                if theme::button(
                    ui,
                    tr("Tela"),
                    BtnOpts::new(Btn::Secondary).icon(Icon::Monitor).small(),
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
    // Texto da fonte: cópia alterada das configurações e se a mudança entra no desfazer.
    let mut pending_text: Option<(SourceSettings, bool)> = None;
    let mut pending_fit_text = false;
    let mut ndi_list_requested = false;
    // Quadro atual do texto renderizado (para ajustar a caixa), lido antes do painel.
    let text_frame_px = (item_snapshot.source_type == SourceType::TextSource)
        .then(|| {
            app.engine.capture.lock().ok().and_then(|cm| {
                cm.get_frame(&text_capture_key(&sel_id))
                    .map(|f| (f.width, f.height))
            })
        })
        .flatten();
    // Lista de filtros de vídeo editada e se a edição entra no desfazer (`true` em ações discretas).
    let mut pending_filters: Option<(Vec<VideoFilter>, bool)> = None;
    let mut pending_plugin_filter: Option<super::settings_plugins::PluginFilterAction> = None;
    let plugin_filter_options = super::settings_plugins::video_filter_options(app);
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
            // Cabeçalho (SPEC §3.3): ícone em quadrado de 30 px `INK_3`, nome 14/600 e subtítulo
            // `FG_3` com o tipo da fonte. O nome é cortado com reticências.
            let p = theme::palette(ui.ctx());
            ui.horizontal(|ui| {
                let (sq, _) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(sq, egui::CornerRadius::same(8), p.ink_3);
                crate::native_ui::icons::paint_icon(
                    ui.painter(),
                    egui::Rect::from_center_size(sq.center(), Vec2::splat(16.0)),
                    source_icon(item_snapshot.source_type),
                    p.fg_2,
                );
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.add(
                        egui::Label::new(theme::text(
                            ui,
                            item_snapshot.name.clone(),
                            14.0,
                            FontWeight::Semibold,
                            prism.palette.text_primary,
                        ))
                        .truncate(),
                    )
                    .on_hover_text(&item_snapshot.name);
                    ui.label(theme::text(
                        ui,
                        source_type_badge(item_snapshot.source_type),
                        11.5,
                        FontWeight::Regular,
                        prism.palette.text_muted,
                    ));
                });
            });

            ui.add_space(12.0);

            // Seção específica por tipo de fonte
            if matches!(
                item_snapshot.source_type,
                SourceType::ScreenCapture | SourceType::WindowCapture
            ) {
                InspectorSection::new()
                    .padding(Margin::same(11))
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
                        ui.horizontal(|ui| {
                            // Ainda conectando (sem estado conhecido): spinner ao lado do status.
                            if status.is_none() {
                                ui.add(egui::Spinner::new().size(14.0));
                            }
                            ui.add(GlassBadge::new(badge_txt).variant(badge_var).dot(true));
                        });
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
                            if has_audio {
                                // Já vinculado: só informa (sem moldura de botão desativado).
                                let ok = prism.palette.success;
                                ui.horizontal_wrapped(|ui| {
                                    theme::icon(ui, Icon::Check, 14.0, ok);
                                    ui.label(theme::text(
                                        ui,
                                        tr("Áudio desta janela vinculado"),
                                        12.0,
                                        FontWeight::Medium,
                                        ok.gamma_multiply(0.9),
                                    ));
                                });
                            } else if theme::button(
                                ui,
                                tr("Capturar áudio da janela"),
                                BtnOpts::new(Btn::Ghost)
                                    .icon(Icon::Volume)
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
                InspectorSection::new()
                    .padding(Margin::same(11))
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
                        InspectorSection::new()
                            .padding(Margin::same(10))
                            .show(ui, |ui| {
                                ui.label(tr("Cena de origem"));
                                let current = it.settings.scene_id.clone().unwrap_or_default();
                                let current_name = scene_options
                                    .iter()
                                    .find(|(id, _)| *id == current)
                                    .map(|(_, name)| name.as_str())
                                    .unwrap_or(tr("Escolher cena…"));
                                theme::GlassCombo::from_id_salt("scene_source_pick")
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
                        InspectorSection::new()
                            .padding(Margin::same(10))
                            .show(ui, |ui| {
                                let mut hex = it
                                    .settings
                                    .color
                                    .clone()
                                    .unwrap_or_else(|| "#1c1c19".to_string());
                                ui.horizontal(|ui| {
                                    ui.label(tr("Cor HEX:"));
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(&mut hex)
                                                .desired_width(f32::INFINITY),
                                        )
                                        .changed()
                                    {
                                        it.settings.color = Some(hex);
                                        dirty = true;
                                    }
                                });
                            });
                        ui.add_space(8.0);
                    }

                    if it.source_type == SourceType::BrowserSource {
                        InspectorSection::new()
                            .padding(Margin::same(10))
                            .show(ui, |ui| {
                                let mut url = it.settings.url.clone().unwrap_or_default();
                                ui.label(tr("URL do Widget:"));
                                if ui
                                    .add(
                                        egui::TextEdit::singleline(&mut url)
                                            .desired_width(f32::INFINITY),
                                    )
                                    .changed()
                                {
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
                    if it.source_type == SourceType::NdiSource {
                        let (changed, list) = show_ndi_props(ui, it, &prism);
                        dirty |= changed;
                        ndi_list_requested |= list;
                        ui.add_space(8.0);
                    }
                    if it.source_type == SourceType::ImageSlideshow {
                        dirty |= show_slideshow_props(ui, it, &prism);
                        ui.add_space(8.0);
                    }
                    if it.source_type == SourceType::TextSource {
                        let mut work = it.settings.clone();
                        let outcome = show_text_props(ui, &mut work, &prism, text_frame_px);
                        if outcome.changed {
                            pending_text = Some((work, outcome.record_undo));
                        }
                        if outcome.fit_box {
                            pending_fit_text = true;
                        }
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
                    InspectorSection::new()
                        .padding(Margin::same(11))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                theme::section_heading(ui, tr("Posição e tamanho"), &prism);
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(theme::num_text(
                                        ui,
                                        format!(
                                            "{} {}×{}",
                                            tr("px em"),
                                            // Canvas em edição: no 9:16 é o vertical (ex.: 1080×1920).
                                            cw as i32,
                                            ch as i32
                                        ),
                                        10.5,
                                        FontWeight::Regular,
                                        prism.palette.text_muted,
                                    ));
                                });
                            });
                            ui.add_space(6.0);

                            let mut px_x = (tf.x * cw).round() as i32;
                            let mut px_y = (tf.y * ch).round() as i32;
                            let mut px_w = (tf.width * cw).round() as i32;
                            let mut px_h = (tf.height * ch).round() as i32;

                            // Campos com rótulo interno (X, Y, L, A), dois por linha (SPEC §2).
                            let fw = ((ui.available_width() - 8.0) * 0.5).max(60.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let rx = theme::labeled_field(ui, "X", fw, |ui| {
                                    ui.add(egui::DragValue::new(&mut px_x).speed(2))
                                });
                                if rx.changed() {
                                    tf.x = px_x as f32 / cw;
                                    dirty = true;
                                }
                                let ry = theme::labeled_field(ui, "Y", fw, |ui| {
                                    ui.add(egui::DragValue::new(&mut px_y).speed(2))
                                });
                                if ry.changed() {
                                    tf.y = px_y as f32 / ch;
                                    dirty = true;
                                }
                            });
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let rw = theme::labeled_field(ui, tr("L"), fw, |ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut px_w).range(32..=7680).speed(4),
                                    )
                                });
                                if rw.changed() {
                                    tf.width = px_w as f32 / cw;
                                    dirty = true;
                                }
                                let rh = theme::labeled_field(ui, tr("A"), fw, |ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut px_h).range(32..=7680).speed(4),
                                    )
                                });
                                if rh.changed() {
                                    tf.height = px_h as f32 / ch;
                                    dirty = true;
                                }
                            });

                            ui.add_space(8.0);
                            ui.horizontal_wrapped(|ui| {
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
                    InspectorSection::new()
                        .padding(Margin::same(11))
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("Transformação"), &prism);
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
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
                                if theme::button(ui, "-90°", BtnOpts::new(Btn::Secondary).small())
                                    .on_hover_text(tr("Girar -90°"))
                                    .clicked()
                                {
                                    ntf.rotation_deg = norm_deg(ntf.rotation_deg - 90.0);
                                    tf_changed = Some(true);
                                }
                                if theme::button(ui, "+90°", BtnOpts::new(Btn::Secondary).small())
                                    .on_hover_text(tr("Girar +90°"))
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
                            {
                                ui.label(tr("Modo de mesclagem"));
                                let before = ntf.blend_mode;
                                theme::GlassCombo::from_id_salt("tf_blend_mode")
                                    .width(ui.available_width())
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
                            }
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(tr("Alinhamento"))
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
                    InspectorSection::new()
                        .padding(Margin::same(11))
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("Recorte (%) · Alt + arrastar"), &prism);
                            ui.add_space(6.0);
                            let mut ct = (tf.crop_top.unwrap_or(0.0) * 100.0).round();
                            let mut cb = (tf.crop_bottom.unwrap_or(0.0) * 100.0).round();
                            let mut cl = (tf.crop_left.unwrap_or(0.0) * 100.0).round();
                            let mut cr = (tf.crop_right.unwrap_or(0.0) * 100.0).round();

                            // Quatro campos com rótulo interno (↑ ↓ ← →), em uma linha (SPEC §3.3).
                            let fw = ((ui.available_width() - 18.0) / 4.0).max(40.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let r_top = theme::labeled_field(ui, "↑", fw, |ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut ct).range(0.0..=85.0).suffix("%"),
                                    )
                                });
                                if r_top.changed() {
                                    tf.crop_top = Some(ct / 100.0);
                                    dirty = true;
                                }
                                let r_bottom = theme::labeled_field(ui, "↓", fw, |ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut cb).range(0.0..=85.0).suffix("%"),
                                    )
                                });
                                if r_bottom.changed() {
                                    tf.crop_bottom = Some(cb / 100.0);
                                    dirty = true;
                                }
                                let r_left = theme::labeled_field(ui, "←", fw, |ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut cl).range(0.0..=85.0).suffix("%"),
                                    )
                                });
                                if r_left.changed() {
                                    tf.crop_left = Some(cl / 100.0);
                                    dirty = true;
                                }
                                let r_right = theme::labeled_field(ui, "→", fw, |ui| {
                                    ui.add(
                                        egui::DragValue::new(&mut cr).range(0.0..=85.0).suffix("%"),
                                    )
                                });
                                if r_right.changed() {
                                    tf.crop_right = Some(cr / 100.0);
                                    dirty = true;
                                }
                            });
                        });

                    ui.add_space(8.0);

                    // Cartão de Estilo Visual da Fonte
                    InspectorSection::new()
                        .padding(Margin::same(11))
                        .show(ui, |ui| {
                            theme::section_heading(ui, tr("Aparência"), &prism);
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

            ui.add_space(8.0);
            InspectorSection::new()
                .padding(Margin::same(11))
                .show(ui, |ui| {
                    let mut nf = item_snapshot.video_filters.clone();
                    if let Some(commit) = show_filters_section(ui, &mut nf, &prism) {
                        pending_filters = Some((nf, commit));
                    }
                    ui.add_space(6.0);
                    if let Some(a) = super::settings_plugins::plugin_filter_menu(
                        ui,
                        "insp-plugin-filters",
                        &item_snapshot.plugin_filters,
                        &plugin_filter_options,
                        tr("Nenhum plugin com filtros de vídeo ativo."),
                    ) {
                        pending_plugin_filter = Some(a);
                    }
                });
        });

    if let Some((new_settings, record_undo)) = pending_text {
        if record_undo {
            app.push_undo();
        }
        if let Some(sc) = app.editing_scene_mut() {
            if let Some(it) = sc.items.iter_mut().find(|i| i.id == sel_id) {
                it.settings = new_settings;
                dirty = true;
            }
        }
    }
    if let Some(action) = pending_plugin_filter {
        if action.commits() {
            app.push_undo();
        }
        if let Some(sc) = app.editing_scene_mut() {
            if let Some(it) = sc.items.iter_mut().find(|i| i.id == sel_id) {
                action.apply(&mut it.plugin_filters);
                dirty = true;
            }
        }
    }

    if let Some((nf, commit)) = pending_filters {
        if commit {
            app.push_undo();
        }
        if let Some(sc) = app.editing_scene_mut() {
            if let Some(it) = sc.items.iter_mut().find(|i| i.id == sel_id) {
                it.video_filters = nf;
                dirty = true;
            }
        }
    }
    if pending_fit_text {
        if let (Some((fw, fh)), Some(base)) = (text_frame_px, app.editing_scene()) {
            if let Some(it) = base.items.iter().find(|i| i.id == sel_id) {
                let mut ntf = if vertical {
                    it.vertical_transform.clone()
                } else {
                    it.transform.clone()
                };
                let (cw, ch) = if vertical {
                    (base_h, base_w)
                } else {
                    (base_w, base_h)
                };
                ntf.width = fw as f32 / cw;
                ntf.height = fh as f32 / ch;
                pending_tf = Some((ntf, true));
            }
        }
    }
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
    if ndi_list_requested {
        super::settings_ndi::request_sources(app);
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

/// Slider que preenche a largura disponível (reserva ~64 pt para o campo numérico ao lado).
fn fill_slider(
    ui: &mut Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
) -> egui::Response {
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = (ui.available_width() - 64.0).max(60.0);
        ui.add(egui::Slider::new(value, range))
    })
    .inner
}

/// Largura ocupada por `n` botões de ícone (24 pt) lado a lado.
fn icon_buttons_width(ui: &Ui, n: usize) -> f32 {
    n as f32 * 24.0 + n.saturating_sub(1) as f32 * ui.spacing().item_spacing.x
}

/// Em linha `horizontal_wrapped`: se os `trailing_w` pt seguintes cabem na linha atual, empurra-os
/// para a borda direita; senão não faz nada e eles quebram para a linha de baixo.
fn push_right(ui: &mut Ui, trailing_w: f32) {
    let free = ui.available_width() - trailing_w - ui.spacing().item_spacing.x;
    if free > 0.0 {
        ui.add_space(free);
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
/// Propriedades de `Fonte NDI`: fonte da rede (lista + "Procurar" + nome manual) e banda.
/// Devolve `(alterou, pediu_lista)`; o pedido é executado por quem tem acesso ao motor.
fn show_ndi_props(
    ui: &mut Ui,
    it: &mut SceneItem,
    prism: &egui_prismglass::PrismTheme,
) -> (bool, bool) {
    let mut changed = false;
    let mut list_requested = false;
    let snap = super::settings_ndi::snapshot();
    InspectorSection::new()
        .padding(Margin::same(10))
        .show(ui, |ui| {
            theme::section_heading(ui, tr("Fonte NDI"), prism);
            ui.add_space(6.0);
            if snap.found == Some(false) {
                ui.label(
                    RichText::new(tr(crate::ndi::RUNTIME_NOT_FOUND))
                        .size(11.5)
                        .color(prism.palette.text_secondary),
                );
            }
            let mut name = it
                .settings
                .extra
                .get("ndiName")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut picked: Option<String> = None;
            ui.horizontal(|ui| {
                let label = if name.is_empty() {
                    tr("Selecione uma fonte…").to_string()
                } else {
                    name.clone()
                };
                theme::GlassCombo::from_id_salt(("ndi-source", it.id.clone()))
                    .selected_text(label)
                    .width((ui.available_width() - 90.0).max(60.0))
                    .show_ui(ui, |ui| {
                        for src in &snap.sources {
                            if ui.selectable_label(*src == name, src).clicked() {
                                picked = Some(src.clone());
                            }
                        }
                    });
                if theme::button(ui, tr("Procurar"), BtnOpts::new(Btn::Secondary)).clicked() {
                    list_requested = true;
                }
            });
            if let Some(p) = picked {
                name = p;
                changed = true;
            }
            if snap.sources_loaded && snap.sources.is_empty() && snap.sources_error.is_none() {
                ui.label(
                    RichText::new(tr("Nenhuma fonte encontrada na rede."))
                        .size(11.5)
                        .color(prism.palette.text_secondary),
                );
            }
            if let Some(err) = snap.sources_error.as_deref() {
                ui.label(
                    RichText::new(err)
                        .size(11.5)
                        .color(prism.palette.text_secondary),
                );
            }
            ui.add_space(4.0);
            if ui
                .add(
                    egui::TextEdit::singleline(&mut name)
                        .hint_text(tr("Nome da fonte"))
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                changed = true;
            }
            if changed {
                it.settings.extra.insert("ndiName".to_string(), json!(name));
            }
            ui.add_space(6.0);
            let mut low = extra_bool_of(it, "lowBandwidth", false);
            if ui
                .add(GlassToggle::new(&mut low).label(tr("Baixa largura de banda")))
                .changed()
            {
                it.settings
                    .extra
                    .insert("lowBandwidth".to_string(), json!(low));
                changed = true;
            }
        });
    (changed, list_requested)
}

fn show_media_props(ui: &mut Ui, it: &mut SceneItem, prism: &egui_prismglass::PrismTheme) -> bool {
    let mut changed = false;
    InspectorSection::new()
        .padding(Margin::same(10))
        .show(ui, |ui| {
            theme::section_heading(ui, tr("Arquivo de mídia"), prism);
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
                    // Nome cortado com "…" conforme a largura; os 3 botões ficam sempre à direita.
                    let trailing = icon_buttons_width(ui, 3);
                    let name_w =
                        (ui.available_width() - trailing - ui.spacing().item_spacing.x).max(40.0);
                    ui.scope(|ui| {
                        ui.set_max_width(name_w);
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("{}. {}", i + 1, file_name_of(path)))
                                    .size(11.5)
                                    .color(prism.palette.text_primary),
                            )
                            .truncate(),
                        )
                        .on_hover_text(path);
                    });
                    push_right(ui, trailing);
                    if theme::icon_button(ui, Icon::ChevronUp, tr("Mover para cima")).clicked() {
                        moved = Some((i, true));
                    }
                    if theme::icon_button(ui, Icon::ChevronDown, tr("Mover para baixo")).clicked() {
                        moved = Some((i, false));
                    }
                    if theme::icon_button(ui, Icon::Close, tr("Remover da playlist")).clicked() {
                        removed = Some(i);
                    }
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
    InspectorSection::new()
        .padding(Margin::same(10))
        .show(ui, |ui| {
            theme::section_heading(ui, tr("Slideshow de imagens"), prism);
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
/// Resultado da seção TEXTO: mudança nos ajustes, se deve gerar um passo de desfazer e
/// pedido para ajustar a caixa da fonte ao tamanho do texto.
#[derive(Default)]
struct TextPropsOutcome {
    changed: bool,
    record_undo: bool,
    fit_box: bool,
}

/// Cor `#rrggbb` de um campo de `extra`, ou o padrão quando ausente/inválido.
fn text_extra_color(s: &SourceSettings, key: &str, default: [u8; 4]) -> [u8; 4] {
    s.extra
        .get(key)
        .and_then(Value::as_str)
        .and_then(parse_rgba)
        .unwrap_or(default)
}

fn text_extra_f32(s: &SourceSettings, key: &str, default: f32) -> f32 {
    s.extra
        .get(key)
        .and_then(Value::as_f64)
        .map_or(default, |v| v as f32)
}

fn hex_rgb(c: egui::Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

/// Botão de cor que grava `#rrggbb` em `extra[key]`.
fn text_extra_color_button(
    ui: &mut Ui,
    s: &mut SourceSettings,
    key: &str,
    default: [u8; 4],
) -> bool {
    let [r, g, b, _] = text_extra_color(s, key, default);
    let mut col = egui::Color32::from_rgb(r, g, b);
    if ui.color_edit_button_srgba(&mut col).changed() {
        s.extra.insert(key.to_string(), json!(hex_rgb(col)));
        return true;
    }
    false
}

/// Seção TEXTO de fontes de texto: conteúdo (fixo ou de arquivo), fonte, estilo, caixa e quebra.
/// Trabalha sobre uma cópia das configurações; quem chama aplica e grava o desfazer.
fn show_text_props(
    ui: &mut Ui,
    s: &mut SourceSettings,
    prism: &egui_prismglass::PrismTheme,
    frame_px: Option<(u32, u32)>,
) -> TextPropsOutcome {
    let ctx = ui.ctx().clone();
    // Uma sessão de edição (digitação ou arrasto de controle) gera um único passo de desfazer.
    let session = egui::Id::NULL.with("text_props_undo_session");
    if !ctx.egui_is_using_pointer() && ctx.memory(|m| m.focused().is_none()) {
        ctx.data_mut(|d| d.remove::<bool>(session));
    }
    let mut out = TextPropsOutcome::default();
    let mut changed = false;
    InspectorSection::new()
        .padding(Margin::same(10))
        .show(ui, |ui| {
            theme::section_heading(ui, tr("Texto"), prism);
            ui.add_space(6.0);

            // Conteúdo digitado (usado quando não há arquivo lido com sucesso).
            let mut text = s.text.clone().unwrap_or_default();
            if ui
                .add(
                    egui::TextEdit::multiline(&mut text)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .hint_text(tr("Digite o texto…")),
                )
                .changed()
            {
                s.text = Some(text);
                changed = true;
            }
            ui.add_space(4.0);

            // Texto de arquivo (tem precedência sobre o texto digitado quando lido com sucesso).
            let current = s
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
            ui.add_space(4.0);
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
                    s.extra
                        .insert("textFile".to_string(), json!(p.to_string_lossy()));
                    changed = true;
                }
            }
            if current.is_some()
                && theme::button(
                    ui,
                    tr("Usar texto fixo"),
                    BtnOpts::new(Btn::Ghost)
                        .small()
                        .min_width(ui.available_width()),
                )
                .clicked()
            {
                s.extra.remove("textFile");
                changed = true;
            }

            // Fonte: arquivo escolhido pelo usuário ou a embutida.
            ui.add_space(8.0);
            let font_name = s
                .extra
                .get("fontPath")
                .and_then(Value::as_str)
                .filter(|p| !p.trim().is_empty())
                .map(file_name_of);
            ui.label(
                RichText::new(format!(
                    "{}: {}",
                    tr("Fonte"),
                    font_name.unwrap_or_else(|| tr("Padrão embutida").to_string())
                ))
                .size(11.0)
                .color(prism.palette.text_secondary),
            );
            ui.horizontal_wrapped(|ui| {
                if theme::button(
                    ui,
                    tr("Escolher fonte…"),
                    BtnOpts::new(Btn::Secondary).icon(Icon::Text).small(),
                )
                .clicked()
                {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter(tr("Fontes"), &["ttf", "otf", "ttc"])
                        .pick_file()
                    {
                        s.extra
                            .insert("fontPath".to_string(), json!(p.to_string_lossy()));
                        changed = true;
                    }
                }
                if s.extra.contains_key("fontPath")
                    && theme::button(ui, tr("Fonte padrão"), BtnOpts::new(Btn::Ghost).small())
                        .clicked()
                {
                    s.extra.remove("fontPath");
                    changed = true;
                }
            });

            // Estilo: tamanho, cor, opacidade e espaçamento.
            ui.add_space(8.0);
            egui::Grid::new("text_style_grid")
                .num_columns(2)
                .spacing([8.0, 6.0])
                .show(ui, |ui| {
                    ui.label(tr("Tamanho"));
                    let mut size = s.font_size.unwrap_or(48);
                    if ui
                        .add(egui::DragValue::new(&mut size).range(4..=400).suffix(" px"))
                        .changed()
                    {
                        s.font_size = Some(size);
                        changed = true;
                    }
                    ui.end_row();

                    ui.label(tr("Cor do texto"));
                    let [r, g, b, _] = s
                        .color
                        .as_deref()
                        .and_then(parse_rgba)
                        .unwrap_or([0xf1, 0xed, 0xe4, 0xff]);
                    let mut col = egui::Color32::from_rgb(r, g, b);
                    if ui.color_edit_button_srgba(&mut col).changed() {
                        s.color = Some(hex_rgb(col));
                        changed = true;
                    }
                    ui.end_row();
                });
            ui.add_space(4.0);
            ui.label(tr("Opacidade"));
            let mut op = text_extra_f32(s, "textOpacity", 1.0);
            if fill_slider(ui, &mut op, 0.0..=1.0).changed() {
                s.extra.insert("textOpacity".to_string(), json!(op));
                changed = true;
            }
            ui.label(tr("Espaçamento entre linhas"));
            let mut ls = text_extra_f32(s, "lineSpacing", 1.0);
            if fill_slider(ui, &mut ls, 0.5..=3.0).changed() {
                s.extra.insert("lineSpacing".to_string(), json!(ls));
                changed = true;
            }

            // Alinhamento do texto na caixa (horizontal e vertical).
            ui.add_space(6.0);
            ui.label(tr("Alinhamento"));
            let cur_align = s
                .extra
                .get("align")
                .and_then(Value::as_str)
                .unwrap_or("left")
                .to_string();
            ui.horizontal_wrapped(|ui| {
                for (val, label) in [
                    ("left", tr("Esquerda")),
                    ("center", tr("Centro")),
                    ("right", tr("Direita")),
                ] {
                    if theme::button(
                        ui,
                        label,
                        BtnOpts::new(Btn::Ghost).small().selected(cur_align == val),
                    )
                    .clicked()
                    {
                        s.extra.insert("align".to_string(), json!(val));
                        changed = true;
                    }
                }
            });
            let cur_valign = s
                .extra
                .get("valign")
                .and_then(Value::as_str)
                .unwrap_or("top")
                .to_string();
            ui.horizontal_wrapped(|ui| {
                for (val, label) in [
                    ("top", tr("Topo")),
                    ("middle", tr("Meio")),
                    ("bottom", tr("Base")),
                ] {
                    if theme::button(
                        ui,
                        label,
                        BtnOpts::new(Btn::Ghost).small().selected(cur_valign == val),
                    )
                    .clicked()
                    {
                        s.extra.insert("valign".to_string(), json!(val));
                        changed = true;
                    }
                }
            });

            // Quebra de linha, reticências e altura da caixa.
            ui.add_space(6.0);
            ui.label(tr("Largura máxima (0 = sem quebra)"));
            let mut wrap = s
                .extra
                .get("wrapWidth")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            if ui
                .add(
                    egui::DragValue::new(&mut wrap)
                        .range(0..=4096)
                        .suffix(" px"),
                )
                .changed()
            {
                s.extra.insert("wrapWidth".to_string(), json!(wrap));
                changed = true;
            }
            ui.add_space(4.0);
            ui.label(tr("Altura da caixa (0 = automática)"));
            let mut fh = s
                .extra
                .get("frameHeight")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            if ui
                .add(egui::DragValue::new(&mut fh).range(0..=4096).suffix(" px"))
                .changed()
            {
                s.extra.insert("frameHeight".to_string(), json!(fh));
                changed = true;
            }
            ui.add_space(4.0);
            let mut ell = s
                .extra
                .get("ellipsis")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if ui
                .add_enabled(
                    wrap > 0,
                    egui::Checkbox::new(&mut ell, tr("Cortar com reticências")),
                )
                .changed()
            {
                s.extra.insert("ellipsis".to_string(), json!(ell));
                changed = true;
            }

            // Fundo, contorno e sombra: cada um liga/desliga e mostra seus controles.
            ui.add_space(8.0);
            let mut bg_on = s.extra.contains_key("backgroundColor");
            if ui.checkbox(&mut bg_on, tr("Fundo")).changed() {
                if bg_on {
                    s.extra
                        .insert("backgroundColor".to_string(), json!("#000000"));
                } else {
                    s.extra.remove("backgroundColor");
                }
                changed = true;
            }
            if bg_on {
                ui.horizontal_wrapped(|ui| {
                    changed |= text_extra_color_button(ui, s, "backgroundColor", [0, 0, 0, 255]);
                    ui.label(tr("Cor do fundo"));
                });
                ui.label(tr("Opacidade do fundo"));
                let mut bo = text_extra_f32(s, "backgroundOpacity", 1.0);
                if fill_slider(ui, &mut bo, 0.0..=1.0).changed() {
                    s.extra.insert("backgroundOpacity".to_string(), json!(bo));
                    changed = true;
                }
                let mut pad = s.extra.get("padding").and_then(Value::as_u64).unwrap_or(0) as u32;
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(egui::DragValue::new(&mut pad).range(0..=512).suffix(" px"))
                        .changed()
                    {
                        s.extra.insert("padding".to_string(), json!(pad));
                        changed = true;
                    }
                    ui.label(tr("Preenchimento"));
                });
            }

            let mut outline_on = text_extra_f32(s, "outlineWidth", 0.0) > 0.0;
            if ui.checkbox(&mut outline_on, tr("Contorno")).changed() {
                let w = if outline_on { 2.0 } else { 0.0 };
                s.extra.insert("outlineWidth".to_string(), json!(w));
                changed = true;
            }
            if outline_on {
                ui.horizontal_wrapped(|ui| {
                    let mut w = text_extra_f32(s, "outlineWidth", 2.0);
                    if ui
                        .add(egui::DragValue::new(&mut w).range(0.5..=16.0).suffix(" px"))
                        .changed()
                    {
                        s.extra.insert("outlineWidth".to_string(), json!(w));
                        changed = true;
                    }
                    changed |= text_extra_color_button(ui, s, "outlineColor", [0, 0, 0, 255]);
                    ui.label(tr("Espessura e cor"));
                });
            }

            let mut shadow_on = text_extra_f32(s, "shadowX", 0.0) != 0.0
                || text_extra_f32(s, "shadowY", 0.0) != 0.0;
            if ui.checkbox(&mut shadow_on, tr("Sombra")).changed() {
                let d = if shadow_on { 2.0 } else { 0.0 };
                s.extra.insert("shadowX".to_string(), json!(d));
                s.extra.insert("shadowY".to_string(), json!(d));
                changed = true;
            }
            if shadow_on {
                ui.horizontal_wrapped(|ui| {
                    let mut dx = text_extra_f32(s, "shadowX", 2.0).round() as i32;
                    let mut dy = text_extra_f32(s, "shadowY", 2.0).round() as i32;
                    ui.label("X");
                    if ui
                        .add(egui::DragValue::new(&mut dx).range(-256..=256))
                        .changed()
                    {
                        s.extra.insert("shadowX".to_string(), json!(dx));
                        changed = true;
                    }
                    ui.label("Y");
                    if ui
                        .add(egui::DragValue::new(&mut dy).range(-256..=256))
                        .changed()
                    {
                        s.extra.insert("shadowY".to_string(), json!(dy));
                        changed = true;
                    }
                    changed |= text_extra_color_button(ui, s, "shadowColor", [0, 0, 0, 255]);
                });
            }

            // Ajusta a caixa da fonte ao tamanho atual do texto (escala 1:1 com o quadro).
            if frame_px.is_some() {
                ui.add_space(8.0);
                if theme::button(
                    ui,
                    tr("Ajustar caixa ao texto"),
                    BtnOpts::new(Btn::Secondary)
                        .icon(Icon::Layers)
                        .small()
                        .min_width(ui.available_width()),
                )
                .clicked()
                {
                    out.fit_box = true;
                }
            }
        });

    out.changed = changed;
    if changed {
        let open = ctx.data(|d| d.get_temp::<bool>(session)).unwrap_or(false);
        out.record_undo = !open;
        ctx.data_mut(|d| d.insert_temp(session, true));
    }
    out
}

// ------------------------------------------------------------------ Sidebar Direita: Multichat

/// Filtro de plataforma do chat (SPEC §3.3): 0 = todos, 1 = Twitch, 2 = YouTube, 3 = Kick.
fn chat_filter_id() -> egui::Id {
    egui::Id::NULL.with("chat_platform_filter")
}

/// Chip clicável de filtro do chat: pílula de 24 px; ativo com texto `FG` e borda `FG_3`.
fn chat_filter_chip(ui: &mut Ui, label: &str, active: bool) -> egui::Response {
    let p = theme::palette(ui.ctx());
    let g = ui.painter().layout_no_wrap(
        label.to_owned(),
        theme::font(ui, 11.5, FontWeight::Medium),
        p.fg_2,
    );
    let (rect, resp) =
        ui.allocate_exact_size(egui::vec2(g.size().x + 20.0, 24.0), egui::Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let (stroke, text) = if active {
            (p.fg_3, p.fg)
        } else if resp.hovered() {
            (p.line_2, p.fg)
        } else {
            (p.line_2, p.fg_2)
        };
        let painter = ui.painter();
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(12),
            egui::Stroke::new(1.0, stroke),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.center() - g.size() * 0.5, g, text);
    }
    resp
}

pub(crate) fn show_chat_panel(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let p = theme::palette(ui.ctx());
    let filter_id = chat_filter_id();
    let filter: usize = ui
        .ctx()
        .data(|d| d.get_temp::<usize>(filter_id))
        .unwrap_or(0);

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
        if theme::icon_button(ui, Icon::Window, tr("Abrir em janela própria")).clicked() {
            app.chat_detached = true;
        }
    });

    if app.chat_detached {
        // Chat destacado: a aba mostra o aviso e devolve o chat ao painel quando pedido.
        ui.add_space(28.0);
        ui.vertical_centered(|ui| {
            ui.label(theme::text(
                ui,
                tr("O chat está em outra janela"),
                14.0,
                FontWeight::Semibold,
                p.fg,
            ));
            ui.add_space(10.0);
            if theme::button(
                ui,
                tr("Trazer de volta"),
                BtnOpts::new(Btn::Secondary).small(),
            )
            .clicked()
            {
                app.chat_detached = false;
            }
        });
        return;
    }
    chat_body(app, ui, filter_id, filter);
}

/// Corpo do chat: chips de plataforma, mensagens e caixa de resposta. Usado pela aba do painel e
/// pela janela própria; o filtro selecionado fica guardado na memória do egui.
pub(crate) fn chat_body(
    app: &mut PrismCastNativeApp,
    ui: &mut Ui,
    filter_id: egui::Id,
    mut filter: usize,
) {
    let p = theme::palette(ui.ctx());

    // Chips de filtro por plataforma (SPEC §3.3).
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let labels = [tr("Todos"), "Twitch", "YouTube", "Kick"];
        for (i, label) in labels.iter().enumerate() {
            if chat_filter_chip(ui, label, filter == i).clicked() {
                filter = i;
            }
        }
    });
    ui.ctx().data_mut(|d| d.insert_temp(filter_id, filter));
    ui.add_space(8.0);

    let platform_ok = |m: &crate::protocol::MultiChatMessage| match filter {
        1 => m.platform == ChatPlatform::Twitch,
        2 => m.platform == ChatPlatform::Youtube,
        3 => m.platform == ChatPlatform::Kick,
        _ => true,
    };

    // Caixa de resposta no rodapé: raio 12, borda `LINE_2`, fundo `INK_1` (SPEC §3.3).
    let composer_h = 84.0;
    let feed_h = (ui.available_height() - composer_h - 8.0).max(120.0);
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
            for msg in app.chat_messages.iter().filter(|m| platform_ok(m)) {
                let (letter, color) = match msg.platform {
                    ChatPlatform::Twitch => ("T", theme::TWITCH),
                    ChatPlatform::Youtube => ("Y", theme::YOUTUBE),
                    ChatPlatform::Kick => ("K", theme::KICK),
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
                    ui.spacing_mut().item_spacing.x = 8.0;
                    theme::letter_badge(ui, letter, color);
                    ui.label(theme::text(
                        ui,
                        &msg.name,
                        12.5,
                        FontWeight::Semibold,
                        p.fg,
                    ));
                    ui.label(theme::text(ui, text_body, 12.5, FontWeight::Regular, p.fg_2));
                });
                ui.add_space(7.0);
            }
        });

    ui.add_space(8.0);
    let mut send_now = false;
    egui::Frame::NONE
        .stroke(egui::Stroke::new(1.0, p.line_2))
        .corner_radius(egui::CornerRadius::same(12))
        .fill(p.ink_1)
        .inner_margin(Margin {
            left: 12,
            right: 10,
            top: 10,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let resp = ui.add(
                egui::TextEdit::singleline(&mut app.chat_input)
                    .frame(egui::Frame::NONE)
                    .desired_width(ui.available_width())
                    .font(theme::font(ui, 12.5, FontWeight::Regular))
                    .hint_text(
                        egui::RichText::new(tr("Responder no chat da Twitch…")).color(p.fg_3),
                    ),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                send_now = true;
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                // Destino atual do envio: a Twitch (único chat com envio nesta versão).
                theme::chip(ui, "Twitch", p.fg_2);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::button(
                        ui,
                        "",
                        BtnOpts::new(Btn::Accent)
                            .icon(Icon::Send)
                            .height(26.0)
                            .pill(true),
                    )
                    .on_hover_text(tr("Enviar (Enter)"))
                    .clicked()
                    {
                        send_now = true;
                    }
                });
            });
        });

    if send_now && !app.chat_input.trim().is_empty() {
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
}

/// Janela própria do chat (SPEC §3.6): viewport separada de 420×640 com título "Chat · PrismCast",
/// cabeçalho "● Ao vivo · cronômetro" (ou "Fora do ar") e o mesmo corpo do painel. Fechar a janela
/// devolve o chat ao painel. Sem viewports múltiplos, o egui a mostra como janela flutuante.
pub(crate) fn show_chat_window(app: &mut PrismCastNativeApp, ctx: &Context) {
    if !app.chat_detached {
        return;
    }
    let mut builder = egui::ViewportBuilder::default()
        .with_title(tr("Chat · PrismCast"))
        .with_inner_size([420.0, 640.0])
        .with_min_inner_size([320.0, 360.0]);
    if let Some(icon) = crate::native_ui::load_app_icon() {
        builder = builder.with_icon(std::sync::Arc::new(icon));
    }
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("prismcast-chat-window"),
        builder,
        |ui, _class| {
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                app.chat_detached = false;
                return;
            }
            let p = theme::palette(ui.ctx());
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(p.black).inner_margin(Margin::same(12)))
                .show(ui, |ui| {
                    chat_window_header(app, ui, &p);
                    ui.add_space(8.0);
                    let filter_id = chat_filter_id();
                    let filter = ui
                        .ctx()
                        .data(|d| d.get_temp::<usize>(filter_id))
                        .unwrap_or(0);
                    chat_body(app, ui, filter_id, filter);
                });
        },
    );
}

/// Cabeçalho da janela do chat: ponto vermelho, "Ao vivo" e o cronômetro mono; ou "Fora do ar".
fn chat_window_header(app: &PrismCastNativeApp, ui: &mut Ui, p: &theme::Palette) {
    ui.horizontal(|ui| {
        if let Some(secs) = live_uptime(app).filter(|_| app.multistream.active) {
            theme::status_dot(ui, theme::SPEC_RED, false);
            ui.label(theme::text(
                ui,
                tr("Ao vivo"),
                12.0,
                FontWeight::Medium,
                p.fg_2,
            ));
            ui.label(theme::num_text(
                ui,
                theme::format_hms(secs),
                12.0,
                FontWeight::Regular,
                p.fg_3,
            ));
        } else {
            theme::status_dot(ui, p.fg_4, false);
            ui.label(theme::text(
                ui,
                tr("Fora do ar"),
                12.0,
                FontWeight::Regular,
                p.fg_3,
            ));
        }
    });
}

// ------------------------------------------------------------------ Filtros de vídeo (FILTROS)

/// Ordem dos tipos no menu "Adicionar filtro" (índices de [`default_filter_kind`]).
const FILTER_MENU_LEN: usize = 8;

/// Filtro novo com parâmetros padrão para o índice do menu.
fn default_filter_kind(idx: usize) -> VideoFilterKind {
    match idx {
        0 => VideoFilterKind::ChromaKey {
            key_color: "#00ff00".into(),
            similarity: 0.4,
            smoothness: 0.08,
            spill: 0.1,
        },
        1 => VideoFilterKind::ColorKey {
            key_color: "#00ff00".into(),
            similarity: 0.4,
            smoothness: 0.08,
        },
        2 => VideoFilterKind::ColorCorrection {
            gamma: 0.0,
            contrast: 0.0,
            brightness: 0.0,
            saturation: 0.0,
            hue_shift: 0.0,
            opacity: 1.0,
        },
        3 => VideoFilterKind::Lut {
            path: String::new(),
            amount: 1.0,
        },
        4 => VideoFilterKind::ImageMask {
            path: String::new(),
            use_luma: false,
            invert: false,
        },
        5 => VideoFilterKind::Sharpen { amount: 0.3 },
        6 => VideoFilterKind::Scroll {
            speed_x: 30.0,
            speed_y: 0.0,
        },
        _ => VideoFilterKind::RenderDelay { delay_ms: 100 },
    }
}

fn filter_kind_label(kind: &VideoFilterKind) -> &'static str {
    match kind {
        VideoFilterKind::ChromaKey { .. } => tr("Chroma key"),
        VideoFilterKind::ColorKey { .. } => tr("Color key"),
        VideoFilterKind::ColorCorrection { .. } => tr("Correção de cor"),
        VideoFilterKind::Lut { .. } => tr("LUT"),
        VideoFilterKind::ImageMask { .. } => tr("Máscara de imagem"),
        VideoFilterKind::Sharpen { .. } => tr("Nitidez"),
        VideoFilterKind::Scroll { .. } => tr("Rolagem"),
        VideoFilterKind::RenderDelay { .. } => tr("Atraso de render"),
    }
}

fn hex_of(rgb: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2])
}

/// Acumula o resultado de um controle: qualquer mudança com `commit` verdadeiro entra no desfazer.
fn note_change(acc: &mut Option<bool>, change: Option<bool>) {
    if let Some(c) = change {
        *acc = Some(acc.unwrap_or(false) || c);
    }
}

/// Controle deslizante; devolve `Some(commit)` quando mudou. Durante um arrasto só o
/// primeiro quadro entra no desfazer.
fn filter_slider(
    ui: &mut Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    label: &str,
) -> Option<bool> {
    let r = ui.add(GlassSlider::new(value, range).label(label).decimals(2));
    r.changed().then(|| r.drag_started() || !r.dragged())
}

enum FilterAction {
    Up,
    Down,
    Remove,
}

/// Seção FILTROS do inspetor. Edita `filters` no lugar e devolve `Some(commit)` quando mudou.
fn show_filters_section(
    ui: &mut Ui,
    filters: &mut Vec<VideoFilter>,
    prism: &egui_prismglass::PrismTheme,
) -> Option<bool> {
    let mut commit: Option<bool> = None;
    theme::section_heading(ui, tr("Filtros"), prism);
    ui.add_space(6.0);
    if filters.is_empty() {
        ui.label(tr("Nenhum filtro aplicado."));
    }

    let len = filters.len();
    let mut action: Option<(usize, FilterAction)> = None;
    for (i, f) in filters.iter_mut().enumerate() {
        ui.push_id(i, |ui| {
            // Se o interruptor e os 3 botões não cabem juntos, os botões quebram para a linha de baixo.
            ui.horizontal_wrapped(|ui| {
                let mut en = f.enabled;
                if ui
                    .add(GlassToggle::new(&mut en).label(filter_kind_label(&f.kind)))
                    .changed()
                {
                    f.enabled = en;
                    note_change(&mut commit, Some(true));
                }
                push_right(ui, icon_buttons_width(ui, 3));
                if theme::icon_button(ui, Icon::ChevronUp, tr("Mover para cima")).clicked() && i > 0
                {
                    action = Some((i, FilterAction::Up));
                }
                if theme::icon_button(ui, Icon::ChevronDown, tr("Mover para baixo")).clicked()
                    && i + 1 < len
                {
                    action = Some((i, FilterAction::Down));
                }
                if theme::icon_button(ui, Icon::Trash, tr("Remover filtro")).clicked() {
                    action = Some((i, FilterAction::Remove));
                }
            });
            ui.indent("params", |ui| {
                note_change(&mut commit, filter_params(ui, &mut f.kind));
            });
        });
        ui.add_space(4.0);
    }

    match action {
        Some((i, FilterAction::Remove)) => {
            filters.remove(i);
            commit = Some(true);
        }
        Some((i, FilterAction::Up)) => {
            filters.swap(i, i - 1);
            commit = Some(true);
        }
        Some((i, FilterAction::Down)) => {
            filters.swap(i, i + 1);
            commit = Some(true);
        }
        None => {}
    }

    theme::glass_menu_button(ui, tr("Adicionar filtro"), None, |ui| {
        for idx in 0..FILTER_MENU_LEN {
            let kind = default_filter_kind(idx);
            let label = filter_kind_label(&kind);
            if ui.button(label).clicked() {
                filters.push(VideoFilter {
                    id: uuid::Uuid::new_v4().to_string(),
                    name: label.to_string(),
                    enabled: true,
                    kind,
                });
                commit = Some(true);
                ui.close();
            }
        }
    });
    commit
}

/// Controles de parâmetros de um filtro. Devolve a mudança (ver [`note_change`]).
fn filter_params(ui: &mut Ui, kind: &mut VideoFilterKind) -> Option<bool> {
    let mut change: Option<bool> = None;
    match kind {
        VideoFilterKind::ChromaKey {
            key_color,
            similarity,
            smoothness,
            spill,
        } => {
            note_change(&mut change, key_color_controls(ui, key_color));
            note_change(
                &mut change,
                filter_slider(ui, similarity, 0.0..=1.0, tr("Similaridade")),
            );
            note_change(
                &mut change,
                filter_slider(ui, smoothness, 0.0..=1.0, tr("Suavidade")),
            );
            note_change(
                &mut change,
                filter_slider(ui, spill, 0.0..=1.0, tr("Supressão de vazamento")),
            );
        }
        VideoFilterKind::ColorKey {
            key_color,
            similarity,
            smoothness,
        } => {
            note_change(&mut change, key_color_controls(ui, key_color));
            note_change(
                &mut change,
                filter_slider(ui, similarity, 0.0..=1.0, tr("Similaridade")),
            );
            note_change(
                &mut change,
                filter_slider(ui, smoothness, 0.0..=1.0, tr("Suavidade")),
            );
        }
        VideoFilterKind::ColorCorrection {
            gamma,
            contrast,
            brightness,
            saturation,
            hue_shift,
            opacity,
        } => {
            note_change(
                &mut change,
                filter_slider(ui, gamma, -1.0..=1.0, tr("Gama")),
            );
            note_change(
                &mut change,
                filter_slider(ui, contrast, -1.0..=1.0, tr("Contraste")),
            );
            note_change(
                &mut change,
                filter_slider(ui, brightness, -1.0..=1.0, tr("Brilho")),
            );
            note_change(
                &mut change,
                filter_slider(ui, saturation, -1.0..=1.0, tr("Saturação")),
            );
            note_change(
                &mut change,
                filter_slider(ui, hue_shift, -180.0..=180.0, tr("Matiz (graus)")),
            );
            note_change(
                &mut change,
                filter_slider(ui, opacity, 0.0..=1.0, tr("Opacidade")),
            );
        }
        VideoFilterKind::Lut { path, amount } => {
            note_change(
                &mut change,
                file_picker_row(
                    ui,
                    path,
                    tr("Arquivo LUT (.cube, .png)"),
                    tr("Arquivos LUT"),
                    &["cube", "png"],
                ),
            );
            note_change(
                &mut change,
                filter_slider(ui, amount, 0.0..=1.0, tr("Quantidade")),
            );
        }
        VideoFilterKind::ImageMask {
            path,
            use_luma,
            invert,
        } => {
            note_change(
                &mut change,
                file_picker_row(
                    ui,
                    path,
                    tr("Imagem da máscara"),
                    tr("Imagens"),
                    &["png", "jpg", "jpeg", "webp", "gif", "bmp"],
                ),
            );
            if ui
                .add(GlassToggle::new(use_luma).label(tr("Usar luminância")))
                .changed()
            {
                note_change(&mut change, Some(true));
            }
            if ui
                .add(GlassToggle::new(invert).label(tr("Inverter")))
                .changed()
            {
                note_change(&mut change, Some(true));
            }
        }
        VideoFilterKind::Sharpen { amount } => {
            note_change(
                &mut change,
                filter_slider(ui, amount, 0.0..=1.0, tr("Intensidade")),
            );
        }
        VideoFilterKind::Scroll { speed_x, speed_y } => {
            note_change(
                &mut change,
                filter_slider(ui, speed_x, -500.0..=500.0, tr("Velocidade X (px/s)")),
            );
            note_change(
                &mut change,
                filter_slider(ui, speed_y, -500.0..=500.0, tr("Velocidade Y (px/s)")),
            );
        }
        VideoFilterKind::RenderDelay { delay_ms } => {
            let mut ms = *delay_ms as f32;
            if let Some(c) = filter_slider(ui, &mut ms, 0.0..=2000.0, tr("Atraso (ms)")) {
                *delay_ms = ms.round() as u32;
                note_change(&mut change, Some(c));
            }
        }
    }
    change
}

/// Cor-chave com seletor e predefinições (Verde, Azul, Magenta).
fn key_color_controls(ui: &mut Ui, key_color: &mut String) -> Option<bool> {
    let mut rgb = parse_hex_rgb(key_color);
    let mut change: Option<bool> = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("Cor-chave"));
        if ui.color_edit_button_srgb(&mut rgb).changed() {
            *key_color = hex_of(rgb);
            change = Some(true);
        }
        for (label, hex) in [
            (tr("Verde"), "#00FF00"),
            (tr("Azul"), "#0000FF"),
            (tr("Magenta"), "#FF00FF"),
        ] {
            if theme::button(ui, label, BtnOpts::new(Btn::Secondary).small()).clicked() {
                *key_color = hex.to_string();
                change = Some(true);
            }
        }
    });
    change
}

/// Linha de arquivo com botão "Escolher arquivo…" (usa o seletor nativo).
fn file_picker_row(
    ui: &mut Ui,
    path: &mut String,
    title: &str,
    filter_name: &str,
    exts: &[&str],
) -> Option<bool> {
    let mut change: Option<bool> = None;
    ui.label(title);
    ui.horizontal_wrapped(|ui| {
        let shown = if path.trim().is_empty() {
            tr("Nenhum arquivo").to_string()
        } else {
            truncate(&file_name_of(path), 24)
        };
        ui.label(shown);
        if theme::button(
            ui,
            tr("Escolher arquivo…"),
            BtnOpts::new(Btn::Secondary).small(),
        )
        .clicked()
        {
            if let Some(p) = rfd::FileDialog::new()
                .add_filter(filter_name, exts)
                .pick_file()
            {
                *path = p.to_string_lossy().to_string();
                change = Some(true);
            }
        }
    });
    change
}

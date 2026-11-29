//! Docks de Cenas, Fontes e Mixer de Áudio + modal de filtros DSP.

#[allow(unused_imports)]
use super::*;

// ------------------------------------------------------------------ Dock: Cenas

pub(crate) fn transition_combo(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    egui::ComboBox::from_id_salt("transition_combo")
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

pub(crate) fn show_scenes_dock(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let n = app.settings.scenes.scenes.len();

    theme::dock_header(ui, tr("Cenas"), Some(n), &prism, |ui| {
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

                let resp =
                    theme::list_row(ui, is_selected, 32.0, Some(prism.palette.accent), |ui| {
                        if idx < 9 {
                            // Tecla de troca rápida (1–9) desenhada como capa de tecla.
                            theme::kbd(ui, &(idx + 1).to_string());
                        } else {
                            ui.label(theme::num_text(
                                ui,
                                format!("{:02}", idx + 1),
                                11.0,
                                FontWeight::Medium,
                                prism.palette.text_muted,
                            ));
                        }
                        if renaming {
                            if let Some((_, buf)) = app.renaming_scene.as_mut() {
                                let r = ui.add(
                                    egui::TextEdit::singleline(buf)
                                        .desired_width(ui.available_width() - 34.0),
                                );
                                r.request_focus();
                                if r.lost_focus() {
                                    commit_rename = true;
                                }
                            }
                        } else {
                            ui.label(theme::text(
                                ui,
                                truncate(&scene.name, 22),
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
                            ));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if n > 1
                                && theme::icon_button(ui, Icon::Trash, tr("Remover cena")).clicked()
                            {
                                delete_scene = Some(scene.id.clone());
                            }
                            if is_on_air && (studio_mode || app.multistream.active) {
                                theme::chip(ui, tr("No ar"), theme::SPEC_RED);
                            }
                        });
                    });
                reorder.track(idx, &resp);
                if resp.clicked() {
                    select_scene = Some(scene.id.clone());
                }
                if resp.double_clicked() {
                    start_rename = Some((scene.id.clone(), scene.name.clone()));
                }
                resp.on_hover_text(
                    if idx < 9 {
                        format!(
                            "Clique ou tecle {} para selecionar · duplo clique para renomear",
                            idx + 1
                        )
                    } else {
                        tr("Clique para selecionar · duplo clique para renomear").to_string()
                    } + tr(" · arraste para reordenar"),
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

    // Rodapé: transição + duração
    ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
        ui.horizontal(|ui| {
            theme::icon(ui, Icon::Swap, 14.0, prism.palette.text_muted);
            transition_combo(app, ui);
            if ui
                .add(
                    egui::DragValue::new(&mut app.settings.scenes.transition_duration_ms)
                        .range(50..=3000)
                        .speed(25)
                        .suffix(" ms"),
                )
                .on_hover_text(tr("Duração da transição"))
                .changed()
            {
                app.persist_scenes();
            }
        });
        theme::hairline(ui, &prism);
    });
}

// ------------------------------------------------------------------ Dock: Fontes

pub(crate) fn show_sources_dock(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let count = app.editing_scene().map(|s| s.items.len()).unwrap_or(0);

    let mut open_add_menu = None;
    theme::dock_header(ui, tr("Fontes"), Some(count), &prism, |ui| {
        let r = theme::icon_button(ui, Icon::Plus, tr("Adicionar fonte"));
        open_add_menu = Some(r);
    });
    if let Some(r) = open_add_menu {
        egui::Popup::menu(&r).show(|ui| {
            ui.set_min_width(190.0);
            add_source_menu(app, ui);
        });
    }

    let items_snapshot: Vec<SceneItem> = app
        .editing_scene()
        .map(|sc| {
            let mut v = sc.items.clone();
            v.sort_by_key(|it| std::cmp::Reverse(it.transform.z_index));
            v
        })
        .unwrap_or_default();

    let mut select_id: Option<String> = None;
    let mut toggle_vis: Option<String> = None;
    let mut toggle_lock: Option<String> = None;
    let mut remove_id: Option<String> = None;
    let mut move_delta: Option<(String, i32)> = None;
    let mut source_move: Option<(usize, usize)> = None;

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
            for (idx, item) in items_snapshot.iter().enumerate() {
                let selected = app.selected_item_id.as_deref() == Some(item.id.as_str());
                let status = capture_key_for_item(item)
                    .and_then(|k| app.capture_statuses.get(&k))
                    .copied();
                let is_capture = matches!(
                    item.source_type,
                    SourceType::ScreenCapture | SourceType::WindowCapture
                );

                let resp = theme::list_row(ui, selected, 32.0, Some(prism.palette.accent), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let icon_col = if !item.visible {
                        prism.palette.text_muted
                    } else if selected {
                        prism.palette.accent
                    } else {
                        prism.palette.text_secondary
                    };
                    theme::icon(ui, source_icon(item.source_type), 15.0, icon_col);
                    ui.label(theme::text(
                        ui,
                        truncate(&item.name, 20),
                        12.5,
                        if selected {
                            FontWeight::Medium
                        } else {
                            FontWeight::Regular
                        },
                        if !item.visible {
                            prism.palette.text_muted
                        } else if selected {
                            prism.palette.text_primary
                        } else {
                            prism.palette.text_secondary
                        },
                    ));
                    if is_capture {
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
                        let (r, resp) =
                            ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 3.0, col);
                        resp.on_hover_text(tip);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 0.0;
                        if theme::icon_button(ui, Icon::Trash, tr("Remover fonte")).clicked() {
                            remove_id = Some(item.id.clone());
                        }
                        if theme::icon_button(
                            ui,
                            if item.locked {
                                Icon::Lock
                            } else {
                                Icon::Unlock
                            },
                            tr("Travar / destravar"),
                        )
                        .clicked()
                        {
                            toggle_lock = Some(item.id.clone());
                        }
                        if theme::icon_button(
                            ui,
                            if item.visible {
                                Icon::Eye
                            } else {
                                Icon::EyeOff
                            },
                            tr("Mostrar / ocultar"),
                        )
                        .clicked()
                        {
                            toggle_vis = Some(item.id.clone());
                        }
                        if theme::icon_button(ui, Icon::ChevronDown, tr("Descer camada")).clicked()
                        {
                            move_delta = Some((item.id.clone(), -1));
                        }
                        if theme::icon_button(ui, Icon::ChevronUp, tr("Subir camada")).clicked() {
                            move_delta = Some((item.id.clone(), 1));
                        }
                    });
                });
                reorder.track(idx, &resp);
                if resp.clicked() {
                    select_id = Some(item.id.clone());
                }
                resp.on_hover_text(format!(
                    "{} · arraste para mudar a camada",
                    source_type_badge(item.source_type)
                ));
            }
            source_move = reorder.finish(ui, &mut app.reorder_drag, "sources");
        });

    if let Some((from, to)) = source_move {
        // A lista exibe a camada mais alta primeiro: reatribui z-index pela nova ordem.
        let mut order: Vec<String> = items_snapshot.iter().map(|i| i.id.clone()).collect();
        theme::move_item(&mut order, from, to);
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
    if let Some(id) = select_id {
        app.selected_item_id = Some(id);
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

    // Rodapé: atalhos de captura nativa
    ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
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
            let more = theme::button(
                ui,
                tr("Mais"),
                BtnOpts::new(Btn::Ghost).icon(Icon::Plus).small(),
            );
            egui::Popup::menu(&more).show(|ui| {
                ui.set_min_width(190.0);
                add_source_menu(app, ui);
            });
        });
        theme::hairline(ui, &prism);
    });
}

pub(crate) fn menu_entry(ui: &mut Ui, ic: Icon, label: &str) -> bool {
    let prism = ui.ctx().prism_theme();
    let resp = theme::list_row(ui, false, 28.0, None, |ui| {
        theme::icon(ui, ic, 14.0, prism.palette.text_secondary);
        ui.label(theme::text(
            ui,
            label,
            12.5,
            FontWeight::Regular,
            prism.palette.text_primary,
        ));
    });
    resp.clicked()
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

pub(crate) fn show_mixer_dock(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let n = app.settings.audio_mixer.channels.len();

    let mut add_channel = false;
    theme::dock_header(ui, tr("Mixer"), Some(n), &prism, |ui| {
        if theme::button(
            ui,
            tr("Canal de app"),
            BtnOpts::new(Btn::Ghost).icon(Icon::Plus).small(),
        )
        .on_hover_text(tr("Isola o áudio de um único programa (WASAPI / PipeWire)"))
        .clicked()
        {
            add_channel = true;
        }
        theme::chip(ui, "48K", prism.palette.text_muted);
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

    let mut dirty = false;
    let mut open_filters: Option<String> = None;
    let mut remove_ch: Option<String> = None;
    let avail_w = ui.available_width();

    // Saída (bus de programa): pico + pico retido + loudness BS.1770 (M = 400 ms, S = 3 s)
    let program = app.audio_levels.get(PROGRAM_BUS_LEVEL_ID).cloned();
    let prog_peak = program.as_ref().map(|l| l.peak_db).unwrap_or(-60.0);
    let prog_hold = theme::update_peak_hold(&mut app.peak_holds, PROGRAM_BUS_LEVEL_ID, prog_peak);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        theme::icon(ui, Icon::Broadcast, 14.0, prism.palette.accent);
        ui.label(theme::text(ui, tr("Saída"), 12.5, FontWeight::Semibold, prism.palette.text_primary));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let short = program.as_ref().and_then(|l| l.lufs_short_term);
            let mom = program.as_ref().and_then(|l| l.lufs_momentary);
            ui.label(theme::text(ui, "LUFS", 10.5, FontWeight::Regular, prism.palette.text_muted));
            ui.label(theme::num_text(ui, theme::format_lufs(short), 12.0, FontWeight::Semibold, prism.palette.text_primary))
                .on_hover_text(tr("Loudness de curto prazo (3 s, ITU-R BS.1770). Alvo típico de live: −14 a −16 LUFS."));
            ui.label(theme::text(ui, "S", 10.5, FontWeight::Medium, prism.palette.text_muted));
            ui.add_space(6.0);
            ui.label(theme::num_text(ui, theme::format_lufs(mom), 11.0, FontWeight::Medium, prism.palette.text_secondary))
                .on_hover_text(tr("Loudness momentânea (400 ms)"));
            ui.label(theme::text(ui, "M", 10.5, FontWeight::Medium, prism.palette.text_muted));
        });
    });
    theme::paint_vu_meter_ex(ui, prog_peak, Some(prog_hold), false, avail_w, 8.0);
    ui.add_space(6.0);
    theme::hairline(ui, &prism);
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .id_salt("mixer_scroll")
        .max_height((ui.available_height() - 4.0).max(110.0))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if app.settings.audio_mixer.channels.is_empty() {
                theme::empty_state(
                    ui,
                    Icon::Volume,
                    tr("Sem canais de áudio"),
                    tr("Adicione um canal de aplicativo."),
                );
            }
            let count = app.settings.audio_mixer.channels.len();
            for (i, ch) in app.settings.audio_mixer.channels.iter_mut().enumerate() {
                let peak = app
                    .audio_levels
                    .get(&ch.id)
                    .map(|l| l.peak_db)
                    .unwrap_or(-60.0);
                let hold = theme::update_peak_hold(&mut app.peak_holds, &ch.id, peak);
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

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    theme::icon(
                        ui,
                        ch_icon,
                        14.0,
                        if ch.muted {
                            prism.palette.text_muted
                        } else {
                            prism.palette.text_secondary
                        },
                    );
                    ui.label(theme::text(
                        ui,
                        truncate(&ch.name, 22),
                        12.5,
                        FontWeight::Medium,
                        if ch.muted {
                            prism.palette.text_muted
                        } else {
                            prism.palette.text_primary
                        },
                    ));
                    if has_dsp {
                        theme::chip(ui, "DSP", prism.palette.accent);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if ch.kind == AudioChannelKind::App
                            && theme::icon_button(ui, Icon::Trash, tr("Remover canal")).clicked()
                        {
                            remove_ch = Some(ch.id.clone());
                        }
                        if theme::icon_button(
                            ui,
                            Icon::Sliders,
                            tr("Filtros DSP, EQ 3 bandas, compressor e VST3/CLAP"),
                        )
                        .clicked()
                        {
                            open_filters = Some(ch.id.clone());
                        }
                        let mute = theme::icon_button_ex(
                            ui,
                            if ch.muted {
                                Icon::VolumeMute
                            } else {
                                Icon::Volume
                            },
                            if ch.muted {
                                tr("Ativar canal")
                            } else {
                                tr("Silenciar canal")
                            },
                            ch.muted,
                            24.0,
                        );
                        if mute.clicked() {
                            ch.muted = !ch.muted;
                            dirty = true;
                        }
                        ui.add_space(4.0);
                        ui.label(theme::num_text(
                            ui,
                            format!("{:+.1} dB", ch.volume_db),
                            11.0,
                            FontWeight::Medium,
                            if ch.muted {
                                prism.palette.text_muted
                            } else {
                                prism.palette.text_secondary
                            },
                        ));
                    });
                });
                ui.add_space(2.0);
                theme::paint_vu_meter_ex(ui, peak, Some(hold), ch.muted, avail_w - 22.0, 6.0);
                let fader_accent = if ch.muted {
                    prism.palette.text_muted
                } else {
                    prism.palette.accent
                };
                if ui
                    .add(GlassSlider::new(&mut ch.volume_db, -60.0..=12.0).accent(fader_accent))
                    .changed()
                {
                    dirty = true;
                }
                if i + 1 < count {
                    ui.add_space(4.0);
                    theme::hairline(ui, &prism);
                    ui.add_space(6.0);
                }
            }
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
                                egui::ComboBox::from_id_salt("audio_monitor_cb")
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
                                    GlassSlider::new(&mut sync_f, -500.0..=500.0)
                                        .label(tr("Atraso de sincronia"))
                                        .suffix(" ms")
                                        .decimals(0),
                                )
                                .changed()
                            {
                                ch.sync_offset_ms = sync_f.round() as i32;
                                dirty = true;
                            }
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
                });
            let card = ui.min_rect().expand(18.0);
            ui.painter().set(
                modal_bg,
                egui::Shape::Vec(egui_prismglass::glass_surface_shapes(
                    card,
                    &prism.surface(GlassElevation::Floating),
                )),
            );
        });

    if dirty {
        app.persist_audio();
    }
    if !open {
        app.filter_channel_id = None;
    }
}

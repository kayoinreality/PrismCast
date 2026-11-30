//! Ajustes de Vídeo (equivalente a Ajustes → Vídeo do OBS): resolução base (canvas) e de saída,
//! filtro de redimensionamento, FPS (inclusive fracionário), espaço de cor e faixa, além do
//! pipeline GPU Zero-Copy.
//!
//! Fase 2c: grupos "Horizontal · 16:9", "Vertical · 9:16" e "Avançado" (listas agrupadas). O
//! botão "Configurar automaticamente" fica no cabeçalho da página, em `screens.rs`.
//! A UI atualiza `app.settings.video` na hora e persiste um patch camelCase via
//! `persist_settings`. A resolução base fica travada durante a transmissão, a gravação ou a
//! câmera virtual, porque o canvas não pode mudar com o pipeline ativo.

use super::*;
use crate::encoder::is_hdr;
use crate::protocol::{ColorRange, ColorSpace, EncoderCodec, ScaleFilter};
use serde_json::Value;

/// Resoluções oferecidas nos seletores (largura × altura).
const PRESETS: [(u32, u32); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];

/// FPS prontos: (num, den, rótulo). 29,97 e 59,94 são frações NTSC.
const FPS_PRESETS: [(u32, u32, &str); 8] = [
    (24, 1, "24"),
    (25, 1, "25"),
    (30000, 1001, "29,97"),
    (30, 1, "30"),
    (48, 1, "48"),
    (50, 1, "50"),
    (60000, 1001, "59,94"),
    (60, 1, "60"),
];

const SCALE_FILTERS: [(ScaleFilter, &str); 4] = [
    (ScaleFilter::Bilinear, "Bilinear — mais rápido"),
    (ScaleFilter::Area, "Área"),
    (ScaleFilter::Bicubic, "Bicúbico — equilíbrio"),
    (ScaleFilter::Lanczos, "Lanczos — mais nítido"),
];

const COLOR_SPACES: [(ColorSpace, &str); 4] = [
    (ColorSpace::Rec601, "Rec.601"),
    (ColorSpace::Rec709, "Rec.709 — padrão"),
    (ColorSpace::Rec2100Pq, "Rec.2100 PQ (HDR)"),
    (ColorSpace::Rec2100Hlg, "Rec.2100 HLG (HDR)"),
];

/// Índice do seletor de resolução de saída: 0 = igual à base, 1..=4 = predefinidas, 5 = personalizada.
const OUT_CUSTOM: usize = 5;

/// Estado de "modo personalizado" que sobrevive entre quadros sem ir para as configurações.
fn custom_mode_flag(ui: &mut Ui, key: &'static str, current: bool) -> bool {
    let id = ui.scope_id().with(key);
    ui.ctx().data_mut(|d| {
        if current {
            d.insert_temp(id, true);
        }
        d.get_temp::<bool>(id).unwrap_or(false)
    })
}

fn set_custom_mode(ui: &mut Ui, key: &'static str, on: bool) {
    let id = ui.scope_id().with(key);
    ui.ctx().data_mut(|d| d.insert_temp(id, on));
}

fn res_index(w: u32, h: u32) -> Option<usize> {
    PRESETS.iter().position(|&(pw, ph)| pw == w && ph == h)
}

fn fps_index(num: u32, den: u32) -> Option<usize> {
    FPS_PRESETS
        .iter()
        .position(|&(n, d, _)| n == num && d == den)
}

fn persist_video(app: &mut PrismCastNativeApp, patch: Value) {
    app.persist_settings(json!({ "video": patch }));
}

/// Campo de bloco dentro de um grupo: título + descrição e o controle embaixo, na largura toda.
fn field_block(
    g: &mut theme::ListGroup,
    ui: &mut Ui,
    title: &str,
    desc: &str,
    control: impl FnOnce(&mut Ui),
) {
    let p = pal(ui);
    g.block(ui, |ui| {
        ui.label(theme::text(ui, title, 13.5, FontWeight::Medium, p.fg));
        ui.label(theme::text(ui, desc, 12.0, FontWeight::Regular, p.fg_3));
        ui.add_space(4.0);
        control(ui);
    });
}

pub(crate) fn show_video_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);
    let live = app.multistream.active || app.recorder.recording || app.virtual_cam.active;
    let video = app.settings.video.clone();
    let stream_codec = app.settings.stream_encoder.codec;

    // ---- Horizontal · 16:9
    theme::list_group(ui, Some(tr("Horizontal · 16:9")), |g, ui| {
        if live {
            g.block(ui, |ui| {
                ui.label(theme::text(
                    ui,
                    tr("Aplicado na próxima transmissão/gravação. A resolução base fica travada enquanto estiver no ar."),
                    12.0,
                    FontWeight::Regular,
                    theme::SPEC_YELLOW,
                ));
            });
        }

        // ---- Resolução base (canvas da cena)
        let base_custom = custom_mode_flag(
            ui,
            "video_base_custom",
            res_index(video.base_width, video.base_height).is_none(),
        );
        let mut base_idx = if base_custom {
            PRESETS.len()
        } else {
            res_index(video.base_width, video.base_height).unwrap_or(PRESETS.len())
        };
        let mut base_labels: Vec<String> =
            PRESETS.iter().map(|(w, h)| format!("{w}×{h}")).collect();
        base_labels.push(tr("Personalizada").to_string());
        let base_refs: Vec<&str> = base_labels.iter().map(String::as_str).collect();
        field_block(
            g,
            ui,
            tr("Resolução base (canvas)"),
            tr("Tamanho da cena montada. As fontes e itens se ajustam sozinhos; a saída é escalada abaixo."),
            |ui| {
                ui.add_enabled_ui(!live, |ui| {
                    if theme::segmented_choice(ui, &mut base_idx, &base_refs).changed() {
                        if base_idx < PRESETS.len() {
                            set_custom_mode(ui, "video_base_custom", false);
                            let (w, h) = PRESETS[base_idx];
                            app.settings.video.base_width = w;
                            app.settings.video.base_height = h;
                            persist_video(app, json!({ "baseWidth": w, "baseHeight": h }));
                        } else {
                            set_custom_mode(ui, "video_base_custom", true);
                        }
                    }
                    if base_idx == PRESETS.len() {
                        ui.horizontal(|ui| {
                            let mut w = video.base_width;
                            let mut h = video.base_height;
                            let rw = ui.add(egui::DragValue::new(&mut w).range(320..=7680).speed(2).suffix(" px"));
                            ui.label("×");
                            let rh = ui.add(egui::DragValue::new(&mut h).range(240..=4320).speed(2).suffix(" px"));
                            if rw.drag_stopped() || rw.lost_focus() || (rw.changed() && !rw.dragged()) {
                                w &= !1;
                                app.settings.video.base_width = w;
                                persist_video(app, json!({ "baseWidth": w }));
                            } else if rw.changed() {
                                app.settings.video.base_width = w & !1;
                            }
                            if rh.drag_stopped() || rh.lost_focus() || (rh.changed() && !rh.dragged()) {
                                h &= !1;
                                app.settings.video.base_height = h;
                                persist_video(app, json!({ "baseHeight": h }));
                            } else if rh.changed() {
                                app.settings.video.base_height = h & !1;
                            }
                        });
                    }
                });
            },
        );

        // ---- Resolução de saída
        let same_as_base =
            video.output_width == video.base_width && video.output_height == video.base_height;
        let out_custom = custom_mode_flag(
            ui,
            "video_out_custom",
            !same_as_base && res_index(video.output_width, video.output_height).is_none(),
        );
        let mut out_idx = if same_as_base && !out_custom {
            0
        } else if out_custom {
            OUT_CUSTOM
        } else {
            res_index(video.output_width, video.output_height)
                .map(|i| i + 1)
                .unwrap_or(OUT_CUSTOM)
        };
        let mut out_labels: Vec<String> = vec![tr("Igual à base").to_string()];
        out_labels.extend(PRESETS.iter().map(|(w, h)| format!("{w}×{h}")));
        out_labels.push(tr("Personalizada").to_string());
        let out_refs: Vec<&str> = out_labels.iter().map(String::as_str).collect();
        field_block(
            g,
            ui,
            tr("Resolução de saída"),
            tr("Resolução enviada aos destinos e gravada no arquivo."),
            |ui| {
                if theme::segmented_choice(ui, &mut out_idx, &out_refs).changed() {
                    match out_idx {
                        0 => {
                            set_custom_mode(ui, "video_out_custom", false);
                            let (w, h) = (video.base_width, video.base_height);
                            app.settings.video.output_width = w;
                            app.settings.video.output_height = h;
                            persist_video(app, json!({ "outputWidth": w, "outputHeight": h }));
                        }
                        OUT_CUSTOM => set_custom_mode(ui, "video_out_custom", true),
                        i => {
                            set_custom_mode(ui, "video_out_custom", false);
                            let (w, h) = PRESETS[i - 1];
                            app.settings.video.output_width = w;
                            app.settings.video.output_height = h;
                            persist_video(app, json!({ "outputWidth": w, "outputHeight": h }));
                        }
                    }
                }
                if out_idx == OUT_CUSTOM {
                    ui.horizontal(|ui| {
                        let mut w = video.output_width;
                        let mut h = video.output_height;
                        let rw = ui.add(
                            egui::DragValue::new(&mut w)
                                .range(320..=7680)
                                .speed(2)
                                .suffix(" px"),
                        );
                        ui.label("×");
                        let rh = ui.add(
                            egui::DragValue::new(&mut h)
                                .range(240..=4320)
                                .speed(2)
                                .suffix(" px"),
                        );
                        if rw.drag_stopped() || rw.lost_focus() || (rw.changed() && !rw.dragged()) {
                            w &= !1;
                            app.settings.video.output_width = w;
                            persist_video(app, json!({ "outputWidth": w }));
                        } else if rw.changed() {
                            app.settings.video.output_width = w & !1;
                        }
                        if rh.drag_stopped() || rh.lost_focus() || (rh.changed() && !rh.dragged()) {
                            h &= !1;
                            app.settings.video.output_height = h;
                            persist_video(app, json!({ "outputHeight": h }));
                        } else if rh.changed() {
                            app.settings.video.output_height = h & !1;
                        }
                    });
                }
            },
        );

        // ---- FPS
        let custom_fps = custom_mode_flag(
            ui,
            "video_fps_custom",
            fps_index(video.fps_num, video.fps_den).is_none(),
        );
        let fps_current = if custom_fps {
            FPS_PRESETS.len()
        } else {
            fps_index(video.fps_num, video.fps_den).unwrap_or(FPS_PRESETS.len())
        };
        let fps_text = if fps_current < FPS_PRESETS.len() {
            FPS_PRESETS[fps_current].2.to_string()
        } else {
            tr("Personalizado").to_string()
        };
        let real = f64::from(video.fps_num) / f64::from(video.fps_den.max(1));
        let mut fps_idx = fps_current;
        g.row(
            ui,
            tr("Quadros por segundo"),
            Some(&format!(
                "{} {:.3}. {}",
                tr("Taxa real:"),
                real,
                tr("A transmissão e a gravação usam esta taxa; o GOP segue o intervalo de keyframe."),
            )),
            |ui| {
                theme::GlassCombo::from_id_salt("video_fps")
                    .selected_text(fps_text)
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for (i, (_, _, label)) in FPS_PRESETS.iter().enumerate() {
                            if ui.selectable_value(&mut fps_idx, i, *label).changed() {
                                set_custom_mode(ui, "video_fps_custom", false);
                                let (n, d, _) = FPS_PRESETS[i];
                                app.settings.video.fps_num = n;
                                app.settings.video.fps_den = d;
                                persist_video(app, json!({ "fpsNum": n, "fpsDen": d }));
                            }
                        }
                        if ui
                            .selectable_value(&mut fps_idx, FPS_PRESETS.len(), tr("Personalizado"))
                            .changed()
                        {
                            set_custom_mode(ui, "video_fps_custom", true);
                        }
                    });
            },
        );
        if fps_idx == FPS_PRESETS.len() {
            g.block(ui, |ui| {
                ui.horizontal(|ui| {
                    let mut num = video.fps_num;
                    let mut den = video.fps_den;
                    let rn = ui.add(
                        egui::DragValue::new(&mut num)
                            .range(1..=240_000)
                            .prefix("num "),
                    );
                    ui.label("/");
                    let rd = ui.add(
                        egui::DragValue::new(&mut den)
                            .range(1..=1001)
                            .prefix("den "),
                    );
                    if rn.changed() || rd.changed() {
                        num = num.max(1);
                        den = den.max(1);
                        app.settings.video.fps_num = num;
                        app.settings.video.fps_den = den;
                        // Arrastar só atualiza a tela; o valor é gravado ao soltar.
                        if !(rn.dragged() || rd.dragged()) {
                            persist_video(app, json!({ "fpsNum": num, "fpsDen": den }));
                        }
                    }
                });
            });
        }
    });

    // ---- Vertical · 9:16
    theme::list_group(ui, Some(tr("Vertical · 9:16")), |g, ui| {
        g.row(
            ui,
            tr("Destinos em 9:16"),
            Some(tr("Cada destino escolhe 16:9 ou 9:16 na página Destinos.")),
            |_ui| {},
        );
    });

    // ---- Avançado
    theme::list_group(ui, Some(tr("Avançado")), |g, ui| {
        let mut filter_idx = SCALE_FILTERS
            .iter()
            .position(|(f, _)| *f == video.scale_filter)
            .unwrap_or(2);
        let filter_labels: Vec<&str> = SCALE_FILTERS.iter().map(|(_, l)| tr(l)).collect();
        g.row(
            ui,
            tr("Filtro de redimensionamento"),
            Some(tr("Usado só quando a saída tem tamanho diferente da base.")),
            |ui| {
                theme::GlassCombo::from_id_salt("video_scale_filter")
                    .selected_text(filter_labels[filter_idx])
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for (i, label) in filter_labels.iter().enumerate() {
                            if ui.selectable_value(&mut filter_idx, i, *label).changed() {
                                let f = SCALE_FILTERS[i].0;
                                app.settings.video.scale_filter = f;
                                persist_video(app, json!({ "scaleFilter": serde_json::to_value(f).unwrap_or(Value::Null) }));
                            }
                        }
                    });
            },
        );

        let mut space_idx = COLOR_SPACES
            .iter()
            .position(|(c, _)| *c == video.color_space)
            .unwrap_or(1);
        let space_labels: Vec<&str> = COLOR_SPACES.iter().map(|(_, l)| tr(l)).collect();
        g.row(
            ui,
            tr("Espaço de cor"),
            Some(tr("HDR exige HEVC ou AV1; com H.264, a saída usa Rec.709.")),
            |ui| {
                theme::GlassCombo::from_id_salt("video_color_space")
                    .selected_text(space_labels[space_idx])
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for (i, label) in space_labels.iter().enumerate() {
                            if ui.selectable_value(&mut space_idx, i, *label).changed() {
                                let c = COLOR_SPACES[i].0;
                                app.settings.video.color_space = c;
                                persist_video(app, json!({ "colorSpace": serde_json::to_value(c).unwrap_or(Value::Null) }));
                            }
                        }
                    });
            },
        );
        if is_hdr(video.color_space) {
            g.block(ui, |ui| {
                if stream_codec == EncoderCodec::H264 {
                    ui.label(theme::text(
                        ui,
                        tr("HDR exige HEVC ou AV1. Com H.264 selecionado, a saída usa Rec.709."),
                        12.0,
                        FontWeight::Regular,
                        theme::SPEC_YELLOW,
                    ));
                }
                ui.label(theme::text(
                    ui,
                    tr("HDR aqui é marcação e codificação em 10 bits. A composição continua em 8 bits sRGB, sem HDR de ponta a ponta."),
                    12.0,
                    FontWeight::Regular,
                    p.fg_3,
                ));
            });
        }

        let mut range_idx = usize::from(video.color_range == ColorRange::Full);
        field_block(
            g,
            ui,
            tr("Faixa de cor"),
            tr("Limitada (16–235) é o padrão de YouTube, Twitch e a maioria das plataformas."),
            |ui| {
                if theme::segmented_choice(
                    ui,
                    &mut range_idx,
                    &[tr("Limitada — padrão das plataformas"), tr("Completa")],
                )
                .changed()
                {
                    let r = if range_idx == 1 {
                        ColorRange::Full
                    } else {
                        ColorRange::Limited
                    };
                    app.settings.video.color_range = r;
                    persist_video(
                        app,
                        json!({ "colorRange": serde_json::to_value(r).unwrap_or(Value::Null) }),
                    );
                }
            },
        );
    });

    show_gpu_pipeline_group(app, ui);
}

/// Pipeline GPU Zero-Copy e FPS do estúdio (antes um cartão à parte em Ajustes).
fn show_gpu_pipeline_group(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let backend = format!(
        "{} · {}",
        app.gpu_status.compositor_backend, app.gpu_status.adapter_name
    );
    let mut gpu_dirty = false;
    let mut fps_idx = usize::from(app.settings.studio.fps == 60);
    let mut fps_changed = false;
    theme::list_group(ui, Some(tr("Pipeline GPU")), |g, ui| {
        g.row(ui, tr("Compositor"), Some(&backend), |_ui| {});
        g.row(
            ui,
            tr("FPS do estúdio"),
            Some(tr("Taxa de composição do palco, independente da saída")),
            |ui| {
                if theme::segmented_choice(ui, &mut fps_idx, &["30 FPS", "60 FPS"]).changed() {
                    fps_changed = true;
                }
            },
        );
        g.row(
            ui,
            tr("Captura GPU Zero-Copy (DXGI / PipeWire)"),
            Some(tr(
                "Copia quadros direto da GPU, sem passar pela memória do sistema",
            )),
            |ui| {
                if theme::toggle(ui, &mut app.settings.gpu_pipeline.zero_copy_enabled).changed() {
                    gpu_dirty = true;
                }
            },
        );
        g.row(
            ui,
            tr("Usar compositor acelerado por GPU (wgpu)"),
            Some(tr(
                "Compõe o estúdio na GPU; desligue para usar a composição por CPU",
            )),
            |ui| {
                if theme::toggle(ui, &mut app.settings.gpu_pipeline.prefer_wgpu).changed() {
                    gpu_dirty = true;
                }
            },
        );
    });
    if fps_changed {
        app.settings.studio.fps = if fps_idx == 1 { 60 } else { 30 };
        app.persist_studio();
    }
    if gpu_dirty {
        if let Ok(val) = serde_json::to_value(&app.settings.gpu_pipeline) {
            app.persist_settings(json!({ "gpuPipeline": val }));
        }
    }
}

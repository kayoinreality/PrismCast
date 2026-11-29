//! Ajustes › PLUGINS (Fase 5): lista de plugins WASM instalados, ativação com consentimento de
//! permissões, instalação por arquivo ou pasta, ajustes gerados do `settingsSchema` e os filtros
//! e fontes que os plugins ativos oferecem aos menus do estúdio.
//!
//! O estado vem do registro global (`plugins::host()`), lido direto a cada quadro; as mudanças
//! passam pelos comandos `plugins.*` do motor. Rascunhos de ajustes e o pedido de consentimento
//! ficam na memória temporária do egui (não são persistidos).

use super::*;
use crate::native_ui::i18n::tr;
use crate::plugins::{self, PluginView};
use crate::protocol::{PluginFilterRef, SourceType};
use serde_json::json;
use std::collections::BTreeMap;

/// Estado de edição da tela (temporário).
#[derive(Clone, Default)]
struct PluginsUi {
    /// Rascunho dos ajustes por plugin.
    drafts: BTreeMap<String, Value>,
    /// Plugin aguardando consentimento de permissões: (id, permissões pedidas).
    consent: Option<(String, Vec<String>)>,
    /// Última falha de instalação ou ativação, mostrada no cartão.
    error: Option<String>,
}

fn ui_id() -> egui::Id {
    egui::Id::unique("plugins-settings-ui")
}

fn permission_label(p: &str) -> &'static str {
    match p {
        plugins::PERM_FRAMES => tr("Ler e alterar quadros de vídeo (filtros e fontes)"),
        plugins::PERM_AUDIO => tr("Processar o áudio dos canais do mixer"),
        plugins::PERM_COMMANDS => {
            tr("Enviar comandos ao motor (sem segredos nem arquivos fora da pasta do plugin)")
        }
        plugins::PERM_EVENTS => tr("Receber eventos do motor (transmissão, cenas, áudio)"),
        _ => tr("Permissão desconhecida"),
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        "ativo" => tr("ativo"),
        "erro" => tr("erro"),
        _ => tr("desativado"),
    }
}

/// Plugins ativos que oferecem filtros ou fontes (para os menus do estúdio).
fn active_views(app: &PrismCastNativeApp) -> Vec<PluginView> {
    plugins::host()
        .views(&app.settings.plugins.plugins)
        .into_iter()
        .filter(|v| v.status == "ativo")
        .collect()
}

/// Cartão PLUGINS dos Ajustes.
pub(crate) fn show_plugins_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let color = prism.palette.text_secondary;
    let views = plugins::host().views(&app.settings.plugins.plugins);
    let mut state: PluginsUi =
        ui.data_mut(|d| d.get_temp_mut_or_default::<PluginsUi>(ui_id()).clone());
    let mut actions: Vec<(&'static str, Value, &'static str)> = Vec::new();

    GlassCard::new()
        .elevation(GlassElevation::Elevated)
        .padding(Margin::same(16))
        .fill_width(true)
        .show(ui, |ui| {
            theme::section_heading(ui, "PLUGINS", &prism);
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr(
                    "Plugins WASM isolados: cada um roda com as permissões que você concede.",
                ))
                .size(11.5)
                .color(color),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr("Instalar plugin…")).clicked() {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("PrismCast plugin", &["zip", "pcplugin"])
                        .pick_file()
                    {
                        actions.push((
                            "plugins.install",
                            json!({ "path": path }),
                            tr("Plugin instalado."),
                        ));
                    }
                }
                if ui.button(tr("Instalar pasta…")).clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        actions.push((
                            "plugins.install",
                            json!({ "path": path }),
                            tr("Plugin instalado."),
                        ));
                    }
                }
                if ui.button(tr("Recarregar")).clicked() {
                    actions.push(("plugins.reload", json!({}), tr("Plugins recarregados.")));
                }
            });
            if let Some(err) = state.error.clone() {
                ui.add_space(4.0);
                ui.label(RichText::new(err).size(11.5).color(prism.palette.danger));
            }
            ui.add_space(8.0);

            if views.is_empty() {
                ui.label(
                    RichText::new(tr("Nenhum plugin instalado."))
                        .size(11.5)
                        .color(color),
                );
            }
            for v in &views {
                ui.push_id(v.id.clone(), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&v.name).strong());
                        ui.label(
                            RichText::new(format!("v{} · {}", v.version, v.author))
                                .size(11.0)
                                .color(color),
                        );
                        ui.label(RichText::new(status_label(v.status)).size(11.0).color(
                            if v.status == "erro" {
                                prism.palette.danger
                            } else {
                                prism.palette.accent
                            },
                        ));
                    });
                    if !v.description.is_empty() {
                        ui.label(RichText::new(&v.description).size(11.0).color(color));
                    }
                    if let Some(msg) = &v.message {
                        ui.label(RichText::new(msg).size(11.0).color(prism.palette.danger));
                    }
                    ui.horizontal(|ui| {
                        if v.status == "ativo" {
                            if ui.button(tr("Desativar")).clicked() {
                                actions.push((
                                    "plugins.disable",
                                    json!({ "id": v.id }),
                                    tr("Plugin desativado."),
                                ));
                            }
                        } else if v.valid && ui.button(tr("Ativar")).clicked() {
                            state.consent = Some((v.id.clone(), v.permissions.clone()));
                        }
                        if ui.button(tr("Remover")).clicked() {
                            actions.push((
                                "plugins.remove",
                                json!({ "id": v.id }),
                                tr("Plugin removido."),
                            ));
                        }
                    });
                    if v.status == "ativo" {
                        settings_form(ui, v, &mut state, &mut actions);
                    }
                    ui.add_space(8.0);
                });
            }
        });

    // Consentimento: lista exatamente o que o plugin pede antes de liberar a ativação.
    if let Some((id, perms)) = state.consent.clone() {
        let mut open = true;
        let mut decided: Option<bool> = None;
        egui::Window::new(format!("{} {id}", tr("Permissões de")))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label(tr("Este plugin pede as permissões abaixo:"));
                ui.add_space(6.0);
                for p in &perms {
                    ui.label(format!("• {}", permission_label(p)));
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("Conceder e ativar")).clicked() {
                        decided = Some(true);
                    }
                    if ui.button(tr("Cancelar")).clicked() {
                        decided = Some(false);
                    }
                });
            });
        if decided == Some(true) {
            state.consent = None;
            state.error = None;
            actions.push((
                "plugins.enable",
                json!({ "id": id, "granted": perms }),
                tr("Plugin ativado."),
            ));
        } else if decided == Some(false) || !open {
            state.consent = None;
        }
    }

    ui.data_mut(|d| d.insert_temp(ui_id(), state.clone()));
    for (method, params, ok_msg) in actions {
        app.run_command(method, params, Some(ok_msg.to_string()));
    }
}

/// Formulário gerado de `settingsSchema` para um plugin ativo.
fn settings_form(
    ui: &mut Ui,
    v: &PluginView,
    state: &mut PluginsUi,
    actions: &mut Vec<(&'static str, Value, &'static str)>,
) {
    let Some(schema) = v.settings_schema.as_ref() else {
        return;
    };
    let fields = schema
        .get("fields")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if fields.is_empty() {
        return;
    }
    let draft = state.drafts.entry(v.id.clone()).or_insert_with(|| {
        if v.settings.is_object() {
            v.settings.clone()
        } else {
            json!({})
        }
    });
    let obj = draft.as_object_mut();
    let Some(obj) = obj else {
        *draft = json!({});
        return;
    };
    for f in &fields {
        let key = f
            .get("key")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let label = f
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or(&key)
            .to_string();
        let default = f.get("default").cloned().unwrap_or(Value::Null);
        let current = obj.get(&key).cloned().unwrap_or(default);
        let mut value = current.clone();
        ui.horizontal(|ui| {
            ui.label(label);
            match f.get("type").and_then(Value::as_str) {
                Some("number") => {
                    let min = f.get("min").and_then(Value::as_f64).unwrap_or(0.0);
                    let max = f.get("max").and_then(Value::as_f64).unwrap_or(1.0);
                    let mut n = value.as_f64().unwrap_or(min);
                    if ui.add(egui::Slider::new(&mut n, min..=max)).changed() {
                        value = json!(n);
                    }
                }
                Some("boolean") => {
                    let mut b = value.as_bool().unwrap_or(false);
                    if ui.checkbox(&mut b, "").changed() {
                        value = json!(b);
                    }
                }
                Some("enum") => {
                    let options: Vec<(Value, String)> = f
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|o| {
                            o.iter()
                                .map(|opt| {
                                    let val = opt.get("value").cloned().unwrap_or(Value::Null);
                                    let lbl = opt
                                        .get("label")
                                        .and_then(Value::as_str)
                                        .map(String::from)
                                        .unwrap_or_else(|| val.to_string());
                                    (val, lbl)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let selected = options
                        .iter()
                        .find(|(val, _)| *val == value)
                        .map(|(_, l)| l.clone())
                        .unwrap_or_default();
                    egui::ComboBox::from_id_salt(format!("{}-{key}", v.id))
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            for (val, lbl) in &options {
                                if ui.selectable_label(*val == value, lbl).clicked() {
                                    value = val.clone();
                                }
                            }
                        });
                }
                Some("color") => {
                    let hex = value.as_str().unwrap_or("#000000").to_string();
                    let mut rgb = [0u8; 3];
                    let p = crate::video_filters::parse_hex_rgb(&hex);
                    rgb.copy_from_slice(&p);
                    if ui.color_edit_button_srgb(&mut rgb).changed() {
                        value = json!(format!("#{:02X}{:02X}{:02X}", rgb[0], rgb[1], rgb[2]));
                    }
                }
                _ => {
                    let mut s = value.as_str().unwrap_or("").to_string();
                    if ui.text_edit_singleline(&mut s).changed() {
                        value = json!(s);
                    }
                }
            }
        });
        obj.insert(key, value);
    }
    let draft_snapshot = Value::Object(obj.clone());
    ui.horizontal(|ui| {
        if ui.button(tr("Salvar ajustes")).clicked() {
            actions.push((
                "plugins.setSettings",
                json!({ "id": v.id, "settings": draft_snapshot }),
                tr("Ajustes salvos."),
            ));
        }
    });
}

/// Entradas de filtros de plugin do menu do inspetor. Devolve a ação escolhida, se houver.
pub(crate) enum PluginFilterAction {
    Add(PluginFilterRef),
    Remove(usize),
}

/// Opções de filtros de vídeo de plugins ativos: (id do plugin, tipo, rótulo).
pub(crate) fn video_filter_options(app: &PrismCastNativeApp) -> Vec<(String, String, String)> {
    active_views(app)
        .into_iter()
        .flat_map(|v| {
            let id = v.id.clone();
            let name = v.name.clone();
            v.provides
                .video_filters
                .into_iter()
                .map(move |d| (id.clone(), d.kind.clone(), format!("{name} · {}", d.name)))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Lista os filtros de plugin do item e o menu para adicionar outro. Devolve a ação escolhida.
pub(crate) fn plugin_filter_menu(
    ui: &mut Ui,
    existing: &[PluginFilterRef],
    options: &[(String, String, String)],
) -> Option<PluginFilterAction> {
    let mut action = None;
    for (i, r) in existing.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(format!("{} · {}", r.plugin_id, r.kind));
            if ui.small_button(tr("Remover")).clicked() {
                action = Some(PluginFilterAction::Remove(i));
            }
        });
    }
    ui.menu_button(tr("Adicionar filtro de plugin"), |ui| {
        if options.is_empty() {
            ui.label(tr("Nenhum plugin com filtros de vídeo ativo."));
        }
        for (plugin_id, kind, label) in options {
            if ui.button(label).clicked() {
                action = Some(PluginFilterAction::Add(PluginFilterRef {
                    plugin_id: plugin_id.clone(),
                    kind: kind.clone(),
                    params: json!({}),
                    enabled: true,
                }));
                ui.close();
            }
        }
    });
    action
}

/// Entradas de fontes de plugin para o menu "Adicionar fonte" (`docks.rs`).
pub(crate) fn plugin_source_menu(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let entries: Vec<(String, String, String)> = active_views(app)
        .into_iter()
        .flat_map(|v| {
            let name = v.name.clone();
            let id = v.id.clone();
            v.provides
                .sources
                .into_iter()
                .map(move |d| (id.clone(), d.kind.clone(), format!("{name} · {}", d.name)))
                .collect::<Vec<_>>()
        })
        .collect();
    for (plugin_id, kind, label) in entries {
        if super::docks::menu_entry(ui, Icon::Bolt, &label) {
            app.add_simple_source(SourceType::PluginSource);
            // O item recém-criado é o último da cena em edição.
            if let Some(sc) = app.editing_scene_mut() {
                if let Some(it) = sc.items.last_mut() {
                    it.settings
                        .extra
                        .insert("pluginId".into(), json!(plugin_id));
                    it.settings.extra.insert("sourceKind".into(), json!(kind));
                    it.name = label.clone();
                }
            }
            ui.close();
        }
    }
}

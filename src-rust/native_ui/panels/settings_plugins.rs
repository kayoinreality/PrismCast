//! Ajustes › PLUGINS (Fase 5): lista de plugins WASM instalados, ativação com consentimento de
//! permissões, instalação por arquivo ou pasta, ajustes gerados do `settingsSchema` e os filtros
//! e fontes que os plugins ativos oferecem aos menus do estúdio.
//!
//! O estado vem do registro global (`plugins::host()`), lido direto a cada quadro; as mudanças
//! passam pelos comandos `plugins.*` do motor. Rascunhos de ajustes e o pedido de consentimento
//! ficam na memória temporária do egui (não são persistidos).

use super::*;
use crate::native_ui::i18n::tr;
use crate::plugins::{self, FilterDecl, PluginView, Provides};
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
        theme::glass_modal_scrim(ui.ctx(), "plugin_consent");
        egui::Window::new(format!("{} {id}", tr("Permissões de")))
            .collapsible(false)
            .resizable(false)
            .frame(theme::glass_modal_frame())
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                theme::glass_window_bg(ui);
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

/// Opção de filtro de plugin para os menus e para a rotulagem da lista (vídeo ou áudio).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FilterOption {
    pub plugin_id: String,
    pub kind: String,
    /// "Plugin · Filtro", como aparece nos menus.
    pub label: String,
    /// Esquema dos parâmetros declarado pelo filtro (`params` do manifesto).
    pub schema: Option<Value>,
    /// Plugin ativo e com a permissão do grupo: só estes entram no menu "Adicionar".
    pub available: bool,
}

/// Ação sobre a lista de filtros de plugin de um item ou de um canal.
pub(crate) enum PluginFilterAction {
    Add(PluginFilterRef),
    Remove(usize),
    /// Troca um filtro (ativação ou parâmetros). `commit` marca o primeiro quadro de um arrasto,
    /// o único que entra no desfazer.
    Replace {
        index: usize,
        filter: PluginFilterRef,
        commit: bool,
    },
    Move {
        index: usize,
        up: bool,
    },
}

impl PluginFilterAction {
    /// Se a ação deve entrar no desfazer como passo próprio.
    pub(crate) fn commits(&self) -> bool {
        match self {
            Self::Replace { commit, .. } => *commit,
            _ => true,
        }
    }

    /// Aplica a ação à lista. Índices fora da lista são ignorados.
    pub(crate) fn apply(self, list: &mut Vec<PluginFilterRef>) {
        match self {
            Self::Add(r) => list.push(r),
            Self::Remove(i) => {
                if i < list.len() {
                    list.remove(i);
                }
            }
            Self::Replace { index, filter, .. } => {
                if let Some(slot) = list.get_mut(index) {
                    *slot = filter;
                }
            }
            Self::Move { index, up } => {
                let to = if up {
                    index.checked_sub(1)
                } else {
                    index.checked_add(1)
                };
                if let Some(to) = to {
                    if index < list.len() && to < list.len() {
                        list.swap(index, to);
                    }
                }
            }
        }
    }
}

fn video_decls(p: &Provides) -> &[FilterDecl] {
    &p.video_filters
}

fn audio_decls(p: &Provides) -> &[FilterDecl] {
    &p.audio_filters
}

/// Filtros declarados por todos os plugins instalados (para rotular referências antigas) de um
/// grupo; `available` vale só para plugins ativos com a permissão `perm`.
fn filter_options(
    app: &PrismCastNativeApp,
    perm: &'static str,
    pick: fn(&Provides) -> &[FilterDecl],
) -> Vec<FilterOption> {
    plugins::host()
        .views(&app.settings.plugins.plugins)
        .into_iter()
        .flat_map(|v| {
            let available = v.status == "ativo" && v.granted.iter().any(|g| g == perm);
            pick(&v.provides)
                .iter()
                .map(|d| FilterOption {
                    plugin_id: v.id.clone(),
                    kind: d.kind.clone(),
                    label: format!("{} · {}", v.name, d.name),
                    schema: d.params.clone(),
                    available,
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Opções de filtros de vídeo de plugins (`provides.videoFilters`).
pub(crate) fn video_filter_options(app: &PrismCastNativeApp) -> Vec<FilterOption> {
    filter_options(app, plugins::PERM_FRAMES, video_decls)
}

/// Opções de filtros de áudio de plugins (`provides.audioFilters`, permissão `audio`).
pub(crate) fn audio_filter_options(app: &PrismCastNativeApp) -> Vec<FilterOption> {
    filter_options(app, plugins::PERM_AUDIO, audio_decls)
}

// ----------------------------------------------------------------------------- Esquemas

/// Campos de um esquema `{ "fields": [...] }` (vazio se ausente).
fn schema_fields(schema: &Value) -> &[Value] {
    schema
        .get("fields")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Limites de um campo numérico: `min` (padrão 0) e `max` (padrão 1), com `max >= min`.
fn num_bounds(f: &Value) -> (f64, f64) {
    let min = f.get("min").and_then(Value::as_f64).unwrap_or(0.0);
    let max = f.get("max").and_then(Value::as_f64).unwrap_or(1.0);
    if max < min {
        (min, min)
    } else {
        (min, max)
    }
}

/// `#RRGGBB` em maiúsculas, ou `None` se não for uma cor hexadecimal de seis dígitos.
fn normalize_color(s: &str) -> Option<String> {
    let hex = s.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|c| c.is_ascii_hexdigit()))
        .then(|| format!("#{}", hex.to_ascii_uppercase()))
}

/// Valor de um campo: `input` convertido para o tipo do campo, ou `None` se não couber.
/// Números são limitados a `min`/`max`; enumerações aceitam só valores de `options`.
pub(crate) fn coerce_field(f: &Value, input: &Value) -> Option<Value> {
    match f.get("type").and_then(Value::as_str)? {
        "number" => {
            let (min, max) = num_bounds(f);
            let n = input.as_f64().filter(|n| n.is_finite())?;
            Some(json!(n.clamp(min, max)))
        }
        "boolean" => input.as_bool().map(|b| json!(b)),
        "string" => input.as_str().map(|s| json!(s)),
        "enum" => {
            let ok = f
                .get("options")
                .and_then(Value::as_array)
                .is_some_and(|o| o.iter().any(|opt| opt.get("value") == Some(input)));
            ok.then(|| input.clone())
        }
        "color" => normalize_color(input.as_str()?).map(|c| json!(c)),
        _ => None,
    }
}

/// Valor inicial de um campo: o `default` do esquema se for válido, senão um valor neutro
/// do tipo (mínimo, `false`, texto vazio, primeira opção, preto).
pub(crate) fn field_default(f: &Value) -> Value {
    if let Some(v) = f.get("default").and_then(|d| coerce_field(f, d)) {
        return v;
    }
    match f.get("type").and_then(Value::as_str) {
        Some("number") => json!(num_bounds(f).0),
        Some("boolean") => json!(false),
        Some("string") => json!(""),
        Some("enum") => f
            .get("options")
            .and_then(Value::as_array)
            .and_then(|o| o.first())
            .and_then(|opt| opt.get("value"))
            .cloned()
            .unwrap_or(Value::Null),
        Some("color") => json!("#000000"),
        _ => Value::Null,
    }
}

/// Objeto com o valor inicial de cada campo do esquema (parâmetros novos começam aqui).
pub(crate) fn schema_defaults(schema: Option<&Value>) -> Value {
    let mut out = serde_json::Map::new();
    for f in schema.map(schema_fields).unwrap_or(&[]) {
        if let Some(key) = f
            .get("key")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
        {
            out.insert(key.to_string(), field_default(f));
        }
    }
    Value::Object(out)
}

/// Parâmetros válidos para o esquema: cada campo convertido ou no padrão; chaves desconhecidas
/// saem. Sem esquema, o resultado é `{}`.
pub(crate) fn coerce_params(schema: Option<&Value>, values: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for f in schema.map(schema_fields).unwrap_or(&[]) {
        let Some(key) = f
            .get("key")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
        else {
            continue;
        };
        let v = values
            .get(key)
            .and_then(|v| coerce_field(f, v))
            .unwrap_or_else(|| field_default(f));
        out.insert(key.to_string(), v);
    }
    Value::Object(out)
}

/// Editor genérico de um esquema sobre o objeto `values` (usado pelos ajustes do plugin e pelos
/// parâmetros dos filtros). Campos ausentes recebem o padrão. Devolve `Some(commit)` quando um
/// campo mudou; `commit` é verdadeiro no primeiro quadro da mudança (um arrasto conta uma vez).
pub(crate) fn schema_editor(
    ui: &mut Ui,
    salt: &str,
    schema: &Value,
    values: &mut Value,
) -> Option<bool> {
    let fields = schema_fields(schema);
    if fields.is_empty() {
        return None;
    }
    if !values.is_object() {
        *values = json!({});
    }
    let mut change: Option<bool> = None;
    for f in fields {
        let Some(key) = f
            .get("key")
            .and_then(Value::as_str)
            .filter(|k| !k.is_empty())
        else {
            continue;
        };
        let label = f.get("label").and_then(Value::as_str).unwrap_or(key);
        let current = values
            .get(key)
            .and_then(|v| coerce_field(f, v))
            .unwrap_or_else(|| field_default(f));
        let mut value = current.clone();
        let mut commit = true;
        ui.horizontal(|ui| {
            ui.label(label);
            match f.get("type").and_then(Value::as_str) {
                Some("number") => {
                    let (min, max) = num_bounds(f);
                    let step = f.get("step").and_then(Value::as_f64).filter(|s| *s > 0.0);
                    let mut n = value.as_f64().unwrap_or(min);
                    let mut slider = egui::Slider::new(&mut n, min..=max);
                    if let Some(s) = step {
                        slider = slider.step_by(s);
                    }
                    let r = ui.add(slider);
                    if r.changed() {
                        value = json!(n);
                        commit = r.drag_started() || !r.dragged();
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
                    theme::GlassCombo::from_id_salt(format!("{salt}-{key}"))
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
                Some("string") => {
                    let mut s = value.as_str().unwrap_or("").to_string();
                    if ui.text_edit_singleline(&mut s).changed() {
                        value = json!(s);
                    }
                }
                _ => {}
            }
        });
        if value != current {
            change = Some(change.unwrap_or(false) || commit);
        }
        if let Some(obj) = values.as_object_mut() {
            obj.insert(key.to_string(), value);
        }
    }
    change
}

// ----------------------------------------------------------------------------- Ajustes

/// Formulário de `settingsSchema` de um plugin ativo (rascunho salvo pelo botão).
fn settings_form(
    ui: &mut Ui,
    v: &PluginView,
    state: &mut PluginsUi,
    actions: &mut Vec<(&'static str, Value, &'static str)>,
) {
    let Some(schema) = v.settings_schema.as_ref() else {
        return;
    };
    if schema_fields(schema).is_empty() {
        return;
    }
    let draft = state.drafts.entry(v.id.clone()).or_insert_with(|| {
        if v.settings.is_object() {
            v.settings.clone()
        } else {
            json!({})
        }
    });
    schema_editor(ui, &v.id, schema, draft);
    let draft_snapshot = draft.clone();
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

// ----------------------------------------------------------------------------- Filtros

/// Lista os filtros de plugin de um item ou canal (ativar, mover, remover, parâmetros) e o menu
/// para adicionar outro. `salt` separa os ids do egui entre telas; `empty_msg` aparece com o
/// menu vazio. Devolve a ação escolhida neste quadro, se houver.
pub(crate) fn plugin_filter_menu(
    ui: &mut Ui,
    salt: &str,
    existing: &[PluginFilterRef],
    options: &[FilterOption],
    empty_msg: &str,
) -> Option<PluginFilterAction> {
    let mut action = None;
    let last = existing.len().saturating_sub(1);
    for (i, r) in existing.iter().enumerate() {
        let opt = options
            .iter()
            .find(|o| o.plugin_id == r.plugin_id && o.kind == r.kind);
        ui.push_id((salt, i), |ui| {
            ui.horizontal(|ui| {
                let title = opt
                    .map(|o| o.label.clone())
                    .unwrap_or_else(|| format!("{} · {}", r.plugin_id, r.kind));
                let mut en = r.enabled;
                if ui.add(GlassToggle::new(&mut en).label(title)).changed() {
                    action = Some(PluginFilterAction::Replace {
                        index: i,
                        filter: PluginFilterRef {
                            enabled: en,
                            ..r.clone()
                        },
                        commit: true,
                    });
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if theme::icon_button(ui, Icon::Trash, tr("Remover filtro")).clicked() {
                        action = Some(PluginFilterAction::Remove(i));
                    }
                    if theme::icon_button(ui, Icon::ChevronDown, tr("Mover para baixo")).clicked()
                        && i < last
                    {
                        action = Some(PluginFilterAction::Move {
                            index: i,
                            up: false,
                        });
                    }
                    if theme::icon_button(ui, Icon::ChevronUp, tr("Mover para cima")).clicked()
                        && i > 0
                    {
                        action = Some(PluginFilterAction::Move { index: i, up: true });
                    }
                });
            });
            match opt {
                None => {
                    ui.label(
                        RichText::new(tr("Filtro indisponível (plugin desativado ou removido)"))
                            .size(11.0),
                    );
                }
                Some(o) => {
                    if let Some(schema) = o.schema.as_ref() {
                        if !schema_fields(schema).is_empty() {
                            egui::CollapsingHeader::new(tr("Parâmetros"))
                                .id_salt((salt, i, "params"))
                                .default_open(false)
                                .show(ui, |ui| {
                                    let mut vals = coerce_params(Some(schema), &r.params);
                                    if let Some(commit) =
                                        schema_editor(ui, &format!("{salt}-{i}"), schema, &mut vals)
                                    {
                                        action = Some(PluginFilterAction::Replace {
                                            index: i,
                                            filter: PluginFilterRef {
                                                params: vals,
                                                ..r.clone()
                                            },
                                            commit,
                                        });
                                    }
                                });
                        }
                    }
                }
            }
        });
    }
    theme::glass_menu_button(ui, tr("Adicionar filtro de plugin"), None, |ui| {
        let mut any = false;
        for o in options.iter().filter(|o| o.available) {
            any = true;
            if ui.button(o.label.as_str()).clicked() {
                action = Some(PluginFilterAction::Add(PluginFilterRef {
                    plugin_id: o.plugin_id.clone(),
                    kind: o.kind.clone(),
                    params: schema_defaults(o.schema.as_ref()),
                    enabled: true,
                }));
                ui.close();
            }
        }
        if !any {
            ui.label(empty_msg);
        }
    });
    action
}

/// Entradas de fontes de plugin para o menu "Adicionar fonte" (`docks.rs`).
pub(crate) fn plugin_source_menu(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let entries: Vec<(String, String, String)> = plugins::host()
        .views(&app.settings.plugins.plugins)
        .into_iter()
        .filter(|v| v.status == "ativo")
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

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Value {
        json!({ "fields": [
            { "key": "intensidade", "type": "number", "min": 0, "max": 1, "step": 0.05, "default": 0.5 },
            { "key": "ativo", "type": "boolean", "default": true },
            { "key": "texto", "type": "string" },
            { "key": "modo", "type": "enum", "options": [ { "value": "a" }, { "value": "b" } ], "default": "b" },
            { "key": "cor", "type": "color", "default": "#ff0080" },
            { "key": "sem_padrao", "type": "number", "min": 2, "max": 5 },
            { "key": "enum_sem_padrao", "type": "enum", "options": [ { "value": "x" }, { "value": "y" } ] }
        ] })
    }

    fn filter(kind: &str) -> PluginFilterRef {
        PluginFilterRef {
            plugin_id: "p".into(),
            kind: kind.into(),
            params: json!({}),
            enabled: true,
        }
    }

    #[test]
    fn defaults_come_from_schema() {
        let s = schema();
        assert_eq!(
            schema_defaults(Some(&s)),
            json!({
                "intensidade": 0.5,
                "ativo": true,
                "texto": "",
                "modo": "b",
                "cor": "#FF0080",
                "sem_padrao": 2.0,
                "enum_sem_padrao": "x"
            })
        );
        assert_eq!(schema_defaults(None), json!({}));
    }

    #[test]
    fn values_are_coerced_to_the_field_type() {
        let s = schema();
        let fields = schema_fields(&s);
        let number = &fields[0];
        assert_eq!(coerce_field(number, &json!(3.0)), Some(json!(1.0)));
        assert_eq!(coerce_field(number, &json!(-1)), Some(json!(0.0)));
        assert_eq!(coerce_field(number, &json!("x")), None);
        assert_eq!(coerce_field(&fields[1], &json!("sim")), None);
        assert_eq!(coerce_field(&fields[2], &json!(7)), None);
        let modo = &fields[3];
        assert_eq!(coerce_field(modo, &json!("a")), Some(json!("a")));
        assert_eq!(coerce_field(modo, &json!("z")), None);
        let cor = &fields[4];
        assert_eq!(coerce_field(cor, &json!("#abcdef")), Some(json!("#ABCDEF")));
        assert_eq!(coerce_field(cor, &json!("abcdef")), None);
        assert_eq!(coerce_field(cor, &json!("#GG0000")), None);
    }

    #[test]
    fn params_fill_missing_fields_and_drop_unknown_keys() {
        let s = schema();
        let out = coerce_params(
            Some(&s),
            &json!({ "intensidade": 9, "ativo": "nao", "extra": 1 }),
        );
        assert_eq!(out["intensidade"], json!(1.0));
        assert_eq!(out["ativo"], json!(true));
        assert_eq!(out["modo"], json!("b"));
        assert!(out.get("extra").is_none());
        assert_eq!(coerce_params(None, &json!({ "a": 1 })), json!({}));
    }

    #[test]
    fn list_actions_apply_to_the_filter_list() {
        let mut list = vec![filter("um"), filter("dois")];
        PluginFilterAction::Move {
            index: 0,
            up: false,
        }
        .apply(&mut list);
        assert_eq!(list[0].kind, "dois");
        PluginFilterAction::Move { index: 0, up: true }.apply(&mut list);
        assert_eq!(list[0].kind, "dois", "subir o primeiro não muda nada");
        PluginFilterAction::Move {
            index: 1,
            up: false,
        }
        .apply(&mut list);
        assert_eq!(list[1].kind, "um", "descer o último não muda nada");
        PluginFilterAction::Replace {
            index: 1,
            filter: PluginFilterRef {
                enabled: false,
                ..filter("tres")
            },
            commit: true,
        }
        .apply(&mut list);
        assert_eq!(list[1].kind, "tres");
        assert!(!list[1].enabled);
        PluginFilterAction::Remove(9).apply(&mut list);
        assert_eq!(list.len(), 2);
        PluginFilterAction::Remove(0).apply(&mut list);
        assert_eq!(list.len(), 1);
        PluginFilterAction::Add(filter("novo")).apply(&mut list);
        assert_eq!(list[1].kind, "novo");
    }

    #[test]
    fn only_the_first_frame_of_a_replace_is_an_undo_step() {
        let drag = PluginFilterAction::Replace {
            index: 0,
            filter: filter("a"),
            commit: false,
        };
        assert!(!drag.commits());
        assert!(PluginFilterAction::Remove(0).commits());
    }
}

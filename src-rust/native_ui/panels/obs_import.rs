//! Assistente "Importar do OBS": encontra a instalação do OBS (ou uma pasta escolhida), deixa
//! escolher coleção de cenas e perfil, mostra uma prévia com avisos e só então aplica.
//!
//! Nada é gravado antes da última etapa. Chamadas ao motor vão por `obs_import.*`; as respostas
//! voltam pelo canal de fundo (`BgUiMsg::ObsImport`) e são tratadas em `obs_import_result`.

use super::*;
use crate::obs_import::ScanEntry;

/// Estado do assistente. Mantido no app para que reabrir a janela não perca a escolha.
#[derive(Debug, Clone)]
pub(crate) struct ObsImportState {
    /// 0 origem · 1 escolha · 2 prévia · 3 aplicar
    pub step: usize,
    pub roots: Vec<ScanEntry>,
    pub scanned: bool,
    pub root_idx: usize,
    pub custom_dir: String,
    pub collection: Option<String>,
    pub profile: Option<String>,
    pub import_scenes: bool,
    pub import_audio: bool,
    pub import_profile: bool,
    pub import_key: bool,
    pub summary: Option<Value>,
    pub warnings: Vec<String>,
    pub confirmed: bool,
    pub busy: bool,
    pub error: Option<String>,
}

impl Default for ObsImportState {
    fn default() -> Self {
        Self {
            step: 0,
            roots: Vec::new(),
            scanned: false,
            root_idx: 0,
            custom_dir: String::new(),
            collection: None,
            profile: None,
            import_scenes: true,
            import_audio: true,
            import_profile: true,
            import_key: false,
            summary: None,
            warnings: Vec::new(),
            confirmed: false,
            busy: false,
            error: None,
        }
    }
}

impl ObsImportState {
    /// Volta às escolhas padrão, mantendo as pastas já escaneadas.
    fn restart(&mut self) {
        let roots = std::mem::take(&mut self.roots);
        let scanned = self.scanned;
        *self = Self {
            roots,
            scanned,
            ..Self::default()
        };
        self.select_defaults();
    }

    /// Escolhe a primeira coleção e o primeiro perfil da instalação selecionada.
    fn select_defaults(&mut self) {
        let Some(root) = self.roots.get(self.root_idx) else {
            self.collection = None;
            self.profile = None;
            return;
        };
        self.collection = root.collections.first().cloned();
        self.profile = root.profiles.first().cloned();
        if self.collection.is_none() {
            self.import_scenes = false;
            self.import_audio = false;
        }
        if self.profile.is_none() {
            self.import_profile = false;
            self.import_key = false;
        }
    }

    fn root_path(&self) -> String {
        self.roots
            .get(self.root_idx)
            .map(|r| r.path.clone())
            .unwrap_or_default()
    }

    /// Corpo de `obs_import.preview` / `obs_import.apply`, a partir das escolhas da UI.
    fn request(&self) -> Value {
        json!({
            "root": self.root_path(),
            "collection": self.collection,
            "profile": self.profile,
            "importScenes": self.import_scenes && self.collection.is_some(),
            "importAudio": self.import_audio && self.collection.is_some(),
            "importProfile": self.import_profile && self.profile.is_some(),
            "importStreamKey": self.import_key && self.import_profile && self.profile.is_some(),
        })
    }

    /// Verdadeiro quando a importação substitui cenas ou canais atuais.
    fn replaces_current(&self) -> bool {
        (self.import_scenes && self.collection.is_some())
            || (self.import_audio && self.collection.is_some())
    }
}

/// Envia um comando `obs_import.*` ao motor e devolve a resposta ao canal de fundo.
/// Cada nome aparece como literal em `handle_command`, para o teste de contrato da UI vê-lo.
fn spawn_engine(app: &PrismCastNativeApp, method: &'static str, params: Value) {
    let engine = app.engine.clone();
    let tx = app.bg_tx.clone();
    app.rt.spawn(async move {
        let value = match method {
            "obs_import.scan" => engine.handle_command("obs_import.scan", params).await,
            "obs_import.preview" => engine.handle_command("obs_import.preview", params).await,
            "obs_import.apply" => engine.handle_command("obs_import.apply", params).await,
            _ => json!({ "ok": false, "error": "Comando desconhecido." }),
        };
        let _ = tx.send(BgUiMsg::ObsImport { op: method, value });
    });
}

fn start_scan(app: &mut PrismCastNativeApp, dir: &str) {
    // Marca já no início: uma falha não pode disparar um novo scan a cada quadro.
    app.obs_import.scanned = true;
    app.obs_import.busy = true;
    app.obs_import.error = None;
    spawn_engine(app, "obs_import.scan", json!({ "dir": dir }));
}

fn start_preview(app: &mut PrismCastNativeApp) {
    app.obs_import.busy = true;
    app.obs_import.error = None;
    let params = app.obs_import.request();
    spawn_engine(app, "obs_import.preview", params);
}

fn start_apply(app: &mut PrismCastNativeApp) {
    app.obs_import.busy = true;
    app.obs_import.error = None;
    let params = app.obs_import.request();
    spawn_engine(app, "obs_import.apply", params);
}

impl PrismCastNativeApp {
    /// Trata a resposta de um comando `obs_import.*`.
    pub(crate) fn obs_import_result(&mut self, op: &str, value: Value) {
        self.obs_import.busy = false;
        let ok = value.get("ok").and_then(Value::as_bool).unwrap_or(false);
        if !ok {
            let msg = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Falha ao importar do OBS.")
                .to_string();
            self.obs_import.error = Some(msg.clone());
            self.notify(msg, true);
            return;
        }
        match op {
            "obs_import.scan" => {
                let found: Vec<ScanEntry> = value
                    .get("roots")
                    .and_then(|r| serde_json::from_value(r.clone()).ok())
                    .unwrap_or_default();
                let st = &mut self.obs_import;
                st.scanned = true;
                let mut chosen: Option<usize> = None;
                let mut any_content = false;
                for entry in found {
                    any_content |= !entry.collections.is_empty() || !entry.profiles.is_empty();
                    let pos = match st.roots.iter().position(|r| r.path == entry.path) {
                        Some(p) => p,
                        None => {
                            st.roots.push(entry);
                            st.roots.len() - 1
                        }
                    };
                    chosen.get_or_insert(pos);
                }
                if let Some(p) = chosen {
                    st.root_idx = p;
                }
                st.select_defaults();
                if st.roots.is_empty() {
                    st.error = Some(tr("Nenhuma instalação do OBS foi encontrada nesta máquina. Escolha a pasta manualmente.").to_string());
                } else if !any_content {
                    st.error =
                        Some(tr("Essa pasta não tem coleções nem perfis do OBS.").to_string());
                }
            }
            "obs_import.preview" => {
                let st = &mut self.obs_import;
                st.summary = value.get("summary").cloned();
                st.warnings = value
                    .get("warnings")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                st.confirmed = false;
                st.step = 2;
            }
            "obs_import.apply" => {
                let warnings = value
                    .get("warnings")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                self.obs_import_open = false;
                self.obs_import.restart();
                let msg = if warnings > 0 {
                    format!(
                        "{} {}",
                        tr("Importação do OBS concluída."),
                        tr("Revise os itens marcados no Estúdio.")
                    )
                } else {
                    tr("Importação do OBS concluída.").to_string()
                };
                self.notify(msg, false);
            }
            _ => {}
        }
    }
}

/// Janela do assistente. Só desenha quando `app.obs_import_open` está ligado.
pub(crate) fn show_obs_import_window(app: &mut PrismCastNativeApp, ctx: &Context) {
    if !app.obs_import_open {
        return;
    }
    if !app.obs_import.scanned && !app.obs_import.busy {
        start_scan(app, "");
    }
    let mut open = true;
    theme::glass_modal_scrim(ctx, "obs_import");
    egui::Window::new(tr("Importar do OBS"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(560.0)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .order(egui::Order::Foreground)
        .frame(theme::glass_modal_frame())
        .show(ctx, |ui| {
            theme::glass_window_bg(ui);
            step_indicator(ui, app.obs_import.step);
            ui.add_space(10.0);
            if let Some(err) = app.obs_import.error.clone() {
                ui.label(theme::text(
                    ui,
                    err,
                    12.5,
                    FontWeight::Medium,
                    theme::METER_CLIP,
                ));
                ui.add_space(6.0);
            }
            match app.obs_import.step {
                0 => step_origin(app, ui),
                1 => step_choose(app, ui),
                2 => step_preview(app, ui),
                _ => step_apply(app, ui),
            }
            if app.obs_import.busy {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(tr("Aguarde…"));
                });
            }
        });
    if !open {
        app.obs_import_open = false;
    }
}

/// Cartão da tela de Ajustes que abre o assistente.
pub(crate) fn show_obs_import_card(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    GlassCard::new()
        .elevation(GlassElevation::Elevated)
        .padding(Margin::same(16))
        .fill_width(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                theme::icon(ui, Icon::Download, 16.0, prism.palette.accent);
                ui.label(theme::text(
                    ui,
                    tr("Migrar do OBS"),
                    15.5,
                    FontWeight::Semibold,
                    prism.palette.text_primary,
                ));
            });
            ui.label(theme::text(
                ui,
                tr("Traga cenas, fontes, filtros, canais de áudio e o perfil de saída do OBS Studio em um passo. Nada muda até a confirmação final."),
                12.0,
                FontWeight::Regular,
                prism.palette.text_secondary,
            ));
            ui.add_space(10.0);
            if theme::button(
                ui,
                tr("Importar do OBS"),
                BtnOpts::new(Btn::Secondary).icon(Icon::Download).height(34.0),
            )
            .clicked()
            {
                app.obs_import_open = true;
            }
        });
}

fn step_indicator(ui: &mut Ui, current: usize) {
    const LABELS: [&str; 4] = ["Origem", "Escolha", "Prévia", "Aplicar"];
    let prism = ui.ctx().prism_theme();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (i, &label) in LABELS.iter().enumerate() {
            let active = i == current;
            let color = if active || i < current {
                prism.palette.accent
            } else {
                prism.palette.text_muted
            };
            ui.label(theme::text(
                ui,
                format!("{}. {}", i + 1, tr(label)),
                12.5,
                if active {
                    FontWeight::Semibold
                } else {
                    FontWeight::Medium
                },
                color,
            ));
            if i + 1 < LABELS.len() {
                ui.label(theme::text(
                    ui,
                    "›",
                    12.5,
                    FontWeight::Regular,
                    prism.palette.text_muted,
                ));
            }
        }
    });
}

fn step_origin(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    ui.label(theme::text(
        ui,
        tr("Escolha a instalação do OBS Studio de onde vêm as cenas e o perfil."),
        13.0,
        FontWeight::Regular,
        prism.palette.text_secondary,
    ));
    ui.add_space(8.0);
    for i in 0..app.obs_import.roots.len() {
        let label = {
            let r = &app.obs_import.roots[i];
            format!(
                "{}  ·  {} {} · {} {}",
                r.path,
                r.collections.len(),
                tr("coleções"),
                r.profiles.len(),
                tr("perfis")
            )
        };
        ui.radio_value(&mut app.obs_import.root_idx, i, label);
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if theme::button(
            ui,
            tr("Escolher pasta…"),
            BtnOpts::new(Btn::Secondary).icon(Icon::Folder).height(34.0),
        )
        .clicked()
        {
            if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                let p = dir.to_string_lossy().to_string();
                app.obs_import.custom_dir = p.clone();
                start_scan(app, &p);
            }
        }
        let can_continue = !app.obs_import.roots.is_empty() && !app.obs_import.busy;
        if theme::button(
            ui,
            tr("Continuar"),
            BtnOpts::new(Btn::Accent).height(34.0).enabled(can_continue),
        )
        .clicked()
        {
            app.obs_import.select_defaults();
            app.obs_import.step = 1;
        }
    });
}

fn step_choose(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let (collections, profiles) = app
        .obs_import
        .roots
        .get(app.obs_import.root_idx)
        .map(|r| (r.collections.clone(), r.profiles.clone()))
        .unwrap_or_default();

    ui.label(theme::text(
        ui,
        tr("Coleção de cenas"),
        12.5,
        FontWeight::Semibold,
        prism.palette.text_primary,
    ));
    ui.checkbox(
        &mut app.obs_import.import_scenes,
        tr("Cenas, fontes e filtros (substitui as cenas atuais)"),
    );
    combo(
        ui,
        "obs_collection",
        &collections,
        &mut app.obs_import.collection,
    );
    ui.checkbox(
        &mut app.obs_import.import_audio,
        tr("Canais de áudio (substitui os canais atuais)"),
    );
    ui.add_space(10.0);

    ui.label(theme::text(
        ui,
        tr("Perfil de saída"),
        12.5,
        FontWeight::Semibold,
        prism.palette.text_primary,
    ));
    ui.checkbox(
        &mut app.obs_import.import_profile,
        tr("Resolução, FPS, encoder, gravação e destino RTMP"),
    );
    combo(ui, "obs_profile", &profiles, &mut app.obs_import.profile);
    ui.add_space(4.0);
    ui.add_enabled_ui(app.obs_import.import_profile, |ui| {
        ui.checkbox(
            &mut app.obs_import.import_key,
            tr("Importar também a chave de transmissão"),
        );
    });
    ui.label(theme::text(
        ui,
        tr("A chave vai para o cofre do PrismCast, como as demais chaves. Fica desmarcada por padrão."),
        11.5,
        FontWeight::Regular,
        prism.palette.text_muted,
    ));

    ui.add_space(14.0);
    let has_choice = (app.obs_import.import_scenes && app.obs_import.collection.is_some())
        || (app.obs_import.import_audio && app.obs_import.collection.is_some())
        || (app.obs_import.import_profile && app.obs_import.profile.is_some());
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if theme::button(ui, tr("Voltar"), BtnOpts::new(Btn::Ghost).height(34.0)).clicked() {
            app.obs_import.step = 0;
        }
        if theme::button(
            ui,
            tr("Ver prévia"),
            BtnOpts::new(Btn::Accent)
                .height(34.0)
                .enabled(has_choice && !app.obs_import.busy),
        )
        .clicked()
        {
            start_preview(app);
        }
    });
}

/// Lista suspensa com "não importar" + os nomes encontrados.
fn combo(ui: &mut Ui, id: &str, names: &[String], selected: &mut Option<String>) {
    if names.is_empty() {
        ui.label(tr("Nenhuma encontrada nesta instalação."));
        return;
    }
    let text = selected
        .clone()
        .unwrap_or_else(|| tr("Não importar").to_string());
    theme::GlassCombo::from_id_salt(id)
        .selected_text(text)
        .width(360.0)
        .show_ui(ui, |ui| {
            for n in names {
                ui.selectable_value(selected, Some(n.clone()), n);
            }
        });
}

fn step_preview(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let summary = app.obs_import.summary.clone().unwrap_or(Value::Null);
    let count = |key: &str| summary.get(key).and_then(Value::as_u64).unwrap_or(0);

    ui.label(theme::text(
        ui,
        tr("Prévia do que será importado. Nada foi alterado ainda."),
        13.0,
        FontWeight::Regular,
        prism.palette.text_secondary,
    ));
    ui.add_space(8.0);
    egui::Grid::new("obs_preview_grid")
        .num_columns(2)
        .spacing([18.0, 6.0])
        .show(ui, |ui| {
            let rows = [
                (tr("Cenas"), count("scenes")),
                (tr("Itens de cena"), count("items")),
                (tr("Grupos"), count("groups")),
                (tr("Filtros"), count("filters")),
                (tr("Canais de áudio"), count("audioChannels")),
                (tr("Transições"), count("transitions")),
            ];
            for (label, n) in rows {
                ui.label(theme::text(
                    ui,
                    label,
                    12.5,
                    FontWeight::Medium,
                    prism.palette.text_secondary,
                ));
                ui.label(theme::text(
                    ui,
                    n.to_string(),
                    12.5,
                    FontWeight::Semibold,
                    prism.palette.text_primary,
                ));
                ui.end_row();
            }
        });
    let dest = summary.get("destination").and_then(Value::as_str);
    if let Some(server) = dest {
        ui.add_space(4.0);
        ui.label(theme::text(
            ui,
            format!("{}: {server}", tr("Destino RTMP")),
            12.0,
            FontWeight::Regular,
            prism.palette.text_secondary,
        ));
    }
    let key_note = if summary
        .get("streamKey")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        tr("Chave de transmissão: será guardada no cofre.")
    } else {
        tr("Chave de transmissão: não importada.")
    };
    ui.label(theme::text(
        ui,
        key_note,
        12.0,
        FontWeight::Regular,
        prism.palette.text_muted,
    ));

    ui.add_space(10.0);
    let warnings = app.obs_import.warnings.clone();
    ui.label(theme::text(
        ui,
        format!(
            "{} {}",
            warnings.len(),
            tr("avisos — itens que pedem ajuste manual")
        ),
        12.5,
        FontWeight::Semibold,
        if warnings.is_empty() {
            prism.palette.text_secondary
        } else {
            theme::METER_WARN
        },
    ));
    if !warnings.is_empty() {
        egui::ScrollArea::vertical()
            .max_height(180.0)
            .id_salt("obs_warnings")
            .show(ui, |ui| {
                for w in &warnings {
                    ui.label(theme::text(
                        ui,
                        format!("• {w}"),
                        12.0,
                        FontWeight::Regular,
                        prism.palette.text_secondary,
                    ));
                }
            });
    }

    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if theme::button(ui, tr("Voltar"), BtnOpts::new(Btn::Ghost).height(34.0)).clicked() {
            app.obs_import.step = 1;
        }
        if theme::button(ui, tr("Aplicar…"), BtnOpts::new(Btn::Accent).height(34.0)).clicked() {
            app.obs_import.step = 3;
        }
    });
}

fn step_apply(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let replaces = app.obs_import.replaces_current();
    if replaces {
        ui.label(theme::text(
            ui,
            tr("Isto substitui as cenas e os canais de áudio atuais pelos do OBS."),
            13.0,
            FontWeight::Semibold,
            prism.palette.text_primary,
        ));
        ui.label(theme::text(
            ui,
            tr("Sugestão: exporte ou faça backup das suas cenas antes de continuar."),
            12.0,
            FontWeight::Regular,
            prism.palette.text_secondary,
        ));
        ui.add_space(6.0);
        ui.checkbox(
            &mut app.obs_import.confirmed,
            tr("Entendo que as cenas e os canais atuais serão substituídos"),
        );
    } else {
        ui.label(theme::text(
            ui,
            tr("Só o perfil de saída será alterado. Cenas e áudio atuais são mantidos."),
            13.0,
            FontWeight::Regular,
            prism.palette.text_secondary,
        ));
        app.obs_import.confirmed = true;
    }
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if theme::button(ui, tr("Voltar"), BtnOpts::new(Btn::Ghost).height(34.0)).clicked() {
            app.obs_import.step = 2;
        }
        let can_apply = app.obs_import.confirmed && !app.obs_import.busy;
        if theme::button(
            ui,
            tr("Importar agora"),
            BtnOpts::new(Btn::Accent).height(34.0).enabled(can_apply),
        )
        .clicked()
        {
            start_apply(app);
        }
    });
}

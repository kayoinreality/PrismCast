//! Ajustes de NDI: estado do NDI Runtime, saída NDI do programa e da prévia, e caminho manual do
//! runtime. Também guarda a lista de fontes encontradas, usada pelo inspetor de `Fonte NDI`.
//!
//! Mesmo padrão de `settings_output`: a UI atualiza `app.settings` na hora e persiste só o trecho
//! alterado. Os dados do motor (`ndi.status`, `ndi.sources`) chegam por segundo plano e ficam em
//! um estado compartilhado, lido a cada quadro.

use super::*;
use crate::ndi::{INSTALL_URL, RUNTIME_NOT_FOUND};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Resultado mais recente de `ndi.status` e `ndi.sources`, atualizado em segundo plano.
#[derive(Debug, Clone, Default)]
pub struct NdiUiState {
    /// `None` enquanto o status ainda não foi consultado.
    pub found: Option<bool>,
    pub version: Option<String>,
    pub runtime_error: Option<String>,
    pub program_dropped: u64,
    pub preview_dropped: u64,
    pub outputs_error: Option<String>,
    status_inflight: bool,
    status_at: Option<Instant>,
    pub sources: Vec<String>,
    pub sources_loaded: bool,
    pub sources_error: Option<String>,
    sources_inflight: bool,
}

fn state() -> &'static Mutex<NdiUiState> {
    static STATE: OnceLock<Mutex<NdiUiState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(NdiUiState::default()))
}

/// Cópia do estado atual (curta: só clona os dados já prontos).
pub fn snapshot() -> NdiUiState {
    state().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

fn update(f: impl FnOnce(&mut NdiUiState)) {
    f(&mut state().lock().unwrap_or_else(|e| e.into_inner()));
}

/// Consulta `ndi.status` em segundo plano, no máximo a cada 2 segundos.
pub(crate) fn refresh_status(app: &PrismCastNativeApp) {
    let due = {
        let s = state().lock().unwrap_or_else(|e| e.into_inner());
        !s.status_inflight
            && s.status_at
                .is_none_or(|t| t.elapsed() > Duration::from_secs(2))
    };
    if !due {
        return;
    }
    update(|s| {
        s.status_inflight = true;
        s.status_at = Some(Instant::now());
    });
    let engine = app.engine.clone();
    app.rt.spawn(async move {
        let v = engine.handle_command("ndi.status", json!({})).await;
        update(|s| {
            s.status_inflight = false;
            s.found = Some(v.get("found").and_then(Value::as_bool).unwrap_or(false));
            s.version = v.get("version").and_then(Value::as_str).map(str::to_string);
            s.runtime_error = v.get("error").and_then(Value::as_str).map(str::to_string);
            let outs = v.get("outputs");
            s.program_dropped = outs
                .and_then(|o| o.get("programDropped"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            s.preview_dropped = outs
                .and_then(|o| o.get("previewDropped"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            s.outputs_error = outs
                .and_then(|o| o.get("lastError"))
                .and_then(Value::as_str)
                .map(str::to_string);
        });
    });
}

/// Procura fontes NDI na rede (`ndi.sources`) em segundo plano. Ignora o pedido se já houver um.
pub(crate) fn request_sources(app: &PrismCastNativeApp) {
    if snapshot().sources_inflight {
        return;
    }
    update(|s| {
        s.sources_inflight = true;
        s.sources_error = None;
    });
    let engine = app.engine.clone();
    app.rt.spawn(async move {
        let v = engine
            .handle_command("ndi.sources", json!({ "waitMs": 1500 }))
            .await;
        update(|s| {
            s.sources_inflight = false;
            s.sources_loaded = true;
            s.sources = v
                .get("sources")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            s.sources_error = if v.get("ok").and_then(Value::as_bool) == Some(false) {
                v.get("error").and_then(Value::as_str).map(str::to_string)
            } else {
                None
            };
        });
    });
}

/// Persiste um trecho de `ndi` (patch camelCase). O motor reaplica as saídas se algo mudou.
fn persist_ndi(app: &PrismCastNativeApp, patch: Value) {
    app.persist_settings(json!({ "ndi": patch }));
}

pub(crate) fn show_ndi_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    refresh_status(app);
    let st = snapshot();
    if st.found.is_none() || st.status_inflight || st.sources_inflight {
        ui.ctx().request_repaint_after(Duration::from_millis(200));
    }

    theme::list_group(ui, Some(tr("NDI")), |g, ui| {
        let state = match st.found {
            None => tr("Verificando o NDI Runtime…").to_string(),
            Some(true) => format!(
                "{}: {}",
                tr("NDI Runtime encontrado"),
                st.version.as_deref().unwrap_or("?")
            ),
            Some(false) => tr(RUNTIME_NOT_FOUND).to_string(),
        };
        g.row(ui, "NDI Runtime", Some(&state), |ui| {
            if st.found == Some(false)
                && theme::button(
                    ui,
                    tr("Baixar NDI Runtime"),
                    BtnOpts::new(Btn::Secondary).small().icon(Icon::Globe),
                )
                .clicked()
            {
                let _ = open::that(INSTALL_URL);
            }
        });
        if let Some(err) = st.outputs_error.as_deref() {
            g.block(ui, |ui| {
                ui.add(
                    egui::Label::new(theme::text(
                        ui,
                        err,
                        12.0,
                        FontWeight::Regular,
                        theme::SPEC_YELLOW,
                    ))
                    .wrap(),
                );
            });
        }

        // ---- Saída do programa
        let mut prog_on = app.settings.ndi.program_output_enabled;
        g.row(
            ui,
            tr("Saída NDI do programa"),
            Some(tr("Envia o que está no ar para outros PCs da rede")),
            |ui| {
                if theme::toggle(ui, &mut prog_on).changed() {
                    app.settings.ndi.program_output_enabled = prog_on;
                    persist_ndi(app, json!({ "programOutputEnabled": prog_on }));
                }
            },
        );
        if prog_on {
            let name = &mut app.settings.ndi.program_output_name;
            if output_name_row(g, ui, "ndi_program_name", name) {
                let name = name.clone();
                persist_ndi(app, json!({ "programOutputName": name }));
            }
        }

        // ---- Saída da prévia
        let mut prev_on = app.settings.ndi.preview_output_enabled;
        g.row(
            ui,
            tr("Saída NDI da prévia"),
            Some(tr("A prévia só é enviada com o Modo Estúdio ligado.")),
            |ui| {
                if theme::toggle(ui, &mut prev_on).changed() {
                    app.settings.ndi.preview_output_enabled = prev_on;
                    persist_ndi(app, json!({ "previewOutputEnabled": prev_on }));
                }
            },
        );
        if prev_on {
            let name = &mut app.settings.ndi.preview_output_name;
            if output_name_row(g, ui, "ndi_preview_name", name) {
                let name = name.clone();
                persist_ndi(app, json!({ "previewOutputName": name }));
            }
        }

        if (prog_on || prev_on) && st.found == Some(true) {
            let dropped = format!("{} / {}", st.program_dropped, st.preview_dropped);
            g.row(
                ui,
                tr("Quadros descartados (programa / prévia)"),
                None,
                |ui| {
                    let fg = theme::pal(ui).fg_2;
                    ui.label(theme::num_text(ui, dropped, 12.0, FontWeight::Medium, fg));
                },
            );
        }

        // ---- Caminho manual do runtime
        g.row(
            ui,
            tr("Caminho do NDI Runtime (opcional)"),
            Some(tr(
                "Vazio = procurar nos locais padrão da instalação do NDI.",
            )),
            |ui| {
                // Da direita para a esquerda.
                if theme::button(
                    ui,
                    tr("Escolher…"),
                    BtnOpts::new(Btn::Secondary).small().icon(Icon::Folder),
                )
                .clicked()
                {
                    if let Some(file) = rfd::FileDialog::new().pick_file() {
                        let p = file.to_string_lossy().to_string();
                        app.settings.ndi.runtime_path = Some(p.clone());
                        persist_ndi(app, json!({ "runtimePath": p }));
                    }
                }
                let width = (ui.available_width() - 12.0).max(60.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(
                        app.settings
                            .ndi
                            .runtime_path
                            .get_or_insert_with(String::new),
                    )
                    .id_salt("ndi_runtime_path")
                    .desired_width(width),
                );
                if resp.lost_focus() {
                    let path = app
                        .settings
                        .ndi
                        .runtime_path
                        .clone()
                        .filter(|p| !p.trim().is_empty());
                    persist_ndi(app, json!({ "runtimePath": path }));
                }
            },
        );
    });
}

/// Nome com que uma saída aparece na rede. Devolve `true` ao terminar de digitar.
fn output_name_row(
    g: &mut theme::ListGroup,
    ui: &mut Ui,
    salt: &'static str,
    name: &mut String,
) -> bool {
    let mut done = false;
    g.row(ui, tr("Nome da saída"), None, |ui| {
        done = ui
            .add(
                egui::TextEdit::singleline(name)
                    .id_salt(salt)
                    .desired_width(228.0),
            )
            .lost_focus();
    });
    done
}

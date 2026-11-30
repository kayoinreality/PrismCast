//! Menus e diálogos de **Perfil** e **Coleção de cenas** (barra superior e paleta de comandos).
//!
//! Trocar perfil ou coleção passa pelo motor (`profiles_switch` / `collections_switch`), que
//! reconfigura o estúdio e devolve as configurações novas; esta tela só atualiza o estado.

use super::*;
use crate::native_ui::errors;

/// Qual biblioteca o menu ou diálogo manipula.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryTarget {
    Profile,
    Collection,
}

/// Como o diálogo de nome será concluído.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameMode {
    New,
    Duplicate,
    Rename,
}

#[derive(Debug)]
struct NameDialog {
    target: LibraryTarget,
    mode: NameMode,
    text: String,
}

#[derive(Debug)]
struct PendingDelete {
    target: LibraryTarget,
    id: String,
    name: String,
}

/// Estado dos diálogos de perfil e coleção (vive em `PrismCastNativeApp`).
#[derive(Debug, Default)]
pub struct ProfilesUi {
    name_dialog: Option<NameDialog>,
    pending_delete: Option<PendingDelete>,
    /// Janela de troca aberta pela paleta de comandos (Ctrl+K).
    pub switcher: Option<LibraryTarget>,
}

/// Menu da barra superior: lista com o ativo marcado e as ações de gerenciamento.
pub(crate) fn show_library_menu(app: &mut PrismCastNativeApp, ui: &mut Ui, target: LibraryTarget) {
    let ov = app.engine.store.profiles_overview();
    let (entries, active_id) = match target {
        LibraryTarget::Profile => (ov.profiles, ov.active_profile_id),
        LibraryTarget::Collection => (ov.collections, ov.active_collection_id),
    };
    ui.set_min_width(240.0);

    for entry in &entries {
        let is_active = entry.id == active_id;
        if ui.radio(is_active, entry.name.as_str()).clicked() && !is_active {
            switch_library(app, target, &entry.id, &entry.name);
            ui.close();
        }
    }
    ui.separator();

    if ui.button(tr("Novo…")).clicked() {
        open_name_dialog(app, target, NameMode::New, String::new());
        ui.close();
    }
    if ui.button(tr("Duplicar…")).clicked() {
        open_name_dialog(app, target, NameMode::Duplicate, String::new());
        ui.close();
    }
    if ui.button(tr("Renomear…")).clicked() {
        let current = entries
            .iter()
            .find(|e| e.id == active_id)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        open_name_dialog(app, target, NameMode::Rename, current);
        ui.close();
    }

    let removable: Vec<_> = entries.iter().filter(|e| e.id != active_id).collect();
    ui.add_enabled_ui(!removable.is_empty(), |ui| {
        ui.menu_button(tr("Remover"), |ui| {
            for entry in &removable {
                if ui.button(entry.name.as_str()).clicked() {
                    app.profiles_ui.pending_delete = Some(PendingDelete {
                        target,
                        id: entry.id.clone(),
                        name: entry.name.clone(),
                    });
                    ui.close();
                }
            }
        });
    });
    ui.separator();

    if ui.button(tr("Exportar…")).clicked() {
        let name = entries
            .iter()
            .find(|e| e.id == active_id)
            .map(|e| e.name.clone())
            .unwrap_or_default();
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PrismCast", &["json"])
            .set_file_name(format!("{name}.json"))
            .save_file()
        {
            let method = match target {
                LibraryTarget::Profile => "profiles_export",
                LibraryTarget::Collection => "collections_export",
            };
            run_library(
                app,
                method,
                json!({ "id": active_id, "path": path.to_string_lossy() }),
                Some(tr("Exportado").to_string()),
            );
        }
        ui.close();
    }
    if ui.button(tr("Importar…")).clicked() {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter("PrismCast", &["json"])
            .pick_file()
        {
            let method = match target {
                LibraryTarget::Profile => "profiles_import",
                LibraryTarget::Collection => "collections_import",
            };
            run_library(
                app,
                method,
                json!({ "path": path.to_string_lossy() }),
                Some(tr("Importado (troque para usar)").to_string()),
            );
        }
        ui.close();
    }
}

/// Diálogos de nome, remoção e a janela de troca aberta pela paleta. Chamado todo quadro.
pub(crate) fn show_profile_windows(app: &mut PrismCastNativeApp, ctx: &Context) {
    show_name_dialog(app, ctx);
    show_delete_dialog(app, ctx);
    show_switcher_window(app, ctx);
}

fn open_name_dialog(
    app: &mut PrismCastNativeApp,
    target: LibraryTarget,
    mode: NameMode,
    text: String,
) {
    app.profiles_ui.name_dialog = Some(NameDialog { target, mode, text });
}

fn show_name_dialog(app: &mut PrismCastNativeApp, ctx: &Context) {
    let Some(mut dialog) = app.profiles_ui.name_dialog.take() else {
        return;
    };
    let noun = match dialog.target {
        LibraryTarget::Profile => tr("perfil"),
        LibraryTarget::Collection => tr("coleção de cenas"),
    };
    let title = match (dialog.mode, dialog.target) {
        (NameMode::New, LibraryTarget::Profile) => tr("Novo perfil").to_string(),
        (NameMode::New, LibraryTarget::Collection) => tr("Nova coleção de cenas").to_string(),
        (NameMode::Duplicate, LibraryTarget::Profile) => tr("Duplicar perfil").to_string(),
        (NameMode::Duplicate, LibraryTarget::Collection) => {
            tr("Duplicar coleção de cenas").to_string()
        }
        (NameMode::Rename, _) => format!("{} {noun}", tr("Renomear")),
    };
    let hint = match dialog.mode {
        NameMode::New => tr("Nome do novo item (começa vazio)."),
        NameMode::Duplicate => tr("Nome da cópia do item ativo."),
        NameMode::Rename => tr("Novo nome do item ativo."),
    };

    let mut open = true;
    let mut submit = false;
    let mut cancel = false;
    theme::glass_modal_scrim(ctx, "profile_name");
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .frame(theme::glass_modal_frame())
        .open(&mut open)
        .show(ctx, |ui| {
            theme::glass_window_bg(ui);
            ui.label(hint);
            ui.add_space(6.0);
            let edit = ui.add(
                egui::TextEdit::singleline(&mut dialog.text)
                    .hint_text(tr("Nome"))
                    .desired_width(280.0),
            );
            if !edit.has_focus() && !edit.lost_focus() {
                edit.request_focus();
            }
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = if dialog.mode == NameMode::Rename {
                    tr("Salvar")
                } else {
                    tr("Criar")
                };
                let can_submit = !dialog.text.trim().is_empty();
                if ui
                    .add_enabled(can_submit, egui::Button::new(label))
                    .clicked()
                    || (enter && can_submit)
                {
                    submit = true;
                }
                if ui.button(tr("Cancelar")).clicked() {
                    cancel = true;
                }
            });
        });

    if submit {
        let name = dialog.text.trim().to_string();
        match (dialog.mode, dialog.target) {
            (NameMode::Rename, target) => {
                let method = match target {
                    LibraryTarget::Profile => "profiles_rename",
                    LibraryTarget::Collection => "collections_rename",
                };
                let id = active_id(app, target);
                run_library(app, method, json!({ "id": id, "name": name }), None);
            }
            (mode, target) => {
                let method = match target {
                    LibraryTarget::Profile => "profiles_create",
                    LibraryTarget::Collection => "collections_create",
                };
                run_library(
                    app,
                    method,
                    json!({ "name": name, "duplicate": mode == NameMode::Duplicate }),
                    Some(tr("Criado").to_string()),
                );
            }
        }
        return;
    }
    if open && !cancel {
        app.profiles_ui.name_dialog = Some(dialog);
    }
}

fn show_delete_dialog(app: &mut PrismCastNativeApp, ctx: &Context) {
    let Some(pending) = app.profiles_ui.pending_delete.take() else {
        return;
    };
    let kind = match pending.target {
        LibraryTarget::Profile => tr("Remover perfil?"),
        LibraryTarget::Collection => tr("Remover coleção de cenas?"),
    };
    let mut open = true;
    let mut confirm = false;
    let mut cancel = false;
    theme::glass_modal_scrim(ctx, "profile_delete");
    egui::Window::new(kind)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .frame(theme::glass_modal_frame())
        .open(&mut open)
        .show(ctx, |ui| {
            theme::glass_window_bg(ui);
            ui.label(format!(
                "{} \u{201c}{}\u{201d} {}",
                tr("Remover"),
                pending.name,
                tr("não pode ser desfeito.")
            ));
            ui.label(tr(
                "As chaves de transmissão guardadas nele também serão apagadas.",
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button(tr("Remover")).clicked() {
                    confirm = true;
                }
                if ui.button(tr("Cancelar")).clicked() {
                    cancel = true;
                }
            });
        });

    if confirm {
        let method = match pending.target {
            LibraryTarget::Profile => "profiles_delete",
            LibraryTarget::Collection => "collections_delete",
        };
        run_library(
            app,
            method,
            json!({ "id": pending.id }),
            Some(tr("Removido").to_string()),
        );
        return;
    }
    if open && !cancel {
        app.profiles_ui.pending_delete = Some(pending);
    }
}

/// Janela de troca aberta pela paleta de comandos (lista com o ativo marcado).
fn show_switcher_window(app: &mut PrismCastNativeApp, ctx: &Context) {
    let Some(target) = app.profiles_ui.switcher else {
        return;
    };
    let ov = app.engine.store.profiles_overview();
    let (entries, active_id) = match target {
        LibraryTarget::Profile => (ov.profiles, ov.active_profile_id),
        LibraryTarget::Collection => (ov.collections, ov.active_collection_id),
    };
    let title = match target {
        LibraryTarget::Profile => tr("Trocar perfil"),
        LibraryTarget::Collection => tr("Trocar coleção de cenas"),
    };
    let mut open = true;
    let mut chosen: Option<(String, String)> = None;
    theme::glass_modal_scrim(ctx, "profile_switch");
    egui::Window::new(title)
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .frame(theme::glass_modal_frame())
        .open(&mut open)
        .show(ctx, |ui| {
            theme::glass_window_bg(ui);
            ui.set_min_width(260.0);
            for entry in &entries {
                if ui
                    .radio(entry.id == active_id, entry.name.as_str())
                    .clicked()
                {
                    chosen = Some((entry.id.clone(), entry.name.clone()));
                }
            }
        });
    if let Some((id, name)) = chosen {
        app.profiles_ui.switcher = None;
        if id != active_id {
            switch_library(app, target, &id, &name);
        }
    } else if !open {
        app.profiles_ui.switcher = None;
    }
}

/// Troca o perfil ou a coleção ativa. Trocar de coleção limpa a pilha de desfazer e a
/// seleção, porque ambas se referem às cenas anteriores.
fn switch_library(app: &mut PrismCastNativeApp, target: LibraryTarget, id: &str, name: &str) {
    let (method, message) = match target {
        LibraryTarget::Profile => ("profiles_switch", format!("{}: {name}", tr("Perfil ativo"))),
        LibraryTarget::Collection => {
            app.undo_history.clear();
            app.selected_item_id = None;
            app.selection_ids.clear();
            (
                "collections_switch",
                format!("{}: {name}", tr("Coleção de cenas ativa")),
            )
        }
    };
    run_library(app, method, json!({ "id": id }), Some(message));
}

fn active_id(app: &PrismCastNativeApp, target: LibraryTarget) -> String {
    let ov = app.engine.store.profiles_overview();
    match target {
        LibraryTarget::Profile => ov.active_profile_id,
        LibraryTarget::Collection => ov.active_collection_id,
    }
}

/// Executa um comando de biblioteca em segundo plano. Em sucesso, reenvia as configurações
/// à interface (a troca pode ter mudado cenas, destinos e perfil de saída) e mostra o aviso
/// de sucesso ou o aviso devolvido pelo motor. Falha vira um toast de erro traduzido.
fn run_library(
    app: &PrismCastNativeApp,
    method: &'static str,
    params: Value,
    success: Option<String>,
) {
    let engine = app.engine.clone();
    let tx = app.bg_tx.clone();
    app.rt.spawn(async move {
        let res = engine.handle_command(method, params).await;
        if let Some(err) = errors::check_response(&res) {
            let _ = tx.send(BgUiMsg::Error(err));
            return;
        }
        let _ = tx.send(BgUiMsg::SettingsRefreshed(engine.store.snapshot()));
        if let Some(warning) = res.get("warning").and_then(Value::as_str) {
            let _ = tx.send(BgUiMsg::Toast {
                message: warning.to_string(),
                is_error: false,
            });
        } else if let Some(message) = success {
            let _ = tx.send(BgUiMsg::Toast {
                message,
                is_error: false,
            });
        }
    });
}

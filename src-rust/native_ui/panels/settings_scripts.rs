//! Cartão "SCRIPTS" em Ajustes: scripts de automação em Rhai (Fase 5).
//!
//! Lista os scripts registrados (estado ativo/erro, ativar/desativar, recarregar, remover),
//! adiciona um arquivo `.rhai` existente ou cria um a partir de um exemplo documentado, e
//! mostra o log recente do script selecionado. O estado vem direto da thread de scripts
//! (`engine.scripts_status`); as mudanças passam pelos comandos `scripts.*` do motor.

use super::*;
use crate::scripts::EXAMPLES;

/// Seleção do cartão (qual script está com o log aberto) guardada na memória do egui.
#[derive(Clone, Default)]
struct ScriptsCardState {
    selected: Option<String>,
    example: usize,
}

/// Id fixo do estado do cartão (precisa ser o mesmo entre quadros).
#[allow(deprecated)]
fn card_state_id() -> egui::Id {
    egui::Id::new("settings_scripts_state")
}

pub(crate) fn show_scripts_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let prism = ui.ctx().prism_theme();
    let color = prism.palette.text_secondary;
    let mut state: ScriptsCardState = ui
        .data_mut(|d| d.get_temp(card_state_id()))
        .unwrap_or_default();
    let statuses = app.engine.scripts_status();

    GlassCard::new()
        .elevation(GlassElevation::Elevated)
        .padding(Margin::same(16))
        .fill_width(true)
        .show(ui, |ui| {
            theme::section_heading(ui, tr("SCRIPTS"), &prism);
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr(
                    "Automações em Rhai: trocam cenas, mutam canais e atualizam textos quando a live ou a gravação muda. Os scripts rodam isolados e são desativados se travarem.",
                ))
                .size(11.5)
                .color(color),
            );
            ui.add_space(10.0);

            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(GlassButton::accent(tr("Adicionar script…")).pill(true))
                    .clicked()
                {
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter(tr("Scripts Rhai"), &["rhai"])
                        .pick_file()
                    {
                        app.run_command(
                            "scripts.add",
                            json!({ "path": path.to_string_lossy() }),
                            Some(tr("Script adicionado").to_string()),
                        );
                    }
                }
                if ui
                    .add(GlassButton::secondary(tr("Atualizar")).pill(true))
                    .clicked()
                {
                    app.run_command("scripts.list", json!({}), None);
                }
            });

            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let names: Vec<&str> = EXAMPLES.iter().map(|(name, _)| *name).collect();
                theme::GlassCombo::from_id_salt("scripts_example")
                    .selected_text(names[state.example.min(names.len() - 1)])
                    .show_ui(ui, |ui| {
                        for (i, name) in names.iter().enumerate() {
                            ui.selectable_value(&mut state.example, i, *name);
                        }
                    });
                if ui
                    .add(GlassButton::secondary(tr("Novo script a partir de exemplo")).pill(true))
                    .clicked()
                {
                    let (name, source) = EXAMPLES[state.example.min(EXAMPLES.len() - 1)];
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_file_name(name)
                        .add_filter(tr("Scripts Rhai"), &["rhai"])
                        .save_file()
                    {
                        match std::fs::write(&dest, source) {
                            Ok(()) => app.run_command(
                                "scripts.add",
                                json!({ "path": dest.to_string_lossy() }),
                                Some(tr("Exemplo criado e adicionado").to_string()),
                            ),
                            Err(e) => app.notify(
                                format!("{}: {e}", tr("Não foi possível gravar o exemplo")),
                                true,
                            ),
                        }
                    }
                }
            });

            ui.add_space(12.0);
            if statuses.is_empty() {
                ui.label(
                    RichText::new(tr("Nenhum script adicionado."))
                        .size(12.0)
                        .color(color),
                );
            }

            for status in &statuses {
                ui.separator();
                ui.horizontal(|ui| {
                    let mut enabled = status.enabled;
                    let toggled = ui
                        .add(GlassToggle::new(&mut enabled))
                        .changed();
                    ui.vertical(|ui| {
                        let label = if status.state == "error" {
                            tr("erro")
                        } else if status.state == "disabled" {
                            tr("desativado")
                        } else {
                            tr("ativo")
                        };
                        let selected = state.selected.as_deref() == Some(status.id.as_str());
                        if ui
                            .selectable_label(
                                selected,
                                RichText::new(format!("{}  ·  {label}", status.name)).size(12.5).semibold(),
                            )
                            .clicked()
                        {
                            state.selected = (!selected).then(|| status.id.clone());
                            app.run_command("scripts.log", json!({ "id": status.id }), None);
                        }
                        if let Some(err) = &status.error {
                            ui.label(RichText::new(err).size(11.5).color(prism.palette.danger));
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(GlassButton::secondary(tr("Remover")).pill(true))
                            .clicked()
                        {
                            app.run_command("scripts.remove", json!({ "id": status.id }), None);
                        }
                        if ui
                            .add(GlassButton::secondary(tr("Recarregar")).pill(true))
                            .clicked()
                        {
                            app.run_command("scripts.reload", json!({ "id": status.id }), None);
                        }
                    });
                    if toggled {
                        let method = if enabled {
                            "scripts.enable"
                        } else {
                            "scripts.disable"
                        };
                        app.run_command(method, json!({ "id": status.id }), None);
                    }
                });
            }

            if let Some(selected) = state.selected.clone() {
                ui.add_space(10.0);
                ui.label(RichText::new(tr("Log do script")).size(12.5).semibold().color(color));
                let lines = app.engine.scripts_log(&selected);
                egui::ScrollArea::vertical()
                    .max_height(180.0)
                    .id_salt("scripts_log")
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        if lines.is_empty() {
                            ui.label(RichText::new(tr("Sem mensagens ainda.")).size(11.5).color(color));
                        }
                        for line in &lines {
                            ui.label(RichText::new(line).monospace().size(11.5));
                        }
                    });
            }
        });

    ui.data_mut(|d| d.insert_temp(card_state_id(), state));
}

//! Ajustes › ATALHOS: editor de atalhos para qualquer ação (paridade com o OBS).
//!
//! As ações são geradas a partir das cenas, fontes e canais atuais. Cada linha tem um campo
//! "pressione as teclas" (Esc cancela, Backspace limpa), um escopo (Global ou só com a janela
//! focada) e avisos de conflito. As mudanças são gravadas com `persist_settings` no trecho
//! `hotkeys`; o listener recebe a nova lista pelo `settings:changed`.

use super::*;
use crate::hotkeys::{detect_conflicts, global_hotkeys_supported, parse_accelerator};
use crate::native_ui::i18n::{pick, tr};
use crate::native_ui::palette;
use crate::protocol::{HotkeyBinding, HotkeyScope, HotkeyTarget};
use egui::{Event, Key, Modifiers};
use serde_json::json;
use uuid::Uuid;

/// Estado de edição da tela (não é persistido).
#[derive(Debug, Default)]
pub struct HotkeyEditorState {
    pub search: String,
    /// Ação cujo atalho está sendo gravado.
    pub capturing: Option<HotkeyTarget>,
    pub capture_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Stream,
    Recording,
    Scenes,
    Sources,
    Audio,
    Other,
}

const CATEGORY_ORDER: [Category; 6] = [
    Category::Stream,
    Category::Recording,
    Category::Scenes,
    Category::Sources,
    Category::Audio,
    Category::Other,
];

fn category_label(category: Category) -> &'static str {
    match category {
        Category::Stream => tr("Transmissão"),
        Category::Recording => tr("Gravação"),
        Category::Scenes => tr("Cenas"),
        Category::Sources => tr("Fontes"),
        Category::Audio => tr("Áudio"),
        Category::Other => tr("Outros"),
    }
}

/// Uma linha do editor: uma ação que pode receber um atalho.
struct ActionRow {
    category: Category,
    label: String,
    target: HotkeyTarget,
}

/// Ações disponíveis agora, geradas a partir das cenas, fontes e canais.
fn action_rows(app: &PrismCastNativeApp) -> Vec<ActionRow> {
    let mut rows = Vec::new();
    let mut push = |category: Category, label: String, target: HotkeyTarget| {
        rows.push(ActionRow {
            category,
            label,
            target,
        });
    };
    push(
        Category::Stream,
        tr("Iniciar transmissão").into(),
        HotkeyTarget::StartStream,
    );
    push(
        Category::Stream,
        tr("Encerrar transmissão").into(),
        HotkeyTarget::StopStream,
    );
    push(
        Category::Stream,
        tr("Alternar transmissão").into(),
        HotkeyTarget::ToggleStream,
    );
    push(
        Category::Recording,
        tr("Iniciar gravação").into(),
        HotkeyTarget::StartRecording,
    );
    push(
        Category::Recording,
        tr("Parar gravação").into(),
        HotkeyTarget::StopRecording,
    );
    push(
        Category::Recording,
        tr("Alternar gravação").into(),
        HotkeyTarget::ToggleRecording,
    );
    push(
        Category::Recording,
        tr("Pausar ou retomar gravação").into(),
        HotkeyTarget::TogglePauseRecording,
    );
    push(
        Category::Recording,
        tr("Salvar replay").into(),
        HotkeyTarget::SaveReplay,
    );
    push(
        Category::Recording,
        tr("Capturar tela (PNG)").into(),
        HotkeyTarget::Screenshot,
    );

    for scene in &app.settings.scenes.scenes {
        push(
            Category::Scenes,
            pick(
                format!("Trocar para cena: {}", scene.name),
                format!("Switch to scene: {}", scene.name),
            ),
            HotkeyTarget::SwitchScene {
                scene_id: scene.id.clone(),
            },
        );
        push(
            Category::Scenes,
            pick(
                format!("Prévia da cena: {}", scene.name),
                format!("Preview scene: {}", scene.name),
            ),
            HotkeyTarget::SetPreviewScene {
                scene_id: scene.id.clone(),
            },
        );
    }
    push(
        Category::Scenes,
        tr("Transição (prévia para programa)").into(),
        HotkeyTarget::Transition,
    );
    push(
        Category::Scenes,
        tr("Alternar Modo Estúdio").into(),
        HotkeyTarget::ToggleStudioMode,
    );

    push(
        Category::Sources,
        tr("Câmera do estúdio").into(),
        HotkeyTarget::ToggleCamera,
    );
    for scene in &app.settings.scenes.scenes {
        for item in &scene.items {
            let base = format!("{} ({})", item.name, scene.name);
            push(
                Category::Sources,
                pick(
                    format!("Alternar fonte: {base}"),
                    format!("Toggle source: {base}"),
                ),
                HotkeyTarget::ToggleSourceVisibility {
                    scene_id: scene.id.clone(),
                    item_id: item.id.clone(),
                },
            );
            push(
                Category::Sources,
                pick(
                    format!("Mostrar fonte: {base}"),
                    format!("Show source: {base}"),
                ),
                HotkeyTarget::ShowSource {
                    scene_id: scene.id.clone(),
                    item_id: item.id.clone(),
                },
            );
            push(
                Category::Sources,
                pick(
                    format!("Ocultar fonte: {base}"),
                    format!("Hide source: {base}"),
                ),
                HotkeyTarget::HideSource {
                    scene_id: scene.id.clone(),
                    item_id: item.id.clone(),
                },
            );
        }
    }

    for channel in &app.settings.audio_mixer.channels {
        let name = channel.name.clone();
        let id = channel.id.clone();
        push(
            Category::Audio,
            pick(
                format!("Alternar mudo: {name}"),
                format!("Toggle mute: {name}"),
            ),
            HotkeyTarget::ToggleMuteChannel {
                channel_id: id.clone(),
            },
        );
        push(
            Category::Audio,
            pick(format!("Silenciar: {name}"), format!("Mute: {name}")),
            HotkeyTarget::MuteChannel {
                channel_id: id.clone(),
            },
        );
        push(
            Category::Audio,
            pick(format!("Ativar som: {name}"), format!("Unmute: {name}")),
            HotkeyTarget::UnmuteChannel {
                channel_id: id.clone(),
            },
        );
        push(
            Category::Audio,
            pick(
                format!("Pressionar para falar: {name}"),
                format!("Push to talk: {name}"),
            ),
            HotkeyTarget::PushToTalk {
                channel_id: id.clone(),
            },
        );
        push(
            Category::Audio,
            pick(
                format!("Pressionar para silenciar: {name}"),
                format!("Push to mute: {name}"),
            ),
            HotkeyTarget::PushToMute { channel_id: id },
        );
    }

    push(
        Category::Other,
        tr("Escudo de privacidade").into(),
        HotkeyTarget::TogglePrivacyShield,
    );
    push(
        Category::Other,
        tr("Prévia vertical").into(),
        HotkeyTarget::ToggleVerticalPreview,
    );
    push(
        Category::Other,
        tr("Câmera virtual").into(),
        HotkeyTarget::ToggleVirtualCamera,
    );
    rows
}

/// Índice da primeira entrada configurada para a ação.
fn binding_index(bindings: &[HotkeyBinding], target: &HotkeyTarget) -> Option<usize> {
    bindings.iter().position(|b| &b.action == target)
}

/// Mostra o acelerador no formato da plataforma (`Ctrl+Shift+M` ou `Cmd+Shift+M` no macOS).
fn display_accelerator(raw: &str) -> String {
    let mac_label = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    raw.replace("CommandOrControl", mac_label)
}

/// Monta o acelerador canônico a partir das teclas pressionadas. Exige um modificador.
fn accelerator_from_event(key_token: &str, modifiers: Modifiers) -> Result<String, String> {
    let mut parts: Vec<&str> = Vec::new();
    if modifiers.command {
        parts.push("CommandOrControl");
    } else if modifiers.mac_cmd {
        parts.push("Super");
    }
    if modifiers.alt {
        parts.push("Alt");
    }
    if modifiers.shift {
        parts.push("Shift");
    }
    if parts.is_empty() {
        return Err(tr("Use um modificador (Ctrl, Alt ou Shift).").to_string());
    }
    let candidate = format!("{}+{key_token}", parts.join("+"));
    parse_accelerator(&candidate).map(|p| p.canonical)
}

/// Grava (ou remove, com `None`) o atalho da ação. Mantém o escopo de um atalho existente.
fn set_accelerator(
    app: &mut PrismCastNativeApp,
    target: &HotkeyTarget,
    accelerator: Option<String>,
) {
    let custom = &mut app.settings.hotkeys.custom;
    match (binding_index(custom, target), accelerator) {
        (Some(idx), Some(acc)) => custom[idx].accelerator = acc,
        (Some(idx), None) => {
            custom.remove(idx);
        }
        (None, Some(acc)) => custom.push(HotkeyBinding {
            id: Uuid::new_v4().to_string(),
            action: target.clone(),
            accelerator: acc,
            scope: HotkeyScope::Global,
        }),
        (None, None) => {}
    }
}

/// Lê as teclas do gravador: Esc cancela, Backspace limpa, e o resto vira acelerador.
/// Devolve `true` quando a configuração mudou.
fn capture_keys(app: &mut PrismCastNativeApp, ctx: &Context) -> bool {
    let Some(target) = app.hotkey_ui.capturing.clone() else {
        return false;
    };
    let Some((key, modifiers)) = ctx.input_mut(|i| {
        let mut found = None;
        i.events.retain(|ev| match ev {
            Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } => {
                if found.is_none() {
                    found = Some((*key, *modifiers));
                }
                false
            }
            _ => true,
        });
        found
    }) else {
        return false;
    };

    if key == Key::Escape && !modifiers.any() {
        app.hotkey_ui.capturing = None;
        app.hotkey_ui.capture_error = None;
        return false;
    }
    if key == Key::Backspace && !modifiers.any() {
        app.hotkey_ui.capturing = None;
        app.hotkey_ui.capture_error = None;
        set_accelerator(app, &target, None);
        return true;
    }
    let Some(token) = key_token(key) else {
        app.hotkey_ui.capture_error = Some(tr("Tecla não suportada neste atalho.").to_string());
        return false;
    };
    match accelerator_from_event(token, modifiers) {
        Ok(acc) => {
            app.hotkey_ui.capturing = None;
            app.hotkey_ui.capture_error = None;
            set_accelerator(app, &target, Some(acc));
            true
        }
        Err(msg) => {
            app.hotkey_ui.capture_error = Some(msg);
            false
        }
    }
}

/// Token de acelerador (ex.: `M`, `1`, `F9`, `Up`) de uma tecla do egui.
pub(crate) fn key_token(key: Key) -> Option<&'static str> {
    const TOKENS: &[&str] = &[
        "A",
        "B",
        "C",
        "D",
        "E",
        "F",
        "G",
        "H",
        "I",
        "J",
        "K",
        "L",
        "M",
        "N",
        "O",
        "P",
        "Q",
        "R",
        "S",
        "T",
        "U",
        "V",
        "W",
        "X",
        "Y",
        "Z",
        "0",
        "1",
        "2",
        "3",
        "4",
        "5",
        "6",
        "7",
        "8",
        "9",
        "F1",
        "F2",
        "F3",
        "F4",
        "F5",
        "F6",
        "F7",
        "F8",
        "F9",
        "F10",
        "F11",
        "F12",
        "Space",
        "Return",
        "Tab",
        "Backspace",
        "Delete",
        "Insert",
        "Home",
        "End",
        "PageUp",
        "PageDown",
        "Up",
        "Down",
        "Left",
        "Right",
        "Comma",
        "Period",
        "Slash",
        "Minus",
        "Equal",
        "BracketLeft",
        "BracketRight",
        "Backslash",
        "Semicolon",
        "Quote",
        "Backquote",
    ];
    TOKENS
        .iter()
        .copied()
        .find(|t| token_to_key(t) == Some(key))
}

/// Tecla do egui para um token de acelerador (inverso de [`key_token`]).
pub(crate) fn token_to_key(token: &str) -> Option<Key> {
    let key = match token {
        "A" => Key::A,
        "B" => Key::B,
        "C" => Key::C,
        "D" => Key::D,
        "E" => Key::E,
        "F" => Key::F,
        "G" => Key::G,
        "H" => Key::H,
        "I" => Key::I,
        "J" => Key::J,
        "K" => Key::K,
        "L" => Key::L,
        "M" => Key::M,
        "N" => Key::N,
        "O" => Key::O,
        "P" => Key::P,
        "Q" => Key::Q,
        "R" => Key::R,
        "S" => Key::S,
        "T" => Key::T,
        "U" => Key::U,
        "V" => Key::V,
        "W" => Key::W,
        "X" => Key::X,
        "Y" => Key::Y,
        "Z" => Key::Z,
        "0" => Key::Num0,
        "1" => Key::Num1,
        "2" => Key::Num2,
        "3" => Key::Num3,
        "4" => Key::Num4,
        "5" => Key::Num5,
        "6" => Key::Num6,
        "7" => Key::Num7,
        "8" => Key::Num8,
        "9" => Key::Num9,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        "Space" => Key::Space,
        "Return" => Key::Enter,
        "Tab" => Key::Tab,
        "Backspace" => Key::Backspace,
        "Delete" => Key::Delete,
        "Insert" => Key::Insert,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "Up" => Key::ArrowUp,
        "Down" => Key::ArrowDown,
        "Left" => Key::ArrowLeft,
        "Right" => Key::ArrowRight,
        "Comma" => Key::Comma,
        "Period" => Key::Period,
        "Slash" => Key::Slash,
        "Minus" => Key::Minus,
        "Equal" => Key::Equals,
        "BracketLeft" => Key::OpenBracket,
        "BracketRight" => Key::CloseBracket,
        "Backslash" => Key::Backslash,
        "Semicolon" => Key::Semicolon,
        "Quote" => Key::Quote,
        "Backquote" => Key::Backtick,
        _ => return None,
    };
    Some(key)
}

fn hint(ui: &mut Ui, color: egui::Color32, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(color));
}

/// Pílula de atalho: teclas como kbd (ou "Sem atalho" em `fg_4`); durante a captura, pílula
/// com borda `fg`, ponto vermelho pulsando e "Pressione as teclas…". Clicar alterna a captura.
fn key_pill(ui: &mut Ui, accelerator: &str, capturing: bool) -> egui::Response {
    let p = pal(ui);
    let inner = ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        if capturing {
            Frame::NONE
                .stroke(Stroke::new(1.0, p.fg))
                .corner_radius(CornerRadius::same(7))
                .inner_margin(Margin::symmetric(10, 0))
                .show(ui, |ui| {
                    ui.set_height(26.0);
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        theme::status_dot(ui, theme::SPEC_RED, true);
                        ui.label(theme::text(
                            ui,
                            tr("Pressione as teclas…"),
                            12.0,
                            FontWeight::Regular,
                            p.fg,
                        ));
                    });
                });
        } else if accelerator.trim().is_empty() {
            ui.label(theme::text(
                ui,
                tr("Sem atalho"),
                12.0,
                FontWeight::Regular,
                p.fg_4,
            ));
        } else {
            for key in display_accelerator(accelerator).split('+').rev() {
                theme::kbd(ui, key.trim());
            }
        }
    });
    ui.interact(
        inner.response.rect,
        inner.response.id.with("keys"),
        Sense::click(),
    )
}

pub(crate) fn show_hotkeys_settings(app: &mut PrismCastNativeApp, ui: &mut Ui) {
    let p = pal(ui);
    let ctx = ui.ctx().clone();
    let mut changed = capture_keys(app, &ctx);

    hint(
        ui,
        p.fg_3,
        tr("Teclas para transmitir, gravar, trocar cenas, mostrar fontes e controlar o áudio."),
    );
    if !global_hotkeys_supported() {
        hint(
            ui,
            p.fg_3,
            tr("Este sistema não permite atalhos globais (Wayland): os atalhos funcionam só com a janela do PrismCast em foco."),
        );
    }
    ui.add_space(10.0);
    theme::search_field(ui, &mut app.hotkey_ui.search, tr("Buscar ação"));
    ui.add_space(10.0);

    if let Some(msg) = app.hotkey_ui.capture_error.clone() {
        ui.label(theme::text(
            ui,
            msg,
            11.5,
            FontWeight::Regular,
            theme::SPEC_RED,
        ));
        ui.add_space(6.0);
    }

    // Conflitos: o mesmo acelerador em mais de uma ação.
    let rows = action_rows(app);
    for conflict in detect_conflicts(&app.settings.hotkeys) {
        let names: Vec<String> = conflict
            .ids
            .iter()
            .filter_map(|id| {
                let binding = app
                    .settings
                    .hotkeys
                    .entries()
                    .into_iter()
                    .find(|b| &b.id == id)?;
                rows.iter()
                    .find(|r| r.target == binding.action)
                    .map(|r| r.label.clone())
            })
            .collect();
        ui.label(theme::text(
            ui,
            format!(
                "{} {}: {}",
                tr("Conflito:"),
                display_accelerator(&conflict.accelerator),
                names.join(" · ")
            ),
            11.5,
            FontWeight::Regular,
            theme::SPEC_RED,
        ));
        ui.add_space(4.0);
    }

    let search = palette::normalize(app.hotkey_ui.search.trim());
    for category in CATEGORY_ORDER {
        let matching: Vec<&ActionRow> = rows
            .iter()
            .filter(|r| r.category == category)
            .filter(|r| search.is_empty() || palette::normalize(&r.label).contains(&search))
            .collect();
        if matching.is_empty() {
            continue;
        }
        theme::list_group(ui, Some(category_label(category)), |g, ui| {
            for row in matching {
                let idx = binding_index(&app.settings.hotkeys.custom, &row.target);
                let accelerator = idx
                    .map(|i| app.settings.hotkeys.custom[i].accelerator.clone())
                    .unwrap_or_default();
                let capturing = app.hotkey_ui.capturing.as_ref() == Some(&row.target);
                g.row(ui, &row.label, None, |ui| {
                    // Da direita para a esquerda: "×", escopo e a pílula com as teclas.
                    if let Some(i) = idx {
                        if theme::icon_button(ui, Icon::Close, tr("Remover atalho")).clicked() {
                            set_accelerator(app, &row.target, None);
                            changed = true;
                        }
                        let mut scope = app.settings.hotkeys.custom[i].scope;
                        theme::GlassCombo::from_id_salt(("hotkey-scope", i))
                            .selected_text(match scope {
                                HotkeyScope::Global => tr("Global"),
                                HotkeyScope::App => tr("Só no app"),
                            })
                            .width(110.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut scope, HotkeyScope::Global, tr("Global"));
                                ui.selectable_value(&mut scope, HotkeyScope::App, tr("Só no app"));
                            });
                        if scope != app.settings.hotkeys.custom[i].scope {
                            app.settings.hotkeys.custom[i].scope = scope;
                            changed = true;
                        }
                    }
                    if key_pill(ui, &accelerator, capturing).clicked() {
                        app.hotkey_ui.capturing = if capturing {
                            None
                        } else {
                            Some(row.target.clone())
                        };
                        app.hotkey_ui.capture_error = None;
                    }
                });
            }
        });
    }

    hint(
        ui,
        p.fg_3,
        tr("Pressionar para falar e para silenciar valem enquanto a tecla está segurada; ao soltar, o canal volta ao estado anterior após 200 ms."),
    );
    ui.add_space(10.0);
    if theme::button(
        ui,
        tr("Restaurar padrão"),
        BtnOpts::new(Btn::Secondary).small(),
    )
    .clicked()
    {
        app.settings.hotkeys.reset_to_defaults();
        app.hotkey_ui.capturing = None;
        app.hotkey_ui.capture_error = None;
        changed = true;
    }

    if changed {
        if let Ok(val) = serde_json::to_value(&app.settings.hotkeys) {
            app.persist_settings(json!({ "hotkeys": val }));
        }
    }
}

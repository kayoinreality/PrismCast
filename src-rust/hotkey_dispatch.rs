//! Execução dos atalhos de escopo `Global` dentro do engine.
//!
//! Antes, o disparo passava pela interface, que só roda `update` com a janela visível: minimizada
//! ou oculta, os atalhos não faziam nada. Agora o listener do SO e o OBS entregam `(id, pressionado)`
//! ao canal `hotkey_tx` do engine, e a ação roda aqui com o estado que o próprio engine mantém
//! (transmissão, gravador, câmera virtual, cenas, áudio). A decisão é [`plan_hotkey`], uma função
//! pura testada abaixo; a execução usa os mesmos comandos RPC que os botões da interface enviam.
//!
//! Atalhos de escopo `App` não passam por aqui: o engine só os repassa à interface por
//! `hotkey:triggered`, porque dependem do foco da janela. O mesmo vale para ações que só mexem no
//! estado de visualização (alternar a prévia vertical). Assim cada atalho executa exatamente uma vez.

use crate::hotkeys::effective_scope;
use crate::native_capture::NativePreviewHub;
use crate::protocol::{
    AppSettings, CanvasOrientation, HotkeyScope, HotkeyTarget, SceneItem, StudioScenesState,
};
use crate::rpc::AppEngine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// "Pressionar para falar" (e o inverso) volta ao estado anterior 200 ms depois de soltar a tecla.
const HOLD_RELEASE_DELAY: Duration = Duration::from_millis(200);

/// Estado do engine que as decisões leem. Vem sempre do engine, nunca dos campos da interface.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HotkeyEngineState {
    pub stream_active: bool,
    pub recording: bool,
    pub recording_paused: bool,
    pub vcam_active: bool,
}

/// Passo que o engine executa para um atalho.
#[derive(Debug, Clone, PartialEq)]
pub enum HotkeyStep {
    /// Comando RPC do engine (`handle_command`), com os parâmetros que a interface também envia.
    Command { method: &'static str, params: Value },
    /// Inicia a transmissão como o botão "Ao vivo": modo nativo antes do `multistream_start`.
    StartLive,
    /// Salva o frame do programa como PNG na pasta de gravação.
    Screenshot,
    /// Ação de visualização que só a interface executa: repassada por `hotkey:triggered`.
    ForwardToUi,
}

/// `true` quando a ação mexe só no estado de visualização da interface (não no do engine).
pub fn runs_in_ui(target: &HotkeyTarget) -> bool {
    matches!(target, HotkeyTarget::ToggleVerticalPreview)
}

/// Canal e sentido de "pressionar para falar" (`true`) ou "pressionar para silenciar" (`false`).
fn hold_channel(target: &HotkeyTarget) -> Option<(&str, bool)> {
    match target {
        HotkeyTarget::PushToTalk { channel_id } => Some((channel_id.as_str(), true)),
        HotkeyTarget::PushToMute { channel_id } => Some((channel_id.as_str(), false)),
        _ => None,
    }
}

fn command(method: &'static str, params: Value) -> HotkeyStep {
    HotkeyStep::Command { method, params }
}

/// Patch parcial de `settings_set` (deep-merge no engine, igual ao que a interface faz).
fn settings_patch(patch: Value) -> HotkeyStep {
    command("settings_set", json!({ "patch": patch }))
}

fn scenes_patch(scenes: Value) -> HotkeyStep {
    settings_patch(json!({ "scenes": scenes }))
}

fn orientation_name(orientation: CanvasOrientation) -> &'static str {
    match orientation {
        CanvasOrientation::Horizontal => "horizontal",
        CanvasOrientation::Vertical => "vertical",
    }
}

fn scene_exists(scenes: &StudioScenesState, scene_id: &str) -> bool {
    scenes.scenes.iter().any(|s| s.id == scene_id)
}

fn find_item<'a>(
    scenes: &'a StudioScenesState,
    scene_id: &str,
    item_id: &str,
) -> Option<&'a SceneItem> {
    scenes
        .scenes
        .iter()
        .find(|s| s.id == scene_id)?
        .items
        .iter()
        .find(|i| i.id == item_id)
}

/// Muda o mudo de um canal (`None` alterna). Sem passo quando o canal já está no estado pedido.
fn mute_step(settings: &AppSettings, channel_id: &str, muted: Option<bool>) -> Vec<HotkeyStep> {
    let Some(ch) = settings
        .audio_mixer
        .channels
        .iter()
        .find(|c| c.id == channel_id)
    else {
        return Vec::new();
    };
    let next = muted.unwrap_or(!ch.muted);
    if ch.muted == next {
        return Vec::new();
    }
    vec![command(
        "audio_set_channel_mute",
        json!({ "channelId": ch.id, "muted": next }),
    )]
}

/// Decide, a partir do alvo, do estado do engine e das configurações, os passos a executar.
///
/// Função pura: não toca em lock, relógio nem rede. Para "pressionar para falar" só o pressionar
/// gera passo; o soltar é agendado pelo executor (ver [`AppEngine::handle_hotkey_event`]).
pub fn plan_hotkey(
    target: &HotkeyTarget,
    pressed: bool,
    state: HotkeyEngineState,
    settings: &AppSettings,
) -> Vec<HotkeyStep> {
    if let Some((channel_id, talk)) = hold_channel(target) {
        return if pressed {
            mute_step(settings, channel_id, Some(!talk))
        } else {
            Vec::new()
        };
    }
    // Ações de disparo único só reagem ao pressionar.
    if !pressed {
        return Vec::new();
    }

    let scenes = &settings.scenes;
    let studio = &settings.studio;
    let start_live = || vec![HotkeyStep::StartLive];
    match target {
        HotkeyTarget::StartStream => {
            if state.stream_active {
                Vec::new()
            } else {
                start_live()
            }
        }
        HotkeyTarget::StopStream => {
            if state.stream_active {
                vec![command("multistream_stop", Value::Null)]
            } else {
                Vec::new()
            }
        }
        HotkeyTarget::ToggleStream => {
            if state.stream_active {
                vec![command("multistream_stop", Value::Null)]
            } else {
                start_live()
            }
        }
        HotkeyTarget::StartRecording => {
            if state.recording {
                Vec::new()
            } else {
                vec![command("recorder_start", Value::Null)]
            }
        }
        HotkeyTarget::StopRecording => {
            if state.recording {
                vec![command("recorder_stop", Value::Null)]
            } else {
                Vec::new()
            }
        }
        HotkeyTarget::ToggleRecording => {
            if state.recording {
                vec![command("recorder_stop", Value::Null)]
            } else {
                vec![command("recorder_start", Value::Null)]
            }
        }
        HotkeyTarget::TogglePauseRecording => {
            if !state.recording {
                Vec::new()
            } else if state.recording_paused {
                vec![command("recorder_resume", Value::Null)]
            } else {
                vec![command("recorder_pause", Value::Null)]
            }
        }
        HotkeyTarget::SaveReplay => vec![command("recorder_save_replay", Value::Null)],
        HotkeyTarget::Screenshot => vec![HotkeyStep::Screenshot],
        HotkeyTarget::SwitchScene { scene_id } => {
            if !scene_exists(scenes, scene_id) {
                return Vec::new();
            }
            // Fora do Modo Estúdio a prévia acompanha o programa, como na interface.
            let mut patch = json!({ "activeSceneId": scene_id });
            if !scenes.studio_mode {
                patch["previewSceneId"] = json!(scene_id);
            }
            vec![scenes_patch(patch)]
        }
        HotkeyTarget::SetPreviewScene { scene_id } => {
            if scenes.studio_mode && scene_exists(scenes, scene_id) {
                vec![scenes_patch(json!({ "previewSceneId": scene_id }))]
            } else {
                Vec::new()
            }
        }
        HotkeyTarget::Transition => {
            if scenes.studio_mode && !scenes.preview_scene_id.is_empty() {
                vec![scenes_patch(
                    json!({ "activeSceneId": scenes.preview_scene_id }),
                )]
            } else {
                Vec::new()
            }
        }
        HotkeyTarget::ToggleStudioMode => {
            let next = !scenes.studio_mode;
            let mut patch = json!({ "studioMode": next });
            if next && scenes.preview_scene_id.is_empty() {
                patch["previewSceneId"] = json!(scenes.active_scene_id);
            }
            vec![scenes_patch(patch)]
        }
        HotkeyTarget::ToggleSourceVisibility { scene_id, item_id }
        | HotkeyTarget::ShowSource { scene_id, item_id }
        | HotkeyTarget::HideSource { scene_id, item_id } => {
            let Some(item) = find_item(scenes, scene_id, item_id) else {
                return Vec::new();
            };
            let enabled = match target {
                HotkeyTarget::ShowSource { .. } => true,
                HotkeyTarget::HideSource { .. } => false,
                _ => !item.visible,
            };
            vec![command(
                "studio_set_scene_item_enabled",
                json!({ "sceneId": scene_id, "itemId": item_id, "enabled": enabled }),
            )]
        }
        HotkeyTarget::MuteChannel { channel_id } => mute_step(settings, channel_id, Some(true)),
        HotkeyTarget::UnmuteChannel { channel_id } => mute_step(settings, channel_id, Some(false)),
        HotkeyTarget::ToggleMuteChannel { channel_id } => mute_step(settings, channel_id, None),
        HotkeyTarget::ToggleVirtualCamera => {
            if state.vcam_active {
                vec![command("virtual_cam_stop", Value::Null)]
            } else {
                vec![command(
                    "virtual_cam_start",
                    json!({ "orientation": orientation_name(settings.virtual_camera.orientation) }),
                )]
            }
        }
        HotkeyTarget::ToggleCamera => vec![settings_patch(
            json!({ "studio": { "cameraEnabled": !studio.camera_enabled } }),
        )],
        HotkeyTarget::TogglePrivacyShield => vec![settings_patch(
            json!({ "studio": { "privacyShieldActive": !studio.privacy_shield_active } }),
        )],
        HotkeyTarget::ToggleVerticalPreview => {
            if studio.dual_output_enabled {
                vec![HotkeyStep::ForwardToUi]
            } else {
                Vec::new()
            }
        }
        HotkeyTarget::PushToTalk { .. } | HotkeyTarget::PushToMute { .. } => Vec::new(),
    }
}

/// Estado de um "pressionar para falar/mudo" entre o pressionar e o soltar.
#[derive(Debug)]
struct HoldState {
    channel_id: String,
    talk: bool,
    held: bool,
    /// Incrementado a cada pressionar: um soltar antigo não desfaz um pressionar mais recente.
    generation: u64,
}

/// Estado de execução dos atalhos do engine (só os "manter pressionado" precisam de estado).
#[derive(Debug, Default)]
pub struct HotkeyRuntime {
    holds: HashMap<String, HoldState>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl HotkeyRuntime {
    fn press_hold(&mut self, id: &str, channel_id: &str, talk: bool) {
        let generation = self.holds.get(id).map(|h| h.generation).unwrap_or(0) + 1;
        self.holds.insert(
            id.to_string(),
            HoldState {
                channel_id: channel_id.to_string(),
                talk,
                held: true,
                generation,
            },
        );
    }

    /// Marca a tecla como solta e devolve a geração a ser revertida após o atraso.
    fn release_hold(&mut self, id: &str) -> Option<u64> {
        let st = self.holds.get_mut(id)?;
        if !st.held {
            return None;
        }
        st.held = false;
        Some(st.generation)
    }

    /// Remove o estado do atalho se ele ainda está solto e na mesma geração.
    fn take_ready_release(&mut self, id: &str, generation: u64) -> Option<HoldState> {
        let ready = self
            .holds
            .get(id)
            .is_some_and(|h| !h.held && h.generation == generation);
        if ready {
            self.holds.remove(id)
        } else {
            None
        }
    }
}

impl AppEngine {
    /// Guarda a prévia do pump nativo, de onde sai o PNG de captura. Chamado pela interface ao
    /// criar o pump; no modo headless não há pump e a captura informa que não há frame.
    pub fn attach_preview_hub(&self, hub: Arc<NativePreviewHub>) {
        *self.preview_hub.lock().unwrap_or_else(|e| e.into_inner()) = Some(hub);
    }

    /// Registra um callback para acordar a interface depois de uma ação de atalho executada
    /// no engine (a janela pode estar minimizada, então o repintado é pedido explicitamente).
    pub fn set_repaint_hook<F>(&self, hook: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        *self.repaint_hook.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
    }

    /// Entrada única dos atalhos (listener do SO e OBS passam por `hotkey_tx`).
    pub async fn handle_hotkey_event(self: &Arc<Self>, id: &str, pressed: bool) {
        let settings = self.store.snapshot();
        let Some(binding) = settings.hotkeys.entries().into_iter().find(|b| b.id == id) else {
            return;
        };

        if effective_scope(&binding) != HotkeyScope::Global {
            // Escopo App: a interface tem o foco e executa.
            self.emit(
                "hotkey:triggered",
                json!({ "id": binding.id, "pressed": pressed }),
            );
            return;
        }

        if let Some((channel_id, talk)) = hold_channel(&binding.action) {
            if pressed {
                self.hotkey_runtime
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .press_hold(&binding.id, channel_id, talk);
            } else {
                let release = self
                    .hotkey_runtime
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .release_hold(&binding.id);
                if let Some(generation) = release {
                    self.schedule_hold_release(&binding.id, generation);
                }
                return;
            }
        } else if !pressed {
            return;
        }

        let state = self.hotkey_engine_state().await;
        let steps = plan_hotkey(&binding.action, pressed, state, &settings);
        self.run_hotkey_steps(&binding.id, steps).await;
    }

    /// Lê do engine o que as decisões de atalho usam.
    async fn hotkey_engine_state(&self) -> HotkeyEngineState {
        let stream_active = self.multistream.lock().await.engine_status().active;
        let rec = self.recorder_status_snapshot().await;
        let vcam_active = self
            .virtual_cam
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_active();
        HotkeyEngineState {
            stream_active,
            recording: rec.recording,
            recording_paused: rec.paused,
            vcam_active,
        }
    }

    fn schedule_hold_release(self: &Arc<Self>, id: &str, generation: u64) {
        let weak = Arc::downgrade(self);
        let id = id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(HOLD_RELEASE_DELAY).await;
            if let Some(eng) = weak.upgrade() {
                eng.finish_hold_release(&id, generation).await;
            }
        });
    }

    async fn finish_hold_release(self: &Arc<Self>, id: &str, generation: u64) {
        let ready = self
            .hotkey_runtime
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_ready_release(id, generation);
        let Some(hold) = ready else {
            return;
        };
        // Ao soltar, pressionar para falar volta ao mudo; pressionar para silenciar, ao ativo.
        let settings = self.store.snapshot();
        let steps = mute_step(&settings, &hold.channel_id, Some(hold.talk));
        self.run_hotkey_steps(id, steps).await;
    }

    async fn run_hotkey_steps(self: &Arc<Self>, id: &str, steps: Vec<HotkeyStep>) {
        if steps.is_empty() {
            return;
        }
        let mut changed = false;
        for step in steps {
            match step {
                HotkeyStep::Command { method, params } => {
                    let res = self.handle_command(method, params).await;
                    changed = true;
                    if res.get("ok").and_then(Value::as_bool) == Some(false) {
                        let err = res
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Ação de atalho falhou.");
                        self.hotkey_notice(err, true);
                    } else if method == "recorder_save_replay" {
                        if let Some(path) = res.get("path").and_then(Value::as_str) {
                            self.hotkey_notice(format!("Replay salvo: {path}"), false);
                        }
                    }
                }
                HotkeyStep::StartLive => {
                    self.multistream.lock().await.set_native_mode(true);
                    let res = self.handle_command("multistream_start", json!({})).await;
                    changed = true;
                    if res.get("ok").and_then(Value::as_bool) == Some(true) {
                        self.hotkey_notice("Você está AO VIVO!", false);
                    } else {
                        let err = res
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Nenhum destino configurado");
                        self.hotkey_notice(err, true);
                    }
                }
                HotkeyStep::Screenshot => match self.save_program_screenshot().await {
                    Ok(path) => {
                        self.hotkey_notice(format!("Captura salva: {}", path.display()), false)
                    }
                    Err(err) => self.hotkey_notice(err, true),
                },
                HotkeyStep::ForwardToUi => {
                    self.emit("hotkey:triggered", json!({ "id": id, "pressed": true }));
                }
            }
        }
        if changed {
            // Reenvia o estado completo: a interface substitui sua cópia (ver `hotkey:settings`).
            self.emit_serializable("hotkey:settings", &self.store.snapshot());
        }
        let hook = self
            .repaint_hook
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    fn hotkey_notice(&self, message: impl Into<String>, is_error: bool) {
        self.emit(
            "hotkey:notice",
            json!({ "message": message.into(), "isError": is_error }),
        );
    }

    /// Salva o frame do programa, na resolução do canvas, como PNG na pasta de gravação.
    async fn save_program_screenshot(&self) -> Result<PathBuf, String> {
        // Quadro cheio do compositor (BGRA), não a miniatura da prévia.
        let (width, height, rgba) = {
            let comp = self.compositor.lock().unwrap_or_else(|e| e.into_inner());
            let fb = &comp.program;
            let mut rgba = fb.bgra.clone();
            for px in rgba.as_chunks_mut::<4>().0.iter_mut() {
                px.swap(0, 2);
            }
            (fb.width, fb.height, rgba)
        };
        if width == 0 || height == 0 || rgba.len() != (width as usize) * (height as usize) * 4 {
            return Err("Nenhum frame do programa disponível.".to_string());
        }
        let snap = ProgramFrame {
            width,
            height,
            rgba,
        };

        let settings = self.store.snapshot();
        let dir = settings
            .recording_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| dirs::video_dir().map(|d| d.join("PrismCast")))
            .unwrap_or_else(|| PathBuf::from("."));

        tokio::task::spawn_blocking(move || {
            let img = image::RgbaImage::from_raw(snap.width, snap.height, snap.rgba)
                .ok_or_else(|| "Frame do programa inválido.".to_string())?;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let path = dir.join(format!("PrismCast-{}.png", now_ms()));
            img.save_with_format(&path, image::ImageFormat::Png)
                .map_err(|e| e.to_string())?;
            Ok(path)
        })
        .await
        .map_err(|e| e.to_string())?
    }
}

/// Quadro do programa já convertido para RGBA, pronto para virar PNG.
struct ProgramFrame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AudioChannel, Scene};

    fn item(id: &str, visible: bool) -> SceneItem {
        SceneItem {
            id: id.to_string(),
            name: id.to_string(),
            visible,
            ..Default::default()
        }
    }

    fn scene(id: &str, items: Vec<SceneItem>) -> Scene {
        Scene {
            id: id.to_string(),
            name: id.to_string(),
            items,
            created_at: 0,
            transition_override: None,
            groups: Vec::new(),
        }
    }

    fn channel(id: &str, muted: bool) -> AudioChannel {
        AudioChannel {
            id: id.to_string(),
            name: id.to_string(),
            muted,
            ..Default::default()
        }
    }

    fn settings() -> AppSettings {
        let mut s = AppSettings::default();
        s.scenes.scenes = vec![
            scene("cena-a", vec![item("cam", true)]),
            scene("cena-b", Vec::new()),
        ];
        s.scenes.active_scene_id = "cena-a".to_string();
        s.scenes.preview_scene_id = "cena-b".to_string();
        s.audio_mixer.channels = vec![channel("mic", false), channel("sys", true)];
        s
    }

    fn idle() -> HotkeyEngineState {
        HotkeyEngineState::default()
    }

    #[test]
    fn start_and_stop_stream_follow_engine_state() {
        let s = settings();
        assert_eq!(
            plan_hotkey(&HotkeyTarget::StartStream, true, idle(), &s),
            vec![HotkeyStep::StartLive]
        );
        let live = HotkeyEngineState {
            stream_active: true,
            ..idle()
        };
        assert!(plan_hotkey(&HotkeyTarget::StartStream, true, live, &s).is_empty());
        assert_eq!(
            plan_hotkey(&HotkeyTarget::StopStream, true, live, &s),
            vec![command("multistream_stop", Value::Null)]
        );
        assert!(plan_hotkey(&HotkeyTarget::StopStream, true, idle(), &s).is_empty());
        // Alternar: com a transmissão ativa no engine, para; ocioso, inicia.
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleStream, true, live, &s),
            vec![command("multistream_stop", Value::Null)]
        );
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleStream, true, idle(), &s),
            vec![HotkeyStep::StartLive]
        );
    }

    #[test]
    fn single_shot_actions_ignore_release() {
        let s = settings();
        assert!(plan_hotkey(&HotkeyTarget::ToggleStream, false, idle(), &s).is_empty());
        assert!(plan_hotkey(&HotkeyTarget::Screenshot, false, idle(), &s).is_empty());
    }

    #[test]
    fn recording_toggle_and_pause_use_engine_recording_state() {
        let s = settings();
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleRecording, true, idle(), &s),
            vec![command("recorder_start", Value::Null)]
        );
        let rec = HotkeyEngineState {
            recording: true,
            ..idle()
        };
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleRecording, true, rec, &s),
            vec![command("recorder_stop", Value::Null)]
        );
        assert_eq!(
            plan_hotkey(&HotkeyTarget::TogglePauseRecording, true, rec, &s),
            vec![command("recorder_pause", Value::Null)]
        );
        let paused = HotkeyEngineState {
            recording: true,
            recording_paused: true,
            ..idle()
        };
        assert_eq!(
            plan_hotkey(&HotkeyTarget::TogglePauseRecording, true, paused, &s),
            vec![command("recorder_resume", Value::Null)]
        );
        // Pausar sem gravação não faz nada.
        assert!(plan_hotkey(&HotkeyTarget::TogglePauseRecording, true, idle(), &s).is_empty());
        assert!(plan_hotkey(&HotkeyTarget::StartRecording, true, rec, &s).is_empty());
        assert!(plan_hotkey(&HotkeyTarget::StopRecording, true, idle(), &s).is_empty());
    }

    #[test]
    fn switch_scene_moves_preview_only_outside_studio_mode() {
        let mut s = settings();
        let target = HotkeyTarget::SwitchScene {
            scene_id: "cena-b".to_string(),
        };
        assert_eq!(
            plan_hotkey(&target, true, idle(), &s),
            vec![scenes_patch(
                json!({ "activeSceneId": "cena-b", "previewSceneId": "cena-b" })
            )]
        );
        s.scenes.studio_mode = true;
        assert_eq!(
            plan_hotkey(&target, true, idle(), &s),
            vec![scenes_patch(json!({ "activeSceneId": "cena-b" }))]
        );
        let missing = HotkeyTarget::SwitchScene {
            scene_id: "nao-existe".to_string(),
        };
        assert!(plan_hotkey(&missing, true, idle(), &s).is_empty());
    }

    #[test]
    fn preview_and_transition_require_studio_mode() {
        let mut s = settings();
        let preview = HotkeyTarget::SetPreviewScene {
            scene_id: "cena-a".to_string(),
        };
        assert!(plan_hotkey(&preview, true, idle(), &s).is_empty());
        assert!(plan_hotkey(&HotkeyTarget::Transition, true, idle(), &s).is_empty());

        s.scenes.studio_mode = true;
        assert_eq!(
            plan_hotkey(&preview, true, idle(), &s),
            vec![scenes_patch(json!({ "previewSceneId": "cena-a" }))]
        );
        assert_eq!(
            plan_hotkey(&HotkeyTarget::Transition, true, idle(), &s),
            vec![scenes_patch(json!({ "activeSceneId": "cena-b" }))]
        );
    }

    #[test]
    fn studio_mode_toggle_fills_empty_preview() {
        let mut s = settings();
        s.scenes.preview_scene_id = String::new();
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleStudioMode, true, idle(), &s),
            vec![scenes_patch(
                json!({ "studioMode": true, "previewSceneId": "cena-a" })
            )]
        );
        s.scenes.studio_mode = true;
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleStudioMode, true, idle(), &s),
            vec![scenes_patch(json!({ "studioMode": false }))]
        );
    }

    #[test]
    fn source_toggle_uses_current_visibility() {
        let s = settings();
        let toggle = HotkeyTarget::ToggleSourceVisibility {
            scene_id: "cena-a".to_string(),
            item_id: "cam".to_string(),
        };
        assert_eq!(
            plan_hotkey(&toggle, true, idle(), &s),
            vec![command(
                "studio_set_scene_item_enabled",
                json!({ "sceneId": "cena-a", "itemId": "cam", "enabled": false })
            )]
        );
        let hide = HotkeyTarget::HideSource {
            scene_id: "cena-a".to_string(),
            item_id: "cam".to_string(),
        };
        assert_eq!(
            plan_hotkey(&hide, true, idle(), &s),
            vec![command(
                "studio_set_scene_item_enabled",
                json!({ "sceneId": "cena-a", "itemId": "cam", "enabled": false })
            )]
        );
        let missing = HotkeyTarget::ShowSource {
            scene_id: "cena-a".to_string(),
            item_id: "nao-existe".to_string(),
        };
        assert!(plan_hotkey(&missing, true, idle(), &s).is_empty());
    }

    #[test]
    fn mute_toggle_skips_when_already_in_state() {
        let s = settings();
        assert_eq!(
            plan_hotkey(
                &HotkeyTarget::ToggleMuteChannel {
                    channel_id: "mic".to_string()
                },
                true,
                idle(),
                &s
            ),
            vec![command(
                "audio_set_channel_mute",
                json!({ "channelId": "mic", "muted": true })
            )]
        );
        let unmute_sys = HotkeyTarget::UnmuteChannel {
            channel_id: "sys".to_string(),
        };
        assert_eq!(
            plan_hotkey(&unmute_sys, true, idle(), &s),
            vec![command(
                "audio_set_channel_mute",
                json!({ "channelId": "sys", "muted": false })
            )]
        );
        let mute_sys = HotkeyTarget::MuteChannel {
            channel_id: "sys".to_string(),
        };
        assert!(plan_hotkey(&mute_sys, true, idle(), &s).is_empty());
    }

    #[test]
    fn push_to_talk_unmutes_on_press_and_plans_nothing_on_release() {
        let s = settings();
        let ptt = HotkeyTarget::PushToTalk {
            channel_id: "sys".to_string(),
        };
        // Pressionar para falar desmuta o canal (sys está mudo).
        assert_eq!(
            plan_hotkey(&ptt, true, idle(), &s),
            vec![command(
                "audio_set_channel_mute",
                json!({ "channelId": "sys", "muted": false })
            )]
        );
        // O soltar não gera passo aqui: o executor agenda a volta após 200 ms.
        assert!(plan_hotkey(&ptt, false, idle(), &s).is_empty());

        let ptm = HotkeyTarget::PushToMute {
            channel_id: "mic".to_string(),
        };
        assert_eq!(
            plan_hotkey(&ptm, true, idle(), &s),
            vec![command(
                "audio_set_channel_mute",
                json!({ "channelId": "mic", "muted": true })
            )]
        );
    }

    #[test]
    fn camera_and_privacy_flip_their_settings_flags() {
        let s = settings();
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleCamera, true, idle(), &s),
            vec![settings_patch(
                json!({ "studio": { "cameraEnabled": false } })
            )]
        );
        assert_eq!(
            plan_hotkey(&HotkeyTarget::TogglePrivacyShield, true, idle(), &s),
            vec![settings_patch(
                json!({ "studio": { "privacyShieldActive": true } })
            )]
        );
    }

    #[test]
    fn virtual_camera_toggle_uses_engine_state() {
        let s = settings();
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleVirtualCamera, true, idle(), &s),
            vec![command(
                "virtual_cam_start",
                json!({ "orientation": "horizontal" })
            )]
        );
        let on = HotkeyEngineState {
            vcam_active: true,
            ..idle()
        };
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleVirtualCamera, true, on, &s),
            vec![command("virtual_cam_stop", Value::Null)]
        );
    }

    #[test]
    fn vertical_preview_is_forwarded_to_ui_only_with_dual_output() {
        let mut s = settings();
        assert!(plan_hotkey(&HotkeyTarget::ToggleVerticalPreview, true, idle(), &s).is_empty());
        s.studio.dual_output_enabled = true;
        assert_eq!(
            plan_hotkey(&HotkeyTarget::ToggleVerticalPreview, true, idle(), &s),
            vec![HotkeyStep::ForwardToUi]
        );
        assert!(runs_in_ui(&HotkeyTarget::ToggleVerticalPreview));
        assert!(!runs_in_ui(&HotkeyTarget::ToggleStream));
    }

    #[test]
    fn replay_and_screenshot_map_to_their_steps() {
        let s = settings();
        assert_eq!(
            plan_hotkey(&HotkeyTarget::SaveReplay, true, idle(), &s),
            vec![command("recorder_save_replay", Value::Null)]
        );
        assert_eq!(
            plan_hotkey(&HotkeyTarget::Screenshot, true, idle(), &s),
            vec![HotkeyStep::Screenshot]
        );
    }

    #[test]
    fn hold_release_only_applies_to_the_latest_press() {
        let mut rt = HotkeyRuntime::default();
        rt.press_hold("ptt", "sys", true);
        let first = rt.release_hold("ptt").expect("soltou");
        // Pressionar de novo antes do atraso invalida o soltar anterior.
        rt.press_hold("ptt", "sys", true);
        assert!(rt.take_ready_release("ptt", first).is_none());
        let second = rt.release_hold("ptt").expect("soltou de novo");
        let hold = rt.take_ready_release("ptt", second).expect("pronto");
        assert!(hold.talk && hold.channel_id == "sys");
        assert!(rt.take_ready_release("ptt", second).is_none());
    }
}

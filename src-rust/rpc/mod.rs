//! Motor autoritativo unificado (`AppEngine`) + servidor RPC WebSocket autenticado.
//!
//! - Agrega todos os subsistemas Rust (`SettingsStore`, `TwitchDeviceLoginManager`,
//!   `TwitchApi`, `MultiChatHub`, `MultistreamEngine`, `RecorderEngine`,
//!   `AudioMixerEngine`, `DiscoveryEngine`, `SignalingServer`, `SignalingClient`,
//!   `HotkeyManager`).
//! - Elimina o deadlock de `recorder.saveReplay` (libera o lock antes do remux).
//! - Autenticação por token aleatório de 256-bit (`subtle::ConstantTimeEq`) e
//!   rejeição estrita de cabeçalho `Origin` no handshake (impede CSWSH).
//! - Canal único de escrita WebSocket + suporte a frames binários sem Base64:
//!   - `0x01` = chunk WebM Horizontal (`multistream`)
//!   - `0x02` = chunk WebM Vertical (`multistream`)
//!   - `0x03` = chunk WebM (`recorder`)
//!   - `0x10` = PCM f32le externo `[0x10][u16_be id_len][id_utf8][pcm_bytes...]`

use crate::audio_mixer::{AudioMixerEngine, AUDIO_TRACKS};
use crate::audio_runtime::AudioRuntime;
use crate::auth_twitch::{validate_stream_key, TokenVault, TwitchApi, TwitchDeviceLoginManager};
use crate::capture::{self, CaptureManager, DirtyRect};
use crate::compositor::Compositor;
use crate::discovery::{AnnounceState, DiscoveryEngine};
use crate::firewall;
use crate::gpu_capture::GpuCaptureEngine;
use crate::hotkey_dispatch::HotkeyRuntime;
use crate::hotkeys::{detect_conflicts, HotkeyEvent, HotkeyManager};
use crate::kit;
use crate::media_feed::pcm_to_bytes;
use crate::multichat::MultiChatHub;
use crate::multistream::{MultistreamEngine, StreamTap};
use crate::native_capture::NativePreviewHub;
use crate::native_recorder::{NativeRecorder, NativeRecorderConfig, RecorderTap};
use crate::net;
use crate::obs_ws::{
    audio_channel_kind_to_obs_input_kind, obs_name_to_transition_type,
    source_type_to_obs_input_kind, transition_type_metadata, translate_app_settings_diff,
    translate_rpc_event, ObsControlHost, ObsCurrentTransition, ObsEvent, ObsFuture, ObsInputInfo,
    ObsInputVolume, ObsRecordStatus, ObsReplayBufferStatus, ObsRequestError, ObsResult,
    ObsSceneInfo, ObsSceneItemInfo, ObsSceneList, ObsStats, ObsStreamStatus, ObsWsConfig,
    ObsWsServerHandle,
};
use crate::protocol::MultistreamEngineStatus;
use crate::protocol::{
    AppSettings, AudioChannel, CanvasOrientation, Destination, ExternalControlStatus,
    GpuPipelineStatus, HostToViewer, HotkeyAction, HotkeyBindings, KitConfig, LiveInfo,
    MultiChatEvent, PlatformId, RecorderNotice, Scene, SourceKind, TelemetryStats, TransitionType,
    TwitchLoginState, UpdateState, VideoSettings, ViewerToHost, MAX_DB, MAX_VIEWERS, MIN_DB,
    RUST_RPC_PORT, SIGNALING_PORT,
};
use crate::recorder::{remux_recording, RecorderEngine};
use crate::rtc_host::{apply_codec_preference, prefer_opus_stereo, RtcHostState};
use crate::signaling::{
    HostSessionConfig, SignalingClient, SignalingServer, ViewerClosedReason, ViewerConnectOutcome,
};
use crate::store::{
    obs_ws_password_secret, stream_key_secret, twitch_refresh_secret, SettingsStore,
};
use crate::updater::UpdateManager;
use crate::virtual_cam::{self, VirtualCameraEngine};
use crate::vst_host;
use futures_util::{SinkExt, StreamExt};
use rand::{Rng, RngCore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;

/// Ponte do import `call` dos plugins WASM para `handle_command` (sempre em thread de bloqueio
/// ou de plugin, nunca dentro de uma tarefa assíncrona).
struct EngineBridge {
    engine: std::sync::Weak<AppEngine>,
    handle: Option<tokio::runtime::Handle>,
}

impl crate::plugins::CommandBridge for EngineBridge {
    fn call(&self, method: &str, params: Value) -> Value {
        let (Some(engine), Some(handle)) = (self.engine.upgrade(), self.handle.clone()) else {
            return json!({ "ok": false, "error": "motor indisponível" });
        };
        handle.block_on(engine.handle_command(method, params))
    }
}
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

pub const BIN_TAG_MULTISTREAM_HORIZ: u8 = 0x01;
pub const BIN_TAG_MULTISTREAM_VERT: u8 = 0x02;
pub const BIN_TAG_RECORDER_CHUNK: u8 = 0x03;
pub const BIN_TAG_VIRTUAL_CAM_FRAME: u8 = 0x04;
pub const BIN_TAG_AUDIO_PCM: u8 = 0x10;

const MAX_RPC_WS_MESSAGE_BYTES: usize = 32 * 1024 * 1024;
const WS_WRITE_QUEUE_CAP: usize = 256;

/// Caminho do runtime NDI: o informado no comando (`runtimePath`) ou o das configurações.
fn ndi_runtime_override(params: &Value, settings_path: Option<&str>) -> Option<String> {
    params
        .get("runtimePath")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            settings_path
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn generate_pin() -> String {
    let n: u32 = rand::rng().random_range(0..1_000_000);
    format!("{n:06}")
}

/// Gera token aleatório de 256 bits em hexadecimal para autenticar a ponte RPC local.
pub fn generate_session_token() -> String {
    let mut raw = [0u8; 32];
    rand::rng().fill_bytes(&mut raw);
    let mut out = String::with_capacity(64);
    for b in raw {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Comparação em tempo constante do token RPC.
pub fn verify_token_constant_time(expected: &str, provided: Option<&str>) -> bool {
    let Some(got) = provided else {
        return false;
    };
    let a = expected.as_bytes();
    let b = got.as_bytes();
    let len_eq = (a.len() as u64).ct_eq(&(b.len() as u64));
    let mut diff: u8 = if bool::from(len_eq) { 0 } else { 1 };
    let max_len = a.len().max(b.len());
    for i in 0..max_len {
        let ba = a.get(i).copied().unwrap_or(0);
        let bb = b.get(i).copied().unwrap_or(0);
        diff |= ba ^ bb;
    }
    bool::from(diff.ct_eq(&0) & len_eq)
}

#[derive(Debug, Clone, Serialize)]
pub struct RpcEvent {
    pub event: String,
    pub payload: Value,
}

#[derive(Debug, Deserialize)]
pub struct RpcRequest {
    pub id: Option<String>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

struct StoreTokenVault {
    store: Arc<SettingsStore>,
}

impl TokenVault for StoreTokenVault {
    fn get_refresh_token(&self, destination_id: &str) -> Option<String> {
        self.store
            .get_secret(&twitch_refresh_secret(destination_id))
    }

    fn set_refresh_token(&self, destination_id: &str, token: Option<&str>) {
        let _ = self
            .store
            .set_secret(&twitch_refresh_secret(destination_id), token);
    }
}

/// Ponte dos scripts Rhai para o motor: lê o estado e executa ações pelo `handle_command`.
struct EngineScriptBackend {
    engine: std::sync::Weak<AppEngine>,
    store: Arc<crate::store::SettingsStore>,
    handle: tokio::runtime::Handle,
    live: Arc<AtomicBool>,
    recording: Arc<AtomicBool>,
}

impl crate::scripts::ScriptBackend for EngineScriptBackend {
    fn snapshot(&self) -> crate::scripts::ScriptSnapshot {
        use crate::scripts::{ChannelInfo, ItemInfo, SceneInfo, ScriptSnapshot};
        let s = self.store.snapshot();
        ScriptSnapshot {
            scenes: s
                .scenes
                .scenes
                .iter()
                .map(|sc| SceneInfo {
                    id: sc.id.clone(),
                    name: sc.name.clone(),
                    items: sc
                        .items
                        .iter()
                        .map(|i| ItemInfo {
                            id: i.id.clone(),
                            name: i.name.clone(),
                            is_text: i.source_type == crate::protocol::SourceType::TextSource,
                        })
                        .collect(),
                })
                .collect(),
            active_scene_id: s.scenes.active_scene_id.clone(),
            channels: s
                .audio_mixer
                .channels
                .iter()
                .map(|c| ChannelInfo {
                    id: c.id.clone(),
                    name: c.name.clone(),
                })
                .collect(),
            live: self.live.load(Ordering::Relaxed),
            recording: self.recording.load(Ordering::Relaxed),
        }
    }

    fn execute(&self, action: crate::scripts::ScriptAction) {
        use crate::scripts::ScriptAction as A;
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        let store = self.store.clone();
        self.handle.spawn(async move {
            let res = match action {
                A::SetItemText {
                    scene_id,
                    item_id,
                    text,
                } => {
                    // Texto de fonte: o motor não tem comando dedicado, então grava as cenas.
                    let mut scenes = store.snapshot().scenes.scenes;
                    let item = scenes
                        .iter_mut()
                        .find(|s| s.id == scene_id)
                        .and_then(|s| s.items.iter_mut().find(|i| i.id == item_id));
                    if let Some(item) = item {
                        item.settings.text = Some(text);
                    }
                    engine
                        .handle_command(
                            "settings.set",
                            json!({ "patch": { "scenes": { "scenes": scenes } } }),
                        )
                        .await
                }
                other => {
                    let (method, params) = match other {
                        A::SetActiveScene { scene_id } => {
                            ("studio.setScenes", json!({ "activeSceneId": scene_id }))
                        }
                        A::SetPreviewScene { scene_id } => {
                            ("studio.setScenes", json!({ "previewSceneId": scene_id }))
                        }
                        A::Transition => ("studio.triggerTransition", json!({})),
                        A::SetItemVisible {
                            scene_id,
                            item_id,
                            visible,
                        } => (
                            "studio.setSceneItemEnabled",
                            json!({ "sceneId": scene_id, "itemId": item_id, "enabled": visible }),
                        ),
                        A::SetChannelMute { channel_id, muted } => (
                            "audio.setChannelMute",
                            json!({ "channelId": channel_id, "muted": muted }),
                        ),
                        A::SetChannelVolume {
                            channel_id,
                            volume_db,
                        } => (
                            "audio.setChannelVolume",
                            json!({ "channelId": channel_id, "volumeDb": volume_db }),
                        ),
                        A::StartStream => ("multistream.start", json!({})),
                        A::StopStream => ("multistream.stop", json!({})),
                        A::StartRecording => ("recorder.start", json!({})),
                        A::StopRecording => ("recorder.stop", json!({})),
                        A::SaveReplay => ("recorder.saveReplay", json!({})),
                        A::SetItemText { .. } => unreachable!("tratado acima"),
                    };
                    engine.handle_command(method, params).await
                }
            };
            if res.get("ok") == Some(&Value::Bool(false)) {
                let error = res.get("error").and_then(Value::as_str).unwrap_or("falha");
                log::warn!("script: ação recusada pelo motor: {error}");
            }
        });
    }

    fn script_disabled(&self, script_id: &str, message: &str) {
        log::warn!("script {script_id} desativado: {message}");
        let Some(engine) = self.engine.upgrade() else {
            return;
        };
        let id = script_id.to_string();
        self.handle.spawn(async move {
            let mut list = engine.store.snapshot().scripts.scripts;
            for entry in list.iter_mut().filter(|e| e.id == id) {
                entry.enabled = false;
            }
            engine
                .apply_settings_patch_internal(json!({ "scripts": { "scripts": list } }))
                .await;
        });
    }
}

/// Tarefa que entrega uma faixa do AudioRuntime ao gravador nativo e, quando ela é a faixa da
/// transmissão, ao encoder nativo. Para quando o token é cancelado ou o runtime fecha.
fn spawn_track_feed(
    track: u8,
    mut rx: broadcast::Receiver<Arc<Vec<f32>>>,
    cancel: CancellationToken,
    recorder: RecorderTap,
    stream: StreamTap,
    stream_track: Arc<AtomicU8>,
) {
    tokio::spawn(async move {
        loop {
            let pkt = tokio::select! {
                _ = cancel.cancelled() => break,
                res = rx.recv() => res,
            };
            match pkt {
                Ok(pcm) => {
                    // Uma conversão só, dividida entre a gravação e todos os grupos.
                    let bytes = pcm_to_bytes(&pcm);
                    recorder.push_track_pcm(track, &bytes);
                    if stream_track.load(Ordering::Relaxed) == track {
                        stream.push_audio(&bytes);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(lost)) => {
                    log::warn!("[audio] faixa {track}: {lost} blocos de 10 ms perdidos (sistema sobrecarregado)");
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// Estado autoritativo único do PrismCast Studio em Rust.
pub struct AppEngine {
    pub store: Arc<SettingsStore>,
    pub twitch_login: Arc<TwitchDeviceLoginManager>,
    pub twitch_api: Arc<TwitchApi>,
    pub multichat: Arc<MultiChatHub>,
    pub multistream: Arc<AsyncMutex<MultistreamEngine>>,
    pub recorder: Arc<Mutex<RecorderEngine>>,
    /// Gravador nativo (FFmpeg direto no arquivo final) alimentado pelo compositor.
    pub native_recorder: Arc<AsyncMutex<NativeRecorder>>,
    /// Entradas de quadros e áudio que não dependem dos locks assíncronos acima.
    pub(crate) recorder_tap: RecorderTap,
    /// A gravação em curso foi iniciada pela transmissão.
    recording_follows_stream: AtomicBool,
    pub(crate) stream_tap: StreamTap,
    pub audio_mixer: Arc<Mutex<AudioMixerEngine>>,
    pub audio_runtime: Arc<AudioRuntime>,
    /// Uma tarefa de encaminhamento por faixa de áudio em uso (gravação ou transmissão).
    /// `Some(token)` = tarefa ativa; cancelar o token a encerra e solta a assinatura da faixa.
    audio_feeds: Mutex<Vec<Option<CancellationToken>>>,
    /// Faixa (1–6) que a transmissão nativa envia, lida pelas tarefas de encaminhamento.
    stream_audio_track: Arc<AtomicU8>,
    pub capture: Arc<Mutex<CaptureManager>>,
    pub gpu_capture: Arc<Mutex<GpuCaptureEngine>>,
    pub compositor: Arc<Mutex<Compositor>>,
    pub virtual_cam: Arc<Mutex<VirtualCameraEngine>>,
    /// Saídas NDI do programa e da prévia (threads próprias; runtime carregado sob demanda).
    pub ndi_outputs: Arc<Mutex<crate::ndi::NdiOutputs>>,
    pub obs_ws: Arc<AsyncMutex<Option<ObsWsServerHandle>>>,
    pub rpc_clients: Arc<AtomicUsize>,
    pub rtc_host: Arc<Mutex<RtcHostState>>,
    pub discovery: Arc<AsyncMutex<DiscoveryEngine>>,
    pub signaling: Arc<AsyncMutex<SignalingServer>>,
    pub viewer_client: Arc<AsyncMutex<SignalingClient>>,
    pub updater: Arc<UpdateManager>,
    hotkeys: Mutex<Option<HotkeyManager>>,
    /// Entrada dos atalhos: o listener do SO e o OBS enviam `(id, pressionado)` por aqui.
    pub(crate) hotkey_tx: mpsc::UnboundedSender<HotkeyEvent>,
    /// Estado dos atalhos "pressionar para falar" entre o pressionar e o soltar.
    pub(crate) hotkey_runtime: Mutex<HotkeyRuntime>,
    /// Prévia do pump nativo (fonte do PNG de captura), anexada pela interface.
    pub(crate) preview_hub: Mutex<Option<Arc<NativePreviewHub>>>,
    /// Acorda a interface após uma ação de atalho executada no engine.
    pub(crate) repaint_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    evt_tx: broadcast::Sender<RpcEvent>,
    obs_event_tx: broadcast::Sender<ObsEvent>,
    /// Último estado de cada saída enviado aos clientes OBS (ver [`Self::emit`]).
    last_obs_states: Mutex<HashMap<std::mem::Discriminant<ObsEvent>, ObsEvent>>,
    bg_cancel: CancellationToken,
    gpu_pipeline_inited: AtomicBool,
    /// Thread de scripts Rhai (iniciada em `start_scripts`).
    scripts: std::sync::OnceLock<crate::scripts::ScriptHost>,
}

impl AppEngine {
    /// Cria e inicializa o `AppEngine` dentro de um runtime Tokio ativo.
    pub fn new() -> Arc<Self> {
        let store = Arc::new(SettingsStore::new());
        Self::with_store_opts(store, true, true)
    }

    /// Cria o `AppEngine` para a interface desktop nativa adiando a inicialização de D3D11/DXGI e
    /// do dispositivo `wgpu` do compositor para background via [`Self::init_gpu_pipeline_async`],
    /// evitando bloquear ou conflitar com a criação da janela `eframe`/`winit` na thread principal.
    pub fn new_deferred_gpu() -> Arc<Self> {
        let store = Arc::new(SettingsStore::new());
        Self::with_store_opts(store, true, false)
    }

    /// Construtor determinístico para testes (permite diretório isolado e desativar hotkeys/daemons OS).
    pub fn with_store(store: Arc<SettingsStore>, spawn_os_daemons: bool) -> Arc<Self> {
        Self::with_store_opts(store, spawn_os_daemons, true)
    }

    fn with_store_opts(
        store: Arc<SettingsStore>,
        spawn_os_daemons: bool,
        init_gpu_eagerly: bool,
    ) -> Arc<Self> {
        let initial = store.snapshot();
        let vault = Arc::new(StoreTokenVault {
            store: store.clone(),
        });
        let twitch_api = Arc::new(TwitchApi::new(vault));
        let twitch_login = Arc::new(TwitchDeviceLoginManager::new());
        let multichat = MultiChatHub::new();

        let mut recorder = RecorderEngine::new();
        recorder.set_recording_dir(initial.recording_dir.as_deref());
        let _ = recorder.set_replay_buffer(true, initial.studio.replay_buffer_seconds);

        let mut multistream = MultistreamEngine::new();
        multistream.set_ffmpeg_path(initial.ffmpeg_path.clone());
        multistream.set_encoder_settings(initial.stream_encoder.clone());
        multistream.set_audio_output(initial.audio_output.clone());
        multistream.set_dynamic_bitrate(initial.dynamic_bitrate.clone());
        multistream.set_network_settings(initial.network.clone());
        let (canvas_h, canvas_v) = canvas_sizes(&initial.video);
        multistream.set_canvas_dimensions(canvas_h, canvas_v);

        let audio_mixer = Arc::new(Mutex::new(AudioMixerEngine::new(
            initial.audio_mixer.clone(),
        )));
        audio_mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .set_peak_meter(initial.audio_output.peak_meter);
        let audio_runtime = Arc::new(AudioRuntime::new(audio_mixer.clone()));
        let capture = CaptureManager::new(initial.studio.fps);
        let gpu_capture = if init_gpu_eagerly {
            GpuCaptureEngine::new(initial.gpu_pipeline.clone())
        } else {
            GpuCaptureEngine::new_deferred(initial.gpu_pipeline.clone())
        };
        let mut compositor = Compositor::new(initial.studio.clone());
        compositor.resize_canvas(canvas_h, canvas_v);
        if init_gpu_eagerly
            && initial.gpu_pipeline.prefer_wgpu
            && initial.gpu_pipeline.zero_copy_enabled
        {
            let _ = compositor.try_enable_gpu_backend();
        }
        compositor.set_custom_transition(initial.scenes.custom_transition.clone());
        let prog_scene = initial
            .scenes
            .scenes
            .iter()
            .find(|s| s.id == initial.scenes.active_scene_id)
            .cloned()
            .or_else(|| initial.scenes.scenes.first().cloned());
        let prev_scene = initial
            .scenes
            .scenes
            .iter()
            .find(|s| s.id == initial.scenes.preview_scene_id)
            .cloned();
        compositor.set_scene_library(&initial.scenes.scenes);
        compositor.set_scenes_with_config(
            prog_scene,
            prev_scene,
            initial.scenes.transition_type,
            initial.scenes.transition_duration_ms,
            Some(initial.scenes.custom_transition.clone()),
            now_ms(),
        );
        let mut virtual_cam = VirtualCameraEngine::new(initial.virtual_camera.clone());
        virtual_cam.set_canvas_sizes(canvas_h, canvas_v);
        let rtc_host = RtcHostState::new(
            initial.quality.clone(),
            initial.audio_mixer.party_voice_enabled,
        );
        let discovery = DiscoveryEngine::new();
        discovery.set_preferred_interface(initial.preferred_interface.clone());

        let (evt_tx, _) = broadcast::channel::<RpcEvent>(512);
        let (obs_event_tx, _) = broadcast::channel::<ObsEvent>(512);
        let bg_cancel = CancellationToken::new();

        let (hotkey_tx, mut hotkey_rx) = mpsc::unbounded_channel::<HotkeyEvent>();
        let native_recorder = NativeRecorder::new();
        let engine = Arc::new(Self {
            recorder_tap: native_recorder.tap(),
            recording_follows_stream: AtomicBool::new(false),
            stream_tap: multistream.tap(),
            store,
            twitch_login,
            twitch_api,
            multichat,
            multistream: Arc::new(AsyncMutex::new(multistream)),
            recorder: Arc::new(Mutex::new(recorder)),
            native_recorder: Arc::new(AsyncMutex::new(native_recorder)),
            audio_mixer,
            audio_runtime,
            audio_feeds: Mutex::new(vec![None; AUDIO_TRACKS]),
            stream_audio_track: Arc::new(AtomicU8::new(1)),
            capture: Arc::new(Mutex::new(capture)),
            gpu_capture: Arc::new(Mutex::new(gpu_capture)),
            compositor: Arc::new(Mutex::new(compositor)),
            virtual_cam: Arc::new(Mutex::new(virtual_cam)),
            ndi_outputs: Arc::new(Mutex::new(crate::ndi::NdiOutputs::new())),
            obs_ws: Arc::new(AsyncMutex::new(None)),
            rpc_clients: Arc::new(AtomicUsize::new(0)),
            rtc_host: Arc::new(Mutex::new(rtc_host)),
            discovery: Arc::new(AsyncMutex::new(discovery)),
            signaling: Arc::new(AsyncMutex::new(SignalingServer::new())),
            viewer_client: Arc::new(AsyncMutex::new(SignalingClient::new())),
            updater: Arc::new(UpdateManager::new()),
            hotkeys: Mutex::new(None),
            hotkey_tx,
            hotkey_runtime: Mutex::new(HotkeyRuntime::default()),
            preview_hub: Mutex::new(None),
            repaint_hook: Mutex::new(None),
            evt_tx,
            obs_event_tx,
            last_obs_states: Mutex::new(HashMap::new()),
            bg_cancel,
            gpu_pipeline_inited: AtomicBool::new(init_gpu_eagerly),
            scripts: std::sync::OnceLock::new(),
        });

        // Encaminha mudanças de status de captura de áudio por aplicativo para a UI
        let eng_audio_st = Arc::downgrade(&engine);
        engine.audio_runtime.set_status_callback(move |statuses| {
            if let Some(eng) = eng_audio_st.upgrade() {
                eng.emit_serializable("audio:status", &statuses);
            }
        });

        // Mantém as faixas de áudio alinhadas ao que a gravação e a transmissão usam. Início e
        // parada também chamam a reconciliação direto; este laço cobre trocas de configuração.
        let eng_ndi = engine.clone();
        tokio::spawn(async move {
            eng_ndi.apply_ndi_settings();
        });

        let eng_feed = Arc::downgrade(&engine);
        let cancel_feed = engine.bg_cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel_feed.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
                let Some(eng) = eng_feed.upgrade() else {
                    break;
                };
                eng.reconcile_audio_feeds().await;
            }
        });

        // Atalhos (listener do SO e OBS): cada evento executa no engine, em ordem, sem depender da
        // janela. Ver `hotkey_dispatch`.
        let eng_hotkeys = Arc::downgrade(&engine);
        tokio::spawn(async move {
            while let Some(ev) = hotkey_rx.recv().await {
                let Some(eng) = eng_hotkeys.upgrade() else {
                    break;
                };
                eng.handle_hotkey_event(&ev.id, ev.pressed).await;
            }
        });

        if spawn_os_daemons {
            let hk_tx = engine.hotkey_tx.clone();
            let hk = HotkeyManager::spawn(initial.hotkeys.clone(), move |ev| {
                let _ = hk_tx.send(ev);
            });
            *engine.hotkeys.lock().unwrap_or_else(|e| e.into_inner()) = Some(hk);

            if initial.process_priority != crate::protocol::ProcessPriority::Normal {
                crate::priority::apply_process_priority(initial.process_priority);
            }

            // Inicia runtime de áudio em tempo real (10 ms DSP + captura isolada por aplicativo)
            engine.audio_runtime.start(&initial.audio_mixer);

            // Inicializa servidor obs-websocket v5 se habilitado nas configurações
            let eng_obs = engine.clone();
            tokio::spawn(async move {
                eng_obs.reconcile_obs_ws().await;
            });

            // Verificação automática não-bloqueante de novas versões no GitHub Releases
            let eng_upd = Arc::downgrade(&engine);
            let cancel_upd = engine.bg_cancel.clone();
            tokio::spawn(async move {
                tokio::select! {
                    _ = cancel_upd.cancelled() => return,
                    _ = tokio::time::sleep(Duration::from_secs(6)) => {}
                }
                let Some(eng) = eng_upd.upgrade() else {
                    return;
                };
                let cfg = eng.store.snapshot().updater;
                if !cfg.auto_check {
                    return;
                }
                let eng_ev = eng.clone();
                let st = eng
                    .updater
                    .check(cfg.include_prereleases, move |s| {
                        eng_ev.emit_serializable("updater:status", s);
                    })
                    .await;
                if cfg.auto_download
                    && st.state == UpdateState::Available
                    && st.asset.is_some()
                    && st.latest_version.as_deref() != cfg.skipped_version.as_deref()
                {
                    let eng_dl = eng.clone();
                    let _ = eng
                        .updater
                        .download(move |s| {
                            eng_dl.emit_serializable("updater:status", s);
                        })
                        .await;
                }
            });
        }

        // Encaminha eventos do MultiChatHub para o barramento unificado
        let mut chat_rx = engine.multichat.subscribe();
        let eng_chat = Arc::downgrade(&engine);
        let cancel_chat = engine.bg_cancel.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = cancel_chat.cancelled() => break,
                    item = chat_rx.recv() => match item {
                        Ok(ev) => {
                            if let Some(eng) = eng_chat.upgrade() {
                                eng.emit_serializable("chat:event", &ev);
                                eng.emit_serializable("multichat:event", &ev);
                            } else {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        });

        // Configura multichat inicial se já houver canais salvos
        let chat_cfg = initial.chat.clone();
        let linked_login = initial
            .destinations
            .iter()
            .find(|d| d.platform == PlatformId::Twitch)
            .and_then(|d| d.account.as_ref())
            .map(|a| a.login.clone());
        let hub_init = engine.multichat.clone();
        tokio::spawn(async move {
            hub_init
                .configure(&chat_cfg, linked_login.as_deref(), false)
                .await;
        });

        // Loop periódico leve: VU meters (25 Hz) e telemetria real + ABR (1 Hz)
        let eng_bg = Arc::downgrade(&engine);
        let cancel_bg = engine.bg_cancel.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(40));
            let mut counter = 0u32;
            let mut was_live = false;
            loop {
                tokio::select! {
                    _ = cancel_bg.cancelled() => break,
                    _ = tick.tick() => {}
                }
                let Some(eng) = eng_bg.upgrade() else {
                    break;
                };
                if eng.evt_tx.receiver_count() == 0 {
                    continue;
                }
                let levels = {
                    let mixer = eng.audio_mixer.lock().unwrap_or_else(|e| e.into_inner());
                    mixer.read_levels()
                };
                eng.emit_serializable("audio:levels", &levels);

                counter = counter.wrapping_add(1);
                if counter.is_multiple_of(25) {
                    let stats = eng.collect_telemetry().await;
                    eng.emit_serializable("telemetry:stats", &stats);
                    let (abr, live_status) = {
                        let ms = eng.multistream.lock().await;
                        let st = ms.engine_status();
                        // Mais uma vez ao cair: quando as tentativas acabam ninguém pede para parar,
                        // e a interface ficava em "ao vivo" sem transmissão.
                        let changed = std::mem::replace(&mut was_live, st.active) != st.active;
                        let send = st.active || changed;
                        (ms.abr_telemetry(), send.then_some(st))
                    };
                    if !abr.is_empty() {
                        eng.emit_serializable("abr:telemetry", &abr);
                    }
                    // Push de status a 1 Hz enquanto há live/gravação: a UI nativa não precisa
                    // mais consultar o motor a cada 2 s para cronômetros e bitrate.
                    if let Some(st) = live_status {
                        eng.emit_serializable("multistream:status", &st);
                    }
                    // Gravação cujo FFmpeg morreu: encerra e mostra o motivo agora, em vez de
                    // seguir contando o tempo até a pessoa parar.
                    let died = eng.native_recorder.try_lock().is_ok_and(|r| r.has_died());
                    if died {
                        eng.stop_recording().await;
                    }
                    let rec = eng.recorder_status_snapshot().await;
                    if rec.recording || rec.replayBufferActive {
                        eng.emit_serializable("recorder:status", &rec);
                    }
                }
            }
        });

        Self::start_scripts(&engine);
        // Plugins WASM: ponte de comandos (import `call`) e carga dos plugins ativados.
        if spawn_os_daemons {
            let host = Arc::clone(crate::plugins::host());
            host.set_bridge(Arc::new(EngineBridge {
                engine: Arc::downgrade(&engine),
                handle: tokio::runtime::Handle::try_current().ok(),
            }));
            let cfg = engine.store.snapshot().plugins.plugins;
            let _ = std::thread::Builder::new()
                .name("plugins-carga".into())
                .spawn(move || host.restore(&cfg));
        }

        engine
    }

    /// Inicia a thread de scripts e a ponte que encaminha eventos do barramento para eles.
    fn start_scripts(engine: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let live = Arc::new(AtomicBool::new(false));
        let recording = Arc::new(AtomicBool::new(false));
        let backend = Arc::new(EngineScriptBackend {
            engine: Arc::downgrade(engine),
            store: engine.store.clone(),
            handle,
            live: live.clone(),
            recording: recording.clone(),
        });
        let data_dir = engine
            .store
            .path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join("script-data");
        let host = crate::scripts::ScriptHost::spawn(backend, data_dir);
        host.sync(engine.store.snapshot().scripts.scripts);
        let _ = engine.scripts.set(host);

        let mut rx = engine.subscribe();
        let weak = Arc::downgrade(engine);
        let cancel = engine.bg_cancel.clone();
        tokio::spawn(async move {
            let mut mapper = crate::scripts::ScriptEventMapper::default();
            loop {
                tokio::select! {
                    _ = cancel.cancelled() => break,
                    item = rx.recv() => match item {
                        Ok(ev) => {
                            match ev.event.as_str() {
                                "multistream:status" => live.store(
                                    ev.payload.get("active").and_then(Value::as_bool).unwrap_or(false),
                                    Ordering::Relaxed,
                                ),
                                "recorder:status" => recording.store(
                                    ev.payload.get("recording").and_then(Value::as_bool).unwrap_or(false),
                                    Ordering::Relaxed,
                                ),
                                _ => {}
                            }
                            let events = mapper.map(&ev.event, &ev.payload);
                            if events.is_empty() {
                                continue;
                            }
                            let Some(eng) = weak.upgrade() else { break };
                            if let Some(host) = eng.scripts.get() {
                                for event in events {
                                    host.send_event(event);
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        });
    }

    /// Estado dos scripts para a interface (lido direto da thread de scripts).
    pub fn scripts_status(&self) -> Vec<crate::scripts::ScriptStatus> {
        self.scripts.get().map(|h| h.statuses()).unwrap_or_default()
    }

    /// Linhas de log recentes de um script.
    pub fn scripts_log(&self, script_id: &str) -> Vec<String> {
        self.scripts
            .get()
            .map(|h| h.log_lines(script_id))
            .unwrap_or_default()
    }

    /// Comandos `scripts.*`: registro (lista persistida em `settings.scripts`) e recarga.
    async fn scripts_command(&self, method: &str, params: Value) -> Value {
        fn error(message: &str) -> Value {
            json!({ "ok": false, "error": message })
        }
        let id = params
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut list = self.store.snapshot().scripts.scripts;
        let Some(host) = self.scripts.get() else {
            return error("O motor de scripts não está disponível.");
        };
        match method {
            "scripts.list" => json!({ "ok": true, "scripts": self.scripts_status() }),
            "scripts.log" => json!({ "ok": true, "lines": self.scripts_log(&id) }),
            "scripts.add" => {
                let path = params
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let file = std::path::Path::new(&path);
                if path.is_empty() || !file.is_file() {
                    return error("Arquivo não encontrado.");
                }
                if file.extension().and_then(|e| e.to_str()) != Some("rhai") {
                    return error("O arquivo precisa ter a extensão .rhai.");
                }
                if list.iter().any(|e| e.path == path) {
                    return error("Este script já está na lista.");
                }
                let new_id = uuid::Uuid::new_v4().to_string();
                list.push(crate::protocol::ScriptEntry {
                    id: new_id.clone(),
                    path,
                    enabled: true,
                });
                self.save_scripts(list).await;
                json!({ "ok": true, "id": new_id })
            }
            "scripts.remove" => {
                let before = list.len();
                list.retain(|e| e.id != id);
                if list.len() == before {
                    return error("Script não encontrado.");
                }
                self.save_scripts(list).await;
                json!({ "ok": true })
            }
            "scripts.enable" | "scripts.disable" => {
                let enabled = method == "scripts.enable";
                let Some(entry) = list.iter_mut().find(|e| e.id == id) else {
                    return error("Script não encontrado.");
                };
                entry.enabled = enabled;
                self.save_scripts(list).await;
                json!({ "ok": true })
            }
            "scripts.reload" => {
                if !list.iter().any(|e| e.id == id) {
                    return error("Script não encontrado.");
                }
                host.reload(&id);
                json!({ "ok": true })
            }
            _ => error("Método de script desconhecido."),
        }
    }

    /// Grava a lista de scripts nas configurações e a envia à thread de scripts.
    async fn save_scripts(&self, list: Vec<crate::protocol::ScriptEntry>) {
        self.apply_settings_patch_internal(json!({ "scripts": { "scripts": list.clone() } }))
            .await;
        if let Some(host) = self.scripts.get() {
            host.sync(list);
        }
    }

    /// Inicializa o pipeline GPU (DXGI Desktop Duplication + compositor `wgpu`) em uma thread
    /// `spawn_blocking` após a interface nativa já ter aberto sua janela/dispositivo gráfico.
    /// É idempotente e nunca gera pânico caso o driver gráfico falhe.
    pub fn init_gpu_pipeline_async(self: &Arc<Self>, rt: &tokio::runtime::Handle) {
        if self.gpu_pipeline_inited.swap(true, Ordering::SeqCst) {
            return;
        }
        let engine = self.clone();
        rt.spawn_blocking(move || {
            let gpu_cfg = engine.store.snapshot().gpu_pipeline;
            crate::startup_log::log_line(
                "gpu-bg",
                &format!(
                    "Inicializando pipeline GPU em background (zero_copy={}, prefer_wgpu={})",
                    gpu_cfg.zero_copy_enabled, gpu_cfg.prefer_wgpu
                ),
            );
            {
                let mut gc = engine
                    .gpu_capture
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                gc.apply_settings(gpu_cfg.clone());
            }
            if gpu_cfg.prefer_wgpu && gpu_cfg.zero_copy_enabled {
                let mut comp = engine
                    .compositor
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = comp.try_enable_gpu_backend();
            }
            let gpu_st = engine.gpu_pipeline_status();
            crate::startup_log::log_line(
                "gpu-bg",
                &format!(
                    "Pipeline GPU pronto: compositor={} captura={} adapter='{}' driver='{}'",
                    gpu_st.compositor_backend,
                    gpu_st.capture_backend,
                    gpu_st.adapter_name,
                    gpu_st.driver_info
                ),
            );
            engine.emit_serializable("gpu:status", &gpu_st);
        });
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RpcEvent> {
        self.evt_tx.subscribe()
    }

    pub fn emit(&self, event: &str, payload: Value) {
        let _ = self.evt_tx.send(RpcEvent {
            event: event.to_string(),
            payload: payload.clone(),
        });
        // Plugins WASM com permissão `events` (não bloqueante; sem plugins, custo zero).
        crate::plugins::forward_event(event, &payload);
        for obs_ev in translate_rpc_event(event, &payload) {
            // O status sai a cada segundo; o cliente OBS só quer saber quando algo muda.
            let kind = std::mem::discriminant(&obs_ev);
            let previous = self
                .last_obs_states
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(kind, obs_ev.clone());
            if previous.as_ref() != Some(&obs_ev) {
                let _ = self.obs_event_tx.send(obs_ev);
            }
        }
    }

    pub fn emit_serializable<T: Serialize>(&self, event: &str, payload: &T) {
        if let Ok(val) = serde_json::to_value(payload) {
            self.emit(event, val);
        }
    }

    pub fn emit_obs_event(&self, ev: ObsEvent) {
        let _ = self.obs_event_tx.send(ev);
    }

    /// Garante que o servidor `obs-websocket` v5 reflita o estado atual de `external_control`.
    pub async fn reconcile_obs_ws(self: &Arc<Self>) -> ExternalControlStatus {
        let settings = self.store.snapshot();
        let ext = settings.external_control;
        let password = self.store.get_secret(&obs_ws_password_secret());

        let mut guard = self.obs_ws.lock().await;
        if guard.is_none() {
            let mut handle = ObsWsServerHandle::new(self.clone());
            handle.set_rpc_info(RUST_RPC_PORT, self.rpc_clients.clone());
            *guard = Some(handle);
        }
        let handle = guard.as_mut().unwrap();
        let status = if ext.obs_ws_enabled {
            let cfg = ObsWsConfig::from_settings(&ext, password);
            handle.restart(cfg).await
        } else {
            handle.stop().await;
            handle.status()
        };
        drop(guard);
        self.emit_serializable("external-control:status", &status);
        status
    }

    pub async fn external_control_status(self: &Arc<Self>) -> ExternalControlStatus {
        let guard = self.obs_ws.lock().await;
        if let Some(ref handle) = *guard {
            handle.status()
        } else {
            let ext = self.store.snapshot().external_control;
            ExternalControlStatus {
                obs_ws_running: false,
                obs_ws_port: ext.obs_ws_port,
                obs_ws_clients: 0,
                rpc_ws_port: RUST_RPC_PORT,
                rpc_ws_clients: self.rpc_clients.load(Ordering::Relaxed),
                error: None,
            }
        }
    }

    pub fn gpu_pipeline_status(&self) -> GpuPipelineStatus {
        let (backend, adapter, driver) = self
            .compositor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .backend_info();
        self.gpu_capture
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status(&backend, &adapter, &driver)
    }

    /// Status do gravador para a UI: o Replay Buffer (`RecorderEngine`) com a gravação nativa
    /// sobreposta quando ela está ativa.
    pub async fn recorder_status_snapshot(&self) -> crate::protocol::RecorderStatus {
        let mut st = self
            .recorder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status();
        let native = self.native_recorder.lock().await.status();
        if native.recording {
            st.recording = true;
            st.paused = native.paused;
            st.recordingPath = native.path.map(|p| p.to_string_lossy().into_owned());
            st.recordingDurationSec = native.elapsed_sec;
        }
        st
    }

    /// Avisa que o encoder pedido não abriu e outro está em uso.
    fn encoder_notice(&self, message: &str) {
        self.emit_serializable(
            "recorder:notice",
            &RecorderNotice {
                message: message.to_string(),
                is_error: true,
                path: String::new(),
            },
        );
    }

    fn recorder_error(&self, message: &str, path: String) {
        self.emit_serializable(
            "recorder:notice",
            &RecorderNotice {
                message: message.to_string(),
                is_error: true,
                path,
            },
        );
    }

    /// Inicia a transmissão para os destinos configurados e, se pedido em Saída, a gravação junto.
    pub(crate) async fn start_streaming(
        &self,
        video: crate::protocol::VideoSettings,
    ) -> Result<MultistreamEngineStatus, (MultistreamEngineStatus, String)> {
        let settings = self.store.snapshot();
        let dests_with_keys: Vec<(Destination, Option<String>)> = settings
            .destinations
            .into_iter()
            .map(|d| {
                let key = self.store.destination_stream_key(&d.id);
                (d, key)
            })
            .collect();
        let res = self
            .multistream
            .lock()
            .await
            .start_destinations(&dests_with_keys, video, settings.ffmpeg_path)
            .await;
        match res {
            Ok(status) => {
                if let Some(notice) = self.multistream.lock().await.take_encoder_notice() {
                    self.encoder_notice(&notice);
                }
                self.reconcile_audio_feeds().await;
                self.emit_serializable("multistream:status", &status);
                if settings.recording.auto_record_on_stream
                    && !self.native_recorder.lock().await.is_active()
                    && self.start_recording().await.is_ok()
                {
                    self.recording_follows_stream.store(true, Ordering::Release);
                }
                Ok(status)
            }
            Err(error) => {
                let status = self.multistream.lock().await.engine_status();
                self.emit_serializable("multistream:status", &status);
                Err((status, error))
            }
        }
    }

    /// Encerra a transmissão. A gravação iniciada junto com ela para também, a menos que o
    /// usuário tenha pedido para continuar.
    pub(crate) async fn stop_streaming(&self) -> MultistreamEngineStatus {
        let status = {
            let mut ms = self.multistream.lock().await;
            let _ = ms.stop_async().await;
            ms.engine_status()
        };
        self.emit_serializable("multistream:status", &status);
        let keep = self.store.snapshot().recording.keep_recording_after_stream;
        if self.recording_follows_stream.swap(false, Ordering::AcqRel) && !keep {
            let _ = self.stop_recording().await;
        }
        self.reconcile_audio_feeds().await;
        status
    }

    /// Inicia a gravação nativa. Falhas também viram aviso na interface.
    pub(crate) async fn start_recording(&self) -> Result<crate::protocol::RecorderStatus, String> {
        let started = match self.native_recording_config().await {
            Ok(cfg) => self.native_recorder.lock().await.start(cfg).await,
            Err(error) => Err(error),
        };
        if let Err(error) = started {
            self.recorder_error(&error, String::new());
            return Err(error);
        }
        self.reconcile_audio_feeds().await;
        let status = self.recorder_status_snapshot().await;
        self.emit_serializable("recorder:status", &status);
        Ok(status)
    }

    /// Encerra a gravação nativa e devolve o último arquivo (`None` se não havia gravação).
    pub(crate) async fn stop_recording(&self) -> Option<Result<PathBuf, String>> {
        self.recording_follows_stream
            .store(false, Ordering::Release);
        // O lock é solto antes de esperar o FFmpeg finalizar (até 15 s).
        let session = self.native_recorder.lock().await.take_session()?;
        let path = session.path();
        let status = self.recorder_status_snapshot().await;
        self.emit_serializable("recorder:status", &status);
        let files = match session.finish().await {
            Ok(files) => files,
            Err(message) => {
                self.recorder_error(&message, path.to_string_lossy().into_owned());
                let status = self.recorder_status_snapshot().await;
                self.emit_serializable("recorder:status", &status);
                return Some(Err(message));
            }
        };
        let final_path = files.last().cloned().unwrap_or(path);
        let name = final_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let message = if files.len() > 1 {
            format!("Gravação salva em {name} ({} arquivos)", files.len())
        } else {
            format!("Gravação salva em {name}")
        };
        self.emit_serializable(
            "recorder:notice",
            &RecorderNotice {
                message,
                is_error: false,
                path: final_path.to_string_lossy().into_owned(),
            },
        );
        let status = self.recorder_status_snapshot().await;
        self.emit_serializable("recorder:status", &status);
        Some(Ok(final_path))
    }

    /// Liga e desliga as tarefas de encaminhamento de áudio conforme a gravação e a transmissão
    /// precisam de cada faixa. Faixa sem uso não é mais mixada (sem custo de CPU).
    pub async fn reconcile_audio_feeds(&self) {
        let rec_mask = self.native_recorder.lock().await.audio_track_mask();
        let (stream_mask, stream_track) = {
            let ms = self.multistream.lock().await;
            if ms.is_native_mode() && ms.engine_status().active {
                let track = self
                    .store
                    .snapshot()
                    .stream_encoder
                    .audio_track
                    .clamp(1, AUDIO_TRACKS as u8);
                (1u8 << (track - 1), track)
            } else {
                (0, 1)
            }
        };
        self.stream_audio_track
            .store(stream_track, Ordering::Relaxed);

        let wanted = rec_mask | stream_mask;
        let mut feeds = self.audio_feeds.lock().unwrap_or_else(|e| e.into_inner());
        for (slot, feed) in feeds.iter_mut().enumerate() {
            let track = slot as u8 + 1;
            let needed = wanted & (1 << slot) != 0;
            match (needed, feed.is_some()) {
                (true, false) => {
                    let cancel = CancellationToken::new();
                    spawn_track_feed(
                        track,
                        self.audio_runtime.subscribe_track_pcm(track),
                        cancel.clone(),
                        self.recorder_tap.clone(),
                        self.stream_tap.clone(),
                        self.stream_audio_track.clone(),
                    );
                    *feed = Some(cancel);
                }
                (false, true) => {
                    if let Some(cancel) = feed.take() {
                        cancel.cancel();
                    }
                }
                _ => {}
            }
        }
    }

    /// Liga, desliga ou reinicia as saídas NDI conforme `AppSettings.ndi`.
    pub fn apply_ndi_settings(&self) {
        let cfg = self.store.snapshot().ndi.clone();
        self.ndi_outputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .apply(&cfg, &self.audio_runtime);
    }

    /// Encerra todas as tarefas de encaminhamento de áudio (desligamento do aplicativo).
    fn stop_audio_feeds(&self) {
        let mut feeds = self.audio_feeds.lock().unwrap_or_else(|e| e.into_inner());
        for feed in feeds.iter_mut() {
            if let Some(cancel) = feed.take() {
                cancel.cancel();
            }
        }
    }

    /// Dimensões e fps atuais para uma nova gravação nativa, com o encoder já detectado.
    async fn native_recording_config(&self) -> Result<NativeRecorderConfig, String> {
        let snap = self.store.snapshot();
        let (width, height) = {
            let comp = self.compositor.lock().unwrap_or_else(|e| e.into_inner());
            (comp.program.width, comp.program.height)
        };
        let detected = {
            let mut ms = self.multistream.lock().await;
            // Mesmo FFmpeg que a gravação vai usar (caminho customizado das Configurações).
            ms.set_ffmpeg_path(snap.ffmpeg_path.clone());
            if ms.detected_encoder().is_empty() || ms.detected_encoder() == "nenhum" {
                ms.refresh_probe().await;
            }
            ms.detected_encoder().to_string()
        };
        let encoder = if snap.recording.use_stream_encoder {
            snap.stream_encoder.clone()
        } else {
            snap.recording.encoder.clone()
        };
        // Confere o encoder antes: uma opção recusada pela placa só aparecia ao parar a gravação.
        let (encoder, detected) = if snap.recording.format == crate::protocol::RecordingFormat::Webm
        {
            (encoder, detected)
        } else {
            let choice = crate::encoder::choose_working_encoder(
                &crate::multistream::resolve_ffmpeg_bin(snap.ffmpeg_path.as_deref()),
                &encoder,
                &detected,
                (width, height),
                &snap.video,
                encoder.bitrate_kbps.max(500),
            )
            .await;
            if let Some(notice) = &choice.notice {
                self.encoder_notice(notice);
            }
            (choice.settings, choice.detected)
        };
        let output_dir = self
            .recorder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .recording_dir()
            .to_path_buf();
        // Limite mínimo de 10 MB: uma divisão menor abriria arquivo novo a cada poucos segundos.
        let split_mb = snap.recording.split_mb;
        let split_bytes = if split_mb == 0 {
            0
        } else {
            u64::from(split_mb.max(10)) * 1024 * 1024
        };
        Ok(NativeRecorderConfig {
            output_dir,
            format: snap.recording.format,
            encoder,
            detected_encoder: detected,
            ffmpeg_path: snap.ffmpeg_path.clone(),
            width,
            height,
            video: snap.video.clone(),
            filename_pattern: snap.recording.filename_pattern.clone(),
            split_secs: u64::from(snap.recording.split_minutes) * 60,
            split_bytes,
            audio_tracks: snap.recording.audio_tracks,
            audio_output: snap.audio_output.clone(),
        })
    }

    /// Resolução base travada: transmissão, gravação ou câmera virtual em uso.
    pub fn canvas_locked(&self) -> bool {
        let vcam_active = self
            .virtual_cam
            .lock()
            .map(|v| v.status().active)
            .unwrap_or(false);
        self.is_busy() || vcam_active
    }

    pub fn is_busy(&self) -> bool {
        let rec_active = self
            .recorder
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .status()
            .recording;
        let native_rec_active = self
            .native_recorder
            .try_lock()
            .map(|r| r.is_active())
            .unwrap_or(false);
        let ms_active = self
            .multistream
            .try_lock()
            .map(|m| m.engine_status().active)
            .unwrap_or(false);
        rec_active || native_rec_active || ms_active
    }

    pub async fn collect_telemetry(&self) -> TelemetryStats {
        let settings = self.store.snapshot();
        let (prog, encoder, ffmpeg_found, (abr_active, abr_target_kbps, abr_congestion)) = {
            let ms = self.multistream.lock().await;
            let st = ms.engine_status();
            (
                ms.telemetry_snapshot(),
                st.encoder,
                st.ffmpeg_found,
                ms.abr_summary(),
            )
        };
        let comp_tel = self
            .compositor
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .telemetry();
        let gpu_st = self.gpu_pipeline_status();
        let rec_status = self.recorder_status_snapshot().await;
        let muted_speaking = self
            .audio_mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_mic_muted_speaking();
        let vcam_active = self
            .virtual_cam
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_active();
        let obs_clients = self
            .obs_ws
            .try_lock()
            .ok()
            .and_then(|g| g.as_ref().map(|h| h.status().obs_ws_clients))
            .unwrap_or(0);
        let rpc_clients = self.rpc_clients.load(Ordering::Relaxed);

        let compositor_fps = if comp_tel.compositor_fps > 0.0 {
            comp_tel.compositor_fps
        } else {
            prog.fps
        };

        TelemetryStats {
            compositor_fps,
            target_fps: settings.studio.fps,
            render_ms_p95: comp_tel.render_ms_p95,
            dropped_frames: comp_tel.dropped_frames.saturating_add(prog.dropped_frames),
            encode_bitrate_kbps: prog.bitrate_kbps,
            encoder: encoder.clone(),
            cpu_fallback: ffmpeg_found && encoder == "libx264",
            mic_muted_speaking: muted_speaking,
            replay_buffered_seconds: rec_status.replayBufferedSeconds,
            zero_copy_active: gpu_st.zero_copy_active,
            compositor_backend: gpu_st.compositor_backend,
            abr_active,
            abr_target_bitrate_kbps: abr_target_kbps,
            abr_congestion_level: abr_congestion,
            virtual_cam_active: vcam_active,
            external_clients: obs_clients.saturating_add(rpc_clients),
            audio_runtime_active: self.audio_runtime.is_active(),
        }
    }

    fn linked_twitch(&self, settings: &AppSettings) -> Option<Destination> {
        settings
            .destinations
            .iter()
            .find(|d| d.platform == PlatformId::Twitch && d.account.is_some())
            .cloned()
    }

    /// Importação do OBS: `preview` só calcula o plano; `apply` grava cenas, áudio e perfil
    /// pelo mesmo caminho de `settings.set` (com `settings:changed`).
    async fn obs_import_run(&self, params: &Value, apply: bool) -> Value {
        let req = match crate::obs_import::ImportRequest::from_json(params) {
            Ok(r) => r,
            Err(e) => return json!({ "ok": false, "error": e }),
        };
        let prev = self.store.snapshot();
        let base = (prev.video.base_width, prev.video.base_height);
        let mut plan = match crate::obs_import::build_plan(&req, base) {
            Ok(p) => p,
            Err(e) => return json!({ "ok": false, "error": e }),
        };
        if !apply {
            return json!({ "ok": true, "summary": plan.summary, "warnings": plan.warnings });
        }
        // Com transmissão/gravação ativas, o canvas base não pode mudar: o restante entra.
        if self.canvas_locked() {
            if let Some(video) = plan.patch.get_mut("video").and_then(Value::as_object_mut) {
                if video.remove("baseWidth").is_some() | video.remove("baseHeight").is_some() {
                    plan.warnings.push(
                        "resolução base do perfil não aplicada: pare a transmissão e a gravação para trocá-la."
                            .into(),
                    );
                }
            }
        }
        if let Some(dest) = plan.destination.as_ref() {
            let mut list = prev.destinations.clone();
            let mut dest = dest.clone();
            dest.has_key = plan.stream_key.is_some();
            dest.enabled = dest.has_key;
            list.retain(|d| d.server != dest.server);
            list.push(dest);
            plan.patch["destinations"] = serde_json::to_value(&list).unwrap_or(Value::Null);
        }
        // A chave vai ao cofre antes do patch: se o cofre falhar, nada é aplicado pela metade.
        if let (Some(dest), Some(key)) = (plan.destination.as_ref(), plan.stream_key.as_deref()) {
            if let Err(e) = self.store.set_secret(
                &stream_key_secret(&self.store.active_profile_id(), &dest.id),
                Some(key),
            ) {
                return json!({ "ok": false, "error": e });
            }
        }
        let _ = self.apply_settings_patch_internal(plan.patch.clone()).await;
        json!({ "ok": true, "summary": plan.summary, "warnings": plan.warnings })
    }

    /// Aplica um patch parcial nas configurações, propaga mudanças para todos os
    /// subsistemas nativos (áudio, compositor/transições, GPU zero-copy, ABR, câmera virtual,
    /// hotkeys, multichat) e emite `settings:changed` + diffs `ObsEvent`.
    pub(crate) async fn apply_settings_patch_internal(
        &self,
        patch: Value,
    ) -> (AppSettings, AppSettings) {
        let prev = self.store.snapshot();
        let next = self.store.apply_patch(patch);

        if next.preferred_interface != prev.preferred_interface {
            self.discovery
                .lock()
                .await
                .set_preferred_interface(next.preferred_interface.clone());
        }
        if next.process_priority != prev.process_priority {
            crate::priority::apply_process_priority(next.process_priority);
        }
        if next.recording_dir != prev.recording_dir {
            self.recorder
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_recording_dir(next.recording_dir.as_deref());
        }
        if next.ffmpeg_path != prev.ffmpeg_path {
            self.multistream
                .lock()
                .await
                .set_ffmpeg_path(next.ffmpeg_path.clone());
        }
        if next.stream_encoder != prev.stream_encoder {
            self.multistream
                .lock()
                .await
                .set_encoder_settings(next.stream_encoder.clone());
        }
        if next.audio_output.peak_meter != prev.audio_output.peak_meter {
            self.audio_mixer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_peak_meter(next.audio_output.peak_meter);
        }
        if next.audio_output != prev.audio_output {
            self.multistream
                .lock()
                .await
                .set_audio_output(next.audio_output.clone());
        }
        if serde_json::to_string(&next.audio_mixer).ok()
            != serde_json::to_string(&prev.audio_mixer).ok()
        {
            self.audio_mixer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .apply_settings(next.audio_mixer.clone());
            if self.audio_runtime.is_active() {
                self.audio_runtime.sync_channels(&next.audio_mixer);
            }
            self.rtc_host
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_party_voice_enabled(next.audio_mixer.party_voice_enabled);
        }
        if serde_json::to_string(&next.quality).ok() != serde_json::to_string(&prev.quality).ok() {
            self.rtc_host
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .update_settings(next.quality.clone());
        }
        if serde_json::to_string(&next.studio).ok() != serde_json::to_string(&prev.studio).ok() {
            self.capture
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_fps(next.studio.fps);
            self.compositor
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .apply_settings(next.studio.clone());
        }
        if next.video.base_width != prev.video.base_width
            || next.video.base_height != prev.video.base_height
        {
            // Só chega aqui com o estúdio parado (ver `settings.set`): redimensiona os canvas.
            let (h, v) = canvas_sizes(&next.video);
            self.compositor
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .resize_canvas(h, v);
            self.multistream.lock().await.set_canvas_dimensions(h, v);
            self.virtual_cam
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .set_canvas_sizes(h, v);
        }
        if serde_json::to_string(&next.scenes).ok() != serde_json::to_string(&prev.scenes).ok() {
            let prog_scene = next
                .scenes
                .scenes
                .iter()
                .find(|s| s.id == next.scenes.active_scene_id)
                .cloned();
            let prev_scene = next
                .scenes
                .scenes
                .iter()
                .find(|s| s.id == next.scenes.preview_scene_id)
                .cloned();
            let mut comp = self.compositor.lock().unwrap_or_else(|e| e.into_inner());
            comp.set_scene_library(&next.scenes.scenes);
            comp.set_scenes_with_config(
                prog_scene,
                prev_scene,
                next.scenes.transition_type,
                next.scenes.transition_duration_ms,
                Some(next.scenes.custom_transition.clone()),
                now_ms(),
            );
        }
        if serde_json::to_string(&next.gpu_pipeline).ok()
            != serde_json::to_string(&prev.gpu_pipeline).ok()
        {
            self.gpu_capture
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .apply_settings(next.gpu_pipeline.clone());
            {
                let mut comp = self.compositor.lock().unwrap_or_else(|e| e.into_inner());
                if next.gpu_pipeline.prefer_wgpu && next.gpu_pipeline.zero_copy_enabled {
                    let _ = comp.try_enable_gpu_backend();
                } else {
                    comp.disable_gpu_backend();
                }
            }
            {
                let mut ms = self.multistream.lock().await;
                ms.set_native_mode(next.gpu_pipeline.native_encoder_pipe);
            }
            let gpu_st = self.gpu_pipeline_status();
            self.emit_serializable("gpu:status", &gpu_st);
        }
        if serde_json::to_string(&next.dynamic_bitrate).ok()
            != serde_json::to_string(&prev.dynamic_bitrate).ok()
        {
            self.multistream
                .lock()
                .await
                .set_dynamic_bitrate(next.dynamic_bitrate.clone());
        }
        if next.network != prev.network {
            self.multistream
                .lock()
                .await
                .set_network_settings(next.network.clone());
        }
        if serde_json::to_string(&next.virtual_camera).ok()
            != serde_json::to_string(&prev.virtual_camera).ok()
        {
            let vcam_st = {
                let mut vcam = self.virtual_cam.lock().unwrap_or_else(|e| e.into_inner());
                vcam.apply_settings(next.virtual_camera.clone());
                vcam.status()
            };
            self.emit_serializable("virtual-cam:status", &vcam_st);
        }
        if next.ndi != prev.ndi {
            self.apply_ndi_settings();
        }
        if serde_json::to_string(&next.hotkeys).ok() != serde_json::to_string(&prev.hotkeys).ok() {
            if let Some(hk) = self
                .hotkeys
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                hk.update_bindings(next.hotkeys.clone());
            }
        }
        if serde_json::to_string(&next.chat).ok() != serde_json::to_string(&prev.chat).ok() {
            let linked_login = self
                .linked_twitch(&next)
                .and_then(|d| d.account)
                .map(|a| a.login);
            self.multichat
                .configure(&next.chat, linked_login.as_deref(), false)
                .await;
        }

        for ev in translate_app_settings_diff(&prev, &next) {
            self.emit_obs_event(ev);
        }

        let val = serde_json::to_value(&next).unwrap_or(Value::Null);
        self.emit("settings:changed", val);
        (prev, next)
    }

    pub async fn handle_binary(&self, frame: &[u8]) {
        // Suporta o cabeçalho de 8 bytes do bridge.ts: [0x50, 0x43, kind, channel, len_le32, ...payload]
        if frame.len() >= 8 && frame[0] == 0x50 && frame[1] == 0x43 {
            let kind = frame[2];
            let channel = frame[3];
            let payload = &frame[8..];
            match kind {
                1 => {
                    let orient = if channel == 1 {
                        CanvasOrientation::Vertical
                    } else {
                        CanvasOrientation::Horizontal
                    };
                    self.multistream.lock().await.push_chunk(orient, payload);
                }
                2 => {
                    let mut rec = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
                    rec.push_media_chunk(payload);
                }
                // [width_le32, height_le32, ...bgra]
                4 if payload.len() >= 8 => {
                    let w = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                    let h = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                    let mut vcam = self.virtual_cam.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = vcam.push_frame_bgra(w, h, &payload[8..]);
                }
                _ => {}
            }
            return;
        }

        let Some((&tag, payload)) = frame.split_first() else {
            return;
        };
        match tag {
            BIN_TAG_MULTISTREAM_HORIZ => {
                self.multistream
                    .lock()
                    .await
                    .push_chunk(CanvasOrientation::Horizontal, payload);
            }
            BIN_TAG_MULTISTREAM_VERT => {
                self.multistream
                    .lock()
                    .await
                    .push_chunk(CanvasOrientation::Vertical, payload);
            }
            BIN_TAG_RECORDER_CHUNK => {
                let mut rec = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
                rec.push_media_chunk(payload);
            }
            BIN_TAG_VIRTUAL_CAM_FRAME => {
                if payload.len() >= 8 {
                    let w = u32::from_le_bytes(payload[0..4].try_into().unwrap());
                    let h = u32::from_le_bytes(payload[4..8].try_into().unwrap());
                    let mut vcam = self.virtual_cam.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = vcam.push_frame_bgra(w, h, &payload[8..]);
                }
            }
            BIN_TAG_AUDIO_PCM => {
                if payload.len() < 2 {
                    return;
                }
                let id_len = u16::from_be_bytes([payload[0], payload[1]]) as usize;
                if payload.len() < 2 + id_len {
                    return;
                }
                if let Ok(ch_id) = std::str::from_utf8(&payload[2..2 + id_len]) {
                    let pcm = &payload[2 + id_len..];
                    self.audio_mixer
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push_external_pcm_bytes(ch_id, pcm);
                }
            }
            _ => {}
        }
    }

    fn plugin_entry(&self, id: &str) -> Option<crate::protocol::PluginEntry> {
        self.store
            .snapshot()
            .plugins
            .plugins
            .into_iter()
            .find(|p| p.id == id)
    }

    fn plugin_save_entry(&self, entry: crate::protocol::PluginEntry) {
        let mut list = self.store.snapshot().plugins.plugins;
        match list.iter_mut().find(|p| p.id == entry.id) {
            Some(slot) => *slot = entry,
            None => list.push(entry),
        }
        self.store
            .apply_patch(json!({ "plugins": { "plugins": list } }));
    }

    /// Ativa (ou reinicia) um plugin em thread de bloqueio e grava a configuração resultante.
    /// Reaplica aos canais do mixer os filtros de plugin resolvidos (após ativar, desativar,
    /// remover ou recarregar plugins).
    fn refresh_audio_plugin_filters(&self) {
        self.audio_mixer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .refresh_plugin_filters();
    }

    async fn plugin_activate(
        &self,
        id: &str,
        granted: Vec<String>,
        settings: Value,
        remember_enabled: bool,
    ) -> Value {
        let host = Arc::clone(crate::plugins::host());
        let (i, g, s) = (id.to_string(), granted.clone(), settings.clone());
        let res = tokio::task::spawn_blocking(move || host.enable(&i, &g, &s))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        self.refresh_audio_plugin_filters();
        let mut entry = self.plugin_entry(id).unwrap_or_default();
        entry.id = id.to_string();
        entry.granted = granted;
        entry.settings = settings;
        match res {
            Ok(()) => {
                entry.enabled = true;
                self.plugin_save_entry(entry);
                json!({ "ok": true })
            }
            Err(error) => {
                if remember_enabled {
                    entry.enabled = false;
                    self.plugin_save_entry(entry);
                }
                json!({ "ok": false, "error": error })
            }
        }
    }

    pub async fn handle_command(self: &Arc<Self>, method: &str, params: Value) -> Value {
        match method {
            "app.info" | "app_info" => {
                let host = hostname::get()
                    .ok()
                    .and_then(|h| h.into_string().ok())
                    .unwrap_or_else(|| "PrismCast-PC".to_string());
                let (encoder, ffmpeg_found) = {
                    let mut ms = self.multistream.lock().await;
                    let probe = ms.refresh_probe().await;
                    (probe.encoder, probe.ffmpeg_found)
                };
                json!({
                    "name": "PrismCast Studio",
                    "version": env!("CARGO_PKG_VERSION"),
                    "hostname": host,
                    "isPackaged": !cfg!(debug_assertions),
                    "engine": "rust-native",
                    "hardwareEncoder": encoder,
                    "ffmpegFound": ffmpeg_found,
                })
            }
            "app_minimize"
            | "app_toggle_maximize"
            | "app_close"
            | "app_always_on_top"
            | "app_open_external"
            | "app_show_in_folder"
            | "chat_open_popout"
            | "chat_close_popout" => json!({ "ok": true }),
            "chat_is_popout_open" => Value::Bool(false),

            // ------------------------------------------------ Settings & Sistema
            "profiles.list" | "profiles_list" | "profiles.create" | "profiles_create"
            | "profiles.rename" | "profiles_rename" | "profiles.delete" | "profiles_delete"
            | "profiles.switch" | "profiles_switch" | "profiles.export" | "profiles_export"
            | "profiles.import" | "profiles_import" | "collections.list" | "collections_list"
            | "collections.create" | "collections_create" | "collections.rename"
            | "collections_rename" | "collections.delete" | "collections_delete"
            | "collections.switch" | "collections_switch" | "collections.export"
            | "collections_export" | "collections.import" | "collections_import" => {
                self.profile_command(method, params).await
            }
            "scripts.list" | "scripts.add" | "scripts.remove" | "scripts.enable"
            | "scripts.disable" | "scripts.reload" | "scripts.log" => {
                self.scripts_command(method, params).await
            }
            "settings.get" | "settings_get" => {
                serde_json::to_value(self.store.snapshot()).unwrap_or(Value::Null)
            }
            "settings.set" | "settings_set" => {
                let patch = params.get("patch").cloned().unwrap_or(params);
                if patch_changes_base_canvas(&patch) && self.canvas_locked() {
                    json!({
                        "ok": false,
                        "error": "Não é possível mudar a resolução base durante a transmissão ou gravação."
                    })
                } else {
                    let (prev, next) = self.apply_settings_patch_internal(patch).await;
                    if serde_json::to_string(&next.external_control).ok()
                        != serde_json::to_string(&prev.external_control).ok()
                    {
                        let _ = self.reconcile_obs_ws().await;
                    }
                    serde_json::to_value(&next).unwrap_or(Value::Null)
                }
            }
            "obs_import.scan" | "obs_import_scan" => {
                let dir = params
                    .get("dir")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let roots: Vec<std::path::PathBuf> = if dir.is_empty() {
                    crate::obs_import::find_obs_config_dirs()
                } else {
                    vec![std::path::PathBuf::from(dir)]
                };
                let entries: Vec<Value> = roots
                    .iter()
                    .map(|r| {
                        serde_json::to_value(crate::obs_import::scan_root(r)).unwrap_or(Value::Null)
                    })
                    .collect();
                json!({ "ok": true, "roots": entries })
            }
            "obs_import.preview" | "obs_import_preview" => {
                self.obs_import_run(&params, false).await
            }
            "obs_import.apply" | "obs_import_apply" => self.obs_import_run(&params, true).await,
            "hotkeys.conflicts" | "hotkeys_conflicts" => {
                let bindings: HotkeyBindings = params
                    .get("bindings")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .or_else(|| serde_json::from_value(params).ok())
                    .unwrap_or_else(|| self.store.snapshot().hotkeys);
                let conflicts: Vec<Value> = detect_conflicts(&bindings)
                    .into_iter()
                    .map(|c| {
                        json!({
                            "accelerator": c.accelerator,
                            "ids": c.ids,
                        })
                    })
                    .collect();
                json!(conflicts)
            }
            "net.interfaces" | "net_interfaces" => {
                let list = tokio::task::spawn_blocking(net::list_interfaces)
                    .await
                    .unwrap_or_default();
                serde_json::to_value(list).unwrap_or(json!([]))
            }
            "net.refreshInterfaces" | "net_refresh_interfaces" => {
                let list = tokio::task::spawn_blocking(|| {
                    net::invalidate_cache();
                    net::list_interfaces()
                })
                .await
                .unwrap_or_default();
                serde_json::to_value(list).unwrap_or(json!([]))
            }
            "firewall.status" | "firewall_status" => {
                let st = tokio::task::spawn_blocking(firewall::check_status).await;
                match st {
                    Ok(v) => serde_json::to_value(v).unwrap_or(Value::Null),
                    Err(_) => Value::Null,
                }
            }
            "firewall.authorize" | "firewall_authorize" => {
                let res = tokio::task::spawn_blocking(firewall::authorize).await;
                match res {
                    Ok(Ok(())) => json!({ "ok": true }),
                    Ok(Err(e)) => json!({ "ok": false, "error": e }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            }

            // ------------------------------------------------ Atualização Automática (GitHub Releases)
            "updater.status" | "updater_status" => {
                serde_json::to_value(self.updater.status()).unwrap_or(Value::Null)
            }
            "updater.check" | "updater_check" => {
                let include_pre = params
                    .get("includePrereleases")
                    .and_then(|v| v.as_bool())
                    .unwrap_or_else(|| self.store.snapshot().updater.include_prereleases);
                let eng = self.clone();
                let st = self
                    .updater
                    .check(include_pre, move |s| {
                        eng.emit_serializable("updater:status", s);
                    })
                    .await;
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            "updater.download" | "updater_download" => {
                let eng = self.clone();
                let st = self
                    .updater
                    .download(move |s| {
                        eng.emit_serializable("updater:status", s);
                    })
                    .await;
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            "updater.cancel" | "updater_cancel" => {
                let st = self.updater.cancel_download();
                self.emit_serializable("updater:status", &st);
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            "updater.install" | "updater_install" => {
                if self.is_busy() {
                    return json!({
                        "ok": false,
                        "shouldExit": false,
                        "error": "Encerre a transmissão ou gravação antes de instalar a atualização."
                    });
                }
                let eng = self.clone();
                let outcome = self.updater.install_prepared(move |s| {
                    eng.emit_serializable("updater:status", s);
                });
                json!({
                    "ok": outcome.ok,
                    "shouldExit": outcome.should_exit,
                    "message": outcome.message,
                    "error": if outcome.ok { Value::Null } else { Value::String(outcome.message.clone()) }
                })
            }

            // ------------------------------------------------ Kit de Widgets (sem JS/vm)
            "kit.load" | "kit_load" => {
                let path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let res = tokio::task::spawn_blocking(move || kit::load_kit(path.as_deref()))
                    .await
                    .ok()
                    .flatten();
                serde_json::to_value(res).unwrap_or(Value::Null)
            }
            "kit_pick_folder" | "files_pick_image" | "files_pick_html" | "files_pick_media" => {
                Value::Null
            }
            "files_read_image" | "files.readImage" => {
                let path = params.get("path").and_then(|v| v.as_str()).unwrap_or("");
                if path.is_empty() {
                    return Value::Null;
                }
                let p = PathBuf::from(path);
                let Ok(bytes) = std::fs::read(&p) else {
                    return Value::Null;
                };
                if bytes.len() > 24 * 1024 * 1024 {
                    return Value::Null;
                }
                let ext = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("png")
                    .to_ascii_lowercase();
                let mime = match ext.as_str() {
                    "jpg" | "jpeg" => "image/jpeg",
                    "webp" => "image/webp",
                    "gif" => "image/gif",
                    "svg" => "image/svg+xml",
                    _ => "image/png",
                };
                use base64::Engine as _;
                let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                Value::String(format!("data:{mime};base64,{b64}"))
            }
            "kit.readConfig" | "kit_read_config" => {
                let path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let res = tokio::task::spawn_blocking(move || kit::read_kit_config(&path))
                    .await
                    .ok()
                    .flatten();
                serde_json::to_value(res).unwrap_or(Value::Null)
            }
            "kit.writeConfig" | "kit_write_config" => {
                let path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let cfg_val = params.get("config").cloned().unwrap_or(Value::Null);
                let Ok(cfg) = serde_json::from_value::<KitConfig>(cfg_val) else {
                    return json!({ "ok": false, "error": "Configuração do kit inválida." });
                };
                match tokio::task::spawn_blocking(move || kit::write_kit_config(&path, &cfg)).await
                {
                    Ok(Ok(())) => json!({ "ok": true }),
                    Ok(Err(e)) => json!({ "ok": false, "error": e }),
                    Err(e) => json!({ "ok": false, "error": e.to_string() }),
                }
            }

            // ------------------------------------------------ Destinos & Twitch OAuth/Helix
            "destinations.setKey" | "dest_set_key" => {
                // `destinationId` é aceito como alias (a UI nativa usava esse nome).
                let id = params
                    .get("id")
                    .or_else(|| params.get("destinationId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let raw_key = params.get("key").and_then(|v| v.as_str()).unwrap_or("");
                let settings = self.store.snapshot();
                let Some(dest) = settings.destinations.iter().find(|d| d.id == id) else {
                    return json!({ "ok": false, "error": "Destino não encontrado." });
                };
                match validate_stream_key(dest.platform, raw_key) {
                    Err(e) => json!({ "ok": false, "error": e }),
                    Ok(None) => {
                        let pid = self.store.active_profile_id();
                        let _ = self.store.set_secret(&stream_key_secret(&pid, id), None);
                        let next = self.store.update_destination(id, |d| {
                            d.has_key = false;
                            d.enabled = false;
                        });
                        self.emit_serializable("settings:changed", &next);
                        json!({ "ok": true })
                    }
                    Ok(Some(clean_key)) => {
                        let pid = self.store.active_profile_id();
                        if let Err(e) = self
                            .store
                            .set_secret(&stream_key_secret(&pid, id), Some(&clean_key))
                        {
                            return json!({ "ok": false, "error": e });
                        }
                        let next = self.store.update_destination(id, |d| {
                            d.has_key = true;
                            d.enabled = true;
                        });
                        self.emit_serializable("settings:changed", &next);
                        json!({ "ok": true })
                    }
                }
            }
            "destinations.unlink" | "dest_unlink" => {
                let id = params.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let pid = self.store.active_profile_id();
                let _ = self.store.set_secret(&stream_key_secret(&pid, id), None);
                let _ = self.store.set_secret(&twitch_refresh_secret(id), None);
                self.twitch_api.clear_cached_token().await;
                let next = self.store.update_destination(id, |d| {
                    d.has_key = false;
                    d.enabled = false;
                    d.account = None;
                });
                self.emit_serializable("settings:changed", &next);
                json!({ "ok": true })
            }
            "destinations.remove" | "dest_remove" => {
                let id = params.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let is_custom = self
                    .store
                    .snapshot()
                    .destinations
                    .iter()
                    .any(|d| d.id == id && d.platform == PlatformId::Custom);
                if !is_custom {
                    return json!({ "ok": false, "error": "Só destinos RTMP personalizados podem ser removidos." });
                }
                match self.store.remove_destination(id) {
                    Some(next) => {
                        self.emit_serializable("settings:changed", &next);
                        json!({ "ok": true })
                    }
                    None => json!({ "ok": false, "error": "Destino não encontrado." }),
                }
            }
            "destinations.twitchLogin" | "dest_twitch_login" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("twitch-main")
                    .to_string();
                let custom_cid = self.store.snapshot().twitch_client_id;
                // A chave pertence ao perfil ativo no momento em que o login começou.
                let pid = self.store.active_profile_id();
                let eng = self.clone();
                tokio::spawn(async move {
                    let res = eng
                        .twitch_login
                        .start_device_login(&id, &custom_cid, |st| {
                            eng.emit_serializable("dest:twitch-state", &st);
                        })
                        .await;
                    if let Ok(outcome) = res {
                        let _ = eng
                            .store
                            .set_secret(&stream_key_secret(&pid, &id), Some(&outcome.stream_key));
                        if let Some(ref rt) = outcome.refresh_token {
                            let _ = eng.store.set_secret(&twitch_refresh_secret(&id), Some(rt));
                        }
                        eng.twitch_api
                            .remember_access_token(&id, &outcome.access_token, outcome.expires_in)
                            .await;
                        let next = eng.store.update_destination(&id, |d| {
                            d.has_key = true;
                            d.enabled = true;
                            d.account = Some(outcome.account.clone());
                            d.name = "Twitch".to_string();
                        });
                        eng.emit_serializable("settings:changed", &next);
                    }
                });
                json!({ "ok": true })
            }
            "destinations.twitchCancel" | "dest_twitch_cancel" => {
                self.twitch_login.cancel_device_login().await;
                self.emit_serializable("dest:twitch-state", &TwitchLoginState::Idle);
                json!({ "ok": true })
            }
            "twitch.capabilities" | "twitch_capabilities" => {
                let settings = self.store.snapshot();
                let caps = TwitchApi::capabilities(
                    self.linked_twitch(&settings)
                        .and_then(|d| d.account)
                        .as_ref(),
                );
                serde_json::to_value(caps).unwrap_or(Value::Null)
            }
            "twitch.getChannelInfo" | "twitch_get_info" => {
                let settings = self.store.snapshot();
                let Some(dest) = self.linked_twitch(&settings) else {
                    return Value::Null;
                };
                let Some(acc) = dest.account.as_ref() else {
                    return Value::Null;
                };
                let info = self
                    .twitch_api
                    .get_channel_info(&dest.id, acc, &settings.twitch_client_id)
                    .await
                    .ok()
                    .flatten();
                serde_json::to_value(info).unwrap_or(Value::Null)
            }
            "twitch.updateChannelInfo" | "twitch_update_info" => {
                let settings = self.store.snapshot();
                let Some(dest) = self.linked_twitch(&settings) else {
                    return json!({ "ok": false, "error": "Entre com a Twitch em Destinos.", "needsRelogin": true });
                };
                let Some(acc) = dest.account.as_ref() else {
                    return json!({ "ok": false, "error": "Entre com a Twitch em Destinos.", "needsRelogin": true });
                };
                let info_val = params.get("info").cloned().unwrap_or(params);
                let info = serde_json::from_value::<LiveInfo>(info_val).unwrap_or_default();
                let res = self
                    .twitch_api
                    .update_channel_info(&dest.id, acc, &info, &settings.twitch_client_id)
                    .await;
                serde_json::to_value(res).unwrap_or(Value::Null)
            }
            "twitch.searchCategories" | "twitch_search_categories" => {
                let query = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
                let settings = self.store.snapshot();
                let Some(dest) = self.linked_twitch(&settings) else {
                    return json!([]);
                };
                let cats = self
                    .twitch_api
                    .search_categories(&dest.id, query, &settings.twitch_client_id)
                    .await;
                serde_json::to_value(cats).unwrap_or(json!([]))
            }
            "twitch.sendChat" | "twitch_send_chat" => {
                let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let target_channel = params.get("channel").and_then(|v| v.as_str()).unwrap_or("");
                let settings = self.store.snapshot();
                let Some(dest) = self.linked_twitch(&settings) else {
                    return json!({ "ok": false, "error": "Entre com a Twitch em Destinos.", "needsRelogin": true });
                };
                let Some(acc) = dest.account.as_ref() else {
                    return json!({ "ok": false, "error": "Entre com a Twitch em Destinos.", "needsRelogin": true });
                };
                let channel = if target_channel.trim().is_empty() {
                    settings.chat.channel.as_str()
                } else {
                    target_channel
                };
                let res = self
                    .twitch_api
                    .send_chat(&dest.id, acc, channel, text, &settings.twitch_client_id)
                    .await;
                serde_json::to_value(res).unwrap_or(Value::Null)
            }

            // ------------------------------------------------ Multichat
            "chat.multichatStatus" | "multichat_status" => {
                let st = self.multichat.status().await;
                serde_json::to_value(st).unwrap_or(json!([]))
            }
            "chat.multichatSnapshot" | "multichat_snapshot" => {
                let msgs = self.multichat.snapshot_messages().await;
                serde_json::to_value(msgs).unwrap_or(json!([]))
            }
            "chat.reconnectMultichat" | "multichat_reconnect" => {
                let settings = self.store.snapshot();
                let linked_login = self
                    .linked_twitch(&settings)
                    .and_then(|d| d.account)
                    .map(|a| a.login);
                self.multichat
                    .configure(&settings.chat, linked_login.as_deref(), true)
                    .await;
                json!({ "ok": true })
            }

            // ------------------------------------------------ Áudio nativo
            "audio.listApps" | "audio_list_apps" => {
                let apps = tokio::task::spawn_blocking(AudioMixerEngine::list_audio_apps)
                    .await
                    .unwrap_or_default();
                serde_json::to_value(apps).unwrap_or(json!([]))
            }
            "audio.appForWindow" | "audio_app_for_window" => {
                let src_id = params
                    .get("captureId")
                    .or_else(|| params.get("sourceId"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let app = tokio::task::spawn_blocking(move || {
                    let apps = AudioMixerEngine::list_audio_apps();
                    apps.into_iter().find(|a| {
                        src_id.contains(&a.pid.to_string())
                            || (a.hwnd != 0 && src_id.contains(&a.hwnd.to_string()))
                            || (!a.exe.is_empty()
                                && src_id
                                    .to_ascii_lowercase()
                                    .contains(&a.exe.to_ascii_lowercase()))
                    })
                })
                .await
                .ok()
                .flatten();
                serde_json::to_value(app).unwrap_or(Value::Null)
            }
            "audio.sync" | "audio_sync" => {
                let settings = self.store.snapshot();
                if self.audio_runtime.is_active() {
                    self.audio_runtime.sync_channels(&settings.audio_mixer);
                }
                let st = self
                    .audio_mixer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .statuses();
                self.emit_serializable("audio:status", &st);
                json!({ "ok": true })
            }
            "audio.listDevices" | "audio_list_devices" => {
                let devs = tokio::task::spawn_blocking(AudioMixerEngine::list_devices)
                    .await
                    .unwrap_or_default();
                let list: Vec<Value> = devs
                    .into_iter()
                    .map(|d| {
                        json!({
                            "id": d.id,
                            "name": d.name,
                            "kind": d.kind,
                            "isDefault": d.is_default,
                        })
                    })
                    .collect();
                json!(list)
            }
            "audio.levels" | "audio_levels" => {
                let levels = self
                    .audio_mixer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .read_levels();
                serde_json::to_value(levels).unwrap_or(json!([]))
            }
            "audio.statuses" | "audio_statuses" => {
                let st = self
                    .audio_mixer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .statuses();
                serde_json::to_value(st).unwrap_or(json!([]))
            }
            "audio.setSceneMics" | "audio_set_scene_mics" => {
                let live: Vec<String> = params
                    .get("live")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                let used: Vec<String> = params
                    .get("used")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                    .unwrap_or_default();
                self.audio_mixer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .set_scene_mics(live, used);
                json!({ "ok": true })
            }
            "audio.setChannelMute" | "audio_set_channel_mute" => {
                let id = params
                    .get("channelId")
                    .or_else(|| params.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let muted = params
                    .get("muted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut channels = self.store.snapshot().audio_mixer.channels;
                if let Some(ch) = channels
                    .iter_mut()
                    .find(|c| c.id == id || c.name.eq_ignore_ascii_case(id))
                {
                    ch.muted = muted;
                    let _ = self
                        .apply_settings_patch_internal(
                            json!({ "audioMixer": { "channels": channels } }),
                        )
                        .await;
                    json!({ "ok": true })
                } else {
                    json!({ "ok": false, "error": format!("Canal de áudio '{id}' não encontrado.") })
                }
            }
            "audio.setChannelVolume" | "audio_set_channel_volume" => {
                let id = params
                    .get("channelId")
                    .or_else(|| params.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let volume_db = params
                    .get("volumeDb")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0) as f32;
                let mut channels = self.store.snapshot().audio_mixer.channels;
                if let Some(ch) = channels
                    .iter_mut()
                    .find(|c| c.id == id || c.name.eq_ignore_ascii_case(id))
                {
                    ch.volume_db = volume_db.clamp(MIN_DB, MAX_DB);
                    let _ = self
                        .apply_settings_patch_internal(
                            json!({ "audioMixer": { "channels": channels } }),
                        )
                        .await;
                    json!({ "ok": true })
                } else {
                    json!({ "ok": false, "error": format!("Canal de áudio '{id}' não encontrado.") })
                }
            }

            // ------------------------------------------------ Plugins WASM (Fase 5)
            "plugins.list" => {
                let host = crate::plugins::host();
                host.rescan();
                let cfg = self.store.snapshot().plugins.plugins;
                json!({ "ok": true, "plugins": host.views(&cfg), "dir": host.base_dir() })
            }
            "plugins.install" => {
                let path = params
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if path.is_empty() {
                    return json!({ "ok": false, "error": "Caminho do plugin não informado." });
                }
                let host = Arc::clone(crate::plugins::host());
                let res =
                    tokio::task::spawn_blocking(move || host.install(std::path::Path::new(&path)))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()));
                match res {
                    Ok(m) => json!({ "ok": true, "id": m.id }),
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            }
            "plugins.enable" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let granted: Vec<String> = params
                    .get("granted")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect()
                    })
                    .unwrap_or_default();
                let settings = params
                    .get("settings")
                    .cloned()
                    .or_else(|| self.plugin_entry(&id).map(|p| p.settings))
                    .unwrap_or_else(|| json!({}));
                self.plugin_activate(&id, granted, settings, true).await
            }
            "plugins.disable" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                crate::plugins::host().disable(&id);
                self.refresh_audio_plugin_filters();
                let mut entry = self.plugin_entry(&id).unwrap_or_default();
                entry.id = id.clone();
                entry.enabled = false;
                self.plugin_save_entry(entry);
                json!({ "ok": true })
            }
            "plugins.remove" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                match crate::plugins::host().remove(&id) {
                    Ok(()) => {
                        self.refresh_audio_plugin_filters();
                        let mut list = self.store.snapshot().plugins.plugins;
                        list.retain(|p| p.id != id);
                        self.store
                            .apply_patch(json!({ "plugins": { "plugins": list } }));
                        json!({ "ok": true })
                    }
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            }
            "plugins.reload" => {
                let host = Arc::clone(crate::plugins::host());
                let cfg = self.store.snapshot().plugins.plugins;
                let id = params.get("id").and_then(|v| v.as_str()).map(String::from);
                let res = tokio::task::spawn_blocking(move || {
                    host.rescan();
                    match id {
                        Some(id) => match cfg.iter().find(|p| p.id == id) {
                            Some(p) if p.enabled => host.enable(&p.id, &p.granted, &p.settings),
                            _ => Ok(()),
                        },
                        None => {
                            host.restore(&cfg);
                            Ok(())
                        }
                    }
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
                self.refresh_audio_plugin_filters();
                match res {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            }
            "plugins.setSettings" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let settings = params.get("settings").cloned().unwrap_or_else(|| json!({}));
                let host = crate::plugins::host();
                let schema = host
                    .views(&[])
                    .into_iter()
                    .find(|v| v.id == id)
                    .and_then(|v| v.settings_schema);
                if let Err(error) = crate::plugins::validate_settings(schema.as_ref(), &settings) {
                    return json!({ "ok": false, "error": error });
                }
                let mut entry = self.plugin_entry(&id).unwrap_or_default();
                entry.id = id.clone();
                entry.settings = settings.clone();
                let running = host
                    .views(&self.store.snapshot().plugins.plugins)
                    .iter()
                    .any(|v| v.id == id && v.status == "ativo");
                if running {
                    // Reinicia o plugin com os novos ajustes (o `pc_init` recebe `settings`).
                    let granted = entry.granted.clone();
                    return self.plugin_activate(&id, granted, settings, false).await;
                }
                self.plugin_save_entry(entry);
                json!({ "ok": true })
            }

            // ------------------------------------------------ Plugins VST3 / CLAP
            "plugins.scan" | "plugins_scan" => {
                let list = tokio::task::spawn_blocking(vst_host::scan_plugins)
                    .await
                    .unwrap_or_default();
                serde_json::to_value(list).unwrap_or(json!([]))
            }
            "plugins.openGui" | "plugins_open_gui" => {
                let channel_id = params
                    .get("channelId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let slot_id = params
                    .get("slotId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let res = self
                    .audio_mixer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .open_plugin_gui(&channel_id, &slot_id);
                match res {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            }
            "plugins.setParam" | "plugins_set_param" => {
                let channel_id = params
                    .get("channelId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let slot_id = params
                    .get("slotId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let param_id = params.get("paramId").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let value = params.get("value").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let res = self
                    .audio_mixer
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .set_plugin_param(&channel_id, &slot_id, param_id, value);
                match res {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            }

            // ------------------------------------------------ GPU Zero-Copy & Dynamic Bitrate (ABR)
            "gpu.status" | "gpu_status" => {
                let st = self.gpu_pipeline_status();
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            "abr.status" | "abr_status" => {
                let list = self.multistream.lock().await.abr_telemetry();
                serde_json::to_value(list).unwrap_or(json!([]))
            }

            // ------------------------------------------------ Câmera Virtual (v4l2loopback / Windows ShMem + MF)
            "virtualCam.status" | "virtual_cam_status" => {
                let st = self
                    .virtual_cam
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .status();
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            "virtualCam.devices" | "virtual_cam_devices" => {
                let list = tokio::task::spawn_blocking(virtual_cam::list_virtual_camera_devices)
                    .await
                    .unwrap_or_default();
                serde_json::to_value(list).unwrap_or(json!([]))
            }
            "virtualCam.start" | "virtual_cam_start" => {
                let orientation =
                    params
                        .get("orientation")
                        .and_then(|v| v.as_str())
                        .map(|s| match s {
                            "vertical" => CanvasOrientation::Vertical,
                            _ => CanvasOrientation::Horizontal,
                        });
                let st = {
                    let mut vcam = self.virtual_cam.lock().unwrap_or_else(|e| e.into_inner());
                    vcam.start(orientation)
                };
                self.emit_serializable("virtual-cam:status", &st);
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            "virtualCam.stop" | "virtual_cam_stop" => {
                let st = {
                    let mut vcam = self.virtual_cam.lock().unwrap_or_else(|e| e.into_inner());
                    vcam.stop()
                };
                self.emit_serializable("virtual-cam:status", &st);
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            // ------------------------------------------------ NDI (runtime carregado sob demanda)
            "ndi.status" | "ndi_status" => {
                let cfg = self.store.snapshot().ndi.clone();
                let custom = ndi_runtime_override(&params, cfg.runtime_path.as_deref());
                let rt = tokio::task::spawn_blocking(move || {
                    crate::ndi::runtime_status(custom.as_deref())
                })
                .await
                .unwrap_or_default();
                let outs = self
                    .ndi_outputs
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .status();
                json!({
                    "ok": true,
                    "found": rt.found,
                    "version": rt.version,
                    "path": rt.path,
                    "error": rt.error,
                    "installUrl": crate::ndi::INSTALL_URL,
                    "outputs": outs,
                })
            }
            "ndi.sources" | "ndi_sources" => {
                let cfg = self.store.snapshot().ndi.clone();
                let custom = ndi_runtime_override(&params, cfg.runtime_path.as_deref());
                let wait_ms = params
                    .get("waitMs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1500)
                    .clamp(100, 10_000) as u32;
                let res = tokio::task::spawn_blocking(move || {
                    crate::ndi::find_sources_blocking(custom.as_deref(), wait_ms)
                })
                .await;
                match res {
                    Ok(Ok(list)) => json!({ "ok": true, "sources": list }),
                    Ok(Err(error)) => json!({ "ok": false, "error": error, "sources": [] }),
                    Err(error) => json!({ "ok": false, "error": error.to_string(), "sources": [] }),
                }
            }
            "virtualCam.pushFrame" | "virtual_cam_push_frame" => {
                let width = params.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let height = params.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let bgra: Vec<u8> = params
                    .get("bgra")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_u64().map(|n| n as u8))
                            .collect()
                    })
                    .unwrap_or_default();
                let res = self
                    .virtual_cam
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_frame_bgra(width, height, &bgra);
                match res {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            }

            // ------------------------------------------------ Controle Externo (Stream Deck / obs-websocket v5)
            "externalControl.status" | "external_control_status" => {
                let st = self.external_control_status().await;
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            "externalControl.setObsPassword" | "external_control_set_obs_password" => {
                let raw_pw = params
                    .get("password")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let secret_opt = if raw_pw.is_empty() {
                    None
                } else {
                    Some(raw_pw.as_str())
                };
                if let Err(error) = self.store.set_secret(&obs_ws_password_secret(), secret_opt) {
                    return json!({ "ok": false, "error": error });
                }
                let (_, _) = self
                    .apply_settings_patch_internal(json!({
                        "externalControl": { "obsWsHasPassword": !raw_pw.is_empty() }
                    }))
                    .await;
                let _ = self.reconcile_obs_ws().await;
                json!({ "ok": true })
            }
            "externalControl.restart" | "external_control_restart" => {
                let st = self.reconcile_obs_ws().await;
                serde_json::to_value(st).unwrap_or(Value::Null)
            }

            // ------------------------------------------------ LAN P2P Host / Discovery / Viewer
            "host.start" | "host_start" => {
                let opts = params.get("opts").unwrap_or(&params);
                let settings = self.store.snapshot();
                let source_name = opts
                    .get("sourceName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Tela Principal")
                    .to_string();
                let source_kind = match opts.get("sourceKind").and_then(|v| v.as_str()) {
                    Some("window") => SourceKind::Window,
                    _ => SourceKind::Screen,
                };
                let host_name = opts
                    .get("hostName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&settings.host_name)
                    .to_string();
                let require_pin = opts
                    .get("requirePin")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(settings.require_pin);
                let max_viewers = (opts
                    .get("maxViewers")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(MAX_VIEWERS as u64) as usize)
                    .clamp(1, MAX_VIEWERS);

                let pin = if require_pin {
                    Some(generate_pin())
                } else {
                    None
                };
                let port = tokio::task::spawn_blocking(|| net::find_free_port(SIGNALING_PORT))
                    .await
                    .unwrap_or(SIGNALING_PORT);
                let pref = settings.preferred_interface.clone();
                let ip = tokio::task::spawn_blocking(move || {
                    net::resolve_local_address(pref.as_deref())
                })
                .await
                .unwrap_or_else(|_| "127.0.0.1".to_string());
                let session_id = Uuid::new_v4().to_string();

                let eng_viewers = self.clone();
                let eng_msg = self.clone();
                let sig_res = self
                    .signaling
                    .lock()
                    .await
                    .start(
                        port,
                        HostSessionConfig {
                            host_name: host_name.clone(),
                            source_name: source_name.clone(),
                            source_kind,
                            pin: pin.clone(),
                            max_viewers,
                        },
                        move |viewers| {
                            let count = viewers.len();
                            let eng_patch = eng_viewers.clone();
                            tokio::spawn(async move {
                                eng_patch.discovery.lock().await.patch_announce(
                                    Some(count),
                                    None,
                                    None,
                                );
                            });
                            eng_viewers.emit_serializable("host:viewers", &viewers);
                            eng_viewers.emit_serializable("lan:viewers", &viewers);
                        },
                        move |viewer_id, msg| {
                            let payload = json!({ "viewerId": viewer_id, "msg": msg });
                            eng_msg.emit("host:message", payload.clone());
                            eng_msg.emit("lan:message", payload);
                        },
                    )
                    .await;

                if let Err(err) = sig_res {
                    return json!({ "ok": false, "error": err });
                }

                let eng_hosts = self.clone();
                let mut disc = self.discovery.lock().await;
                disc.set_preferred_interface(settings.preferred_interface);
                if let Err(err) = disc
                    .start_announcing(
                        AnnounceState {
                            id: session_id.clone(),
                            name: host_name,
                            ip: ip.clone(),
                            port,
                            requires_pin: pin.is_some(),
                            source_name,
                            source_kind,
                            viewers: 0,
                            max_viewers,
                            started_at: now_ms(),
                        },
                        move |hosts| {
                            eng_hosts.emit_serializable("discovery:hosts", &hosts);
                            eng_hosts.emit_serializable("lan:hosts", &hosts);
                        },
                    )
                    .await
                {
                    drop(disc);
                    self.signaling.lock().await.stop().await;
                    return json!({ "ok": false, "error": err });
                }

                json!({
                    "ok": true,
                    "sessionId": session_id,
                    "ip": ip,
                    "port": port,
                    "pin": pin,
                })
            }
            "host.stop" | "host_stop" => {
                self.discovery.lock().await.stop_announcing().await;
                self.signaling.lock().await.stop().await;
                json!({ "ok": true })
            }
            "host.kick" | "host_kick" => {
                if let Some(vid) = params.get("viewerId").and_then(|v| v.as_str()) {
                    let remaining = self.signaling.lock().await.kick(vid);
                    if let Some(list) = remaining {
                        let count = list.len();
                        self.discovery
                            .lock()
                            .await
                            .patch_announce(Some(count), None, None);
                        self.emit_serializable("host:viewers", &list);
                        self.emit_serializable("lan:viewers", &list);
                    }
                }
                json!({ "ok": true })
            }
            "host.send" | "host_send" => {
                if let (Some(vid), Some(msg_val)) = (
                    params.get("viewerId").and_then(|v| v.as_str()),
                    params.get("msg"),
                ) {
                    if let Ok(msg) = serde_json::from_value::<HostToViewer>(msg_val.clone()) {
                        self.signaling.lock().await.send(vid, &msg);
                    }
                }
                json!({ "ok": true })
            }
            "host.broadcast" | "host_broadcast" => {
                if let Some(msg_val) = params.get("msg") {
                    if let Ok(msg) = serde_json::from_value::<HostToViewer>(msg_val.clone()) {
                        self.signaling.lock().await.broadcast(&msg);
                    }
                }
                json!({ "ok": true })
            }
            "host.updateSource" | "host_update_source" => {
                let source_name = params
                    .get("sourceName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let source_kind = match params.get("sourceKind").and_then(|v| v.as_str()) {
                    Some("window") => SourceKind::Window,
                    _ => SourceKind::Screen,
                };
                self.signaling
                    .lock()
                    .await
                    .update_source(source_name.clone(), source_kind);
                self.discovery.lock().await.patch_announce(
                    None,
                    Some(source_name),
                    Some(source_kind),
                );
                json!({ "ok": true })
            }
            "host.setViewerCount" | "host_set_viewer_count" => {
                let count = params
                    .get("n")
                    .or_else(|| params.get("count"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                self.discovery
                    .lock()
                    .await
                    .patch_announce(Some(count), None, None);
                json!({ "ok": true })
            }
            "discovery.start" | "discovery_start" => {
                let eng_hosts = self.clone();
                let pref = self.store.snapshot().preferred_interface;
                let mut disc = self.discovery.lock().await;
                disc.set_preferred_interface(pref);
                if let Err(err) = disc
                    .start_browsing(move |hosts| {
                        eng_hosts.emit_serializable("discovery:hosts", &hosts);
                        eng_hosts.emit_serializable("lan:hosts", &hosts);
                    })
                    .await
                {
                    return json!({ "ok": false, "error": err });
                }
                json!({ "ok": true })
            }
            "discovery.stop" | "discovery_stop" => {
                self.discovery.lock().await.stop_browsing().await;
                json!({ "ok": true })
            }
            "discovery.refresh" | "discovery_refresh" => {
                self.discovery.lock().await.refresh().await;
                json!({ "ok": true })
            }
            "viewer.connect" | "viewer_connect" => {
                let opts = params.get("opts").unwrap_or(&params);
                let ip = opts
                    .get("ip")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let port = opts.get("port").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
                let name = opts
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Espectador")
                    .to_string();
                let pin = opts.get("pin").and_then(|v| v.as_str()).map(str::to_string);

                let eng_msg = self.clone();
                let eng_closed = self.clone();
                let outcome = self
                    .viewer_client
                    .lock()
                    .await
                    .connect(
                        &ip,
                        port,
                        name,
                        pin,
                        move |msg| {
                            eng_msg.emit_serializable("viewer:message", &msg);
                        },
                        move |info| {
                            let reason = match info.reason {
                                ViewerClosedReason::Kicked => "kicked",
                                ViewerClosedReason::Ended => "ended",
                                ViewerClosedReason::Rede => "rede",
                                ViewerClosedReason::Local => "local",
                            };
                            eng_closed.emit(
                                "viewer:closed",
                                json!({ "reason": reason, "message": info.message }),
                            );
                        },
                    )
                    .await;

                match outcome {
                    ViewerConnectOutcome::Connected(w) => json!({
                        "ok": true,
                        "hostName": w.host_name,
                        "sourceName": w.source_name,
                        "sourceKind": w.source_kind,
                        "viewerId": w.viewer_id,
                    }),
                    ViewerConnectOutcome::Rejected {
                        reason,
                        message,
                        retry_after_ms,
                    } => json!({
                        "ok": false,
                        "reason": reason,
                        "message": message,
                        "retryAfterMs": retry_after_ms,
                    }),
                    ViewerConnectOutcome::NetworkError(message) => json!({
                        "ok": false,
                        "reason": "rede",
                        "message": message,
                    }),
                }
            }
            "viewer.send" | "viewer_send" => {
                let msg_val = params.get("msg").cloned().unwrap_or(params);
                if let Ok(msg) = serde_json::from_value::<ViewerToHost>(msg_val) {
                    self.viewer_client.lock().await.send(&msg);
                }
                json!({ "ok": true })
            }
            "viewer.disconnect" | "viewer_disconnect" => {
                self.viewer_client.lock().await.disconnect();
                json!({ "ok": true })
            }

            // ------------------------------------------------ Multistream
            "multistream.status" | "multistream_status" => {
                let st = self.multistream.lock().await.engine_status();
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            "multistream.probe" | "multistream_probe" => {
                let settings = self.store.snapshot();
                let mut ms = self.multistream.lock().await;
                ms.set_ffmpeg_path(settings.ffmpeg_path.clone());
                ms.set_encoder_settings(settings.stream_encoder.clone());
                ms.set_audio_output(settings.audio_output.clone());
                let res = ms.refresh_probe().await;
                json!({ "ffmpegFound": res.ffmpeg_found, "encoder": res.encoder })
            }
            "autoconfig.start" | "autoconfig_start" => self.autoconfig_start(params).await,
            "autoconfig.cancel" | "autoconfig_cancel" => {
                crate::autoconfig::global_runner().cancel();
                json!({ "ok": true })
            }
            "autoconfig.status" | "autoconfig_status" => {
                crate::autoconfig::global_runner().snapshot()
            }
            "autoconfig.apply" | "autoconfig_apply" => {
                // Trocar resolução/encoder no meio de uma live ou gravação derrubaria a saída.
                if self.is_busy() {
                    json!({
                        "ok": false,
                        "error": "Encerre a transmissão e a gravação antes de aplicar a nova configuração."
                    })
                } else {
                    self.autoconfig_apply().await
                }
            }
            "encoder.list" | "encoder_list" => {
                // A detecção roda fora do lock do multistream: pode levar segundos e não
                // deve travar a transmissão nem outros comandos.
                let (cached, bin) = {
                    let ms = self.multistream.lock().await;
                    (ms.cached_encoders(), ms.ffmpeg_bin())
                };
                let encoders = match cached {
                    Some(list) => list,
                    None => {
                        let found = crate::encoder::probe_available_encoders(&bin).await;
                        self.multistream
                            .lock()
                            .await
                            .store_available_encoders(&bin, found.clone());
                        found
                    }
                };
                let detected = self.multistream.lock().await.detected_encoder().to_string();
                json!({ "ok": true, "encoders": encoders, "detected": detected })
            }
            "multistream.start" | "multistream_start" => {
                let settings = self.store.snapshot();
                let mut video = settings.video.clone();
                if let Some(fps) = params.get("fps").and_then(|v| v.as_u64()) {
                    // Compatibilidade: `fps` avulso substitui a taxa inteira da saída.
                    video.fps_num = fps as u32;
                    video.fps_den = 1;
                    video.normalize();
                }

                match self.start_streaming(video).await {
                    Ok(status) => json!({ "ok": true, "status": status }),
                    Err((status, error)) => {
                        json!({ "ok": false, "status": status, "error": error })
                    }
                }
            }
            "multistream.pushChunk" | "multistream_push_chunk" => {
                let orient = match params.get("orientation").and_then(|v| v.as_str()) {
                    Some("vertical") => CanvasOrientation::Vertical,
                    _ => CanvasOrientation::Horizontal,
                };
                if let Some(arr) = params.get("chunk").and_then(|v| v.as_array()) {
                    let bytes: Vec<u8> = arr
                        .iter()
                        .filter_map(|x| x.as_u64().map(|n| n as u8))
                        .collect();
                    self.multistream.lock().await.push_chunk(orient, &bytes);
                }
                json!({ "ok": true })
            }
            "multistream.stop" | "multistream_stop" => {
                let status = self.stop_streaming().await;
                serde_json::to_value(status).unwrap_or(Value::Null)
            }

            // ------------------------------------------------ Recorder & Replay Buffer (sem deadlock!)
            "recorder.status" | "recorder_status" => {
                let st = self.recorder_status_snapshot().await;
                serde_json::to_value(st).unwrap_or(Value::Null)
            }
            "recorder.start" | "recorder_start" => match self.start_recording().await {
                Ok(status) => json!({ "ok": true, "status": status }),
                Err(error) => json!({ "ok": false, "error": error }),
            },
            "recorder.stop" | "recorder_stop" => match self.stop_recording().await {
                Some(Err(message)) => json!({ "ok": false, "error": message }),
                Some(Ok(_)) | None => {
                    let status = self.recorder_status_snapshot().await;
                    serde_json::to_value(status).unwrap_or(Value::Null)
                }
            },
            "recorder.pause" | "recorder_pause" | "recorder.resume" | "recorder_resume" => {
                let pausing = matches!(method, "recorder.pause" | "recorder_pause");
                let res = {
                    let rec = self.native_recorder.lock().await;
                    if pausing {
                        rec.pause().await
                    } else {
                        rec.resume().await
                    }
                };
                match res {
                    Ok(()) => {
                        let status = self.recorder_status_snapshot().await;
                        self.emit_serializable("recorder:status", &status);
                        json!({ "ok": true, "status": status })
                    }
                    Err(error) => {
                        self.emit_serializable(
                            "recorder:notice",
                            &RecorderNotice {
                                message: error.clone(),
                                is_error: true,
                                path: String::new(),
                            },
                        );
                        json!({ "ok": false, "error": error })
                    }
                }
            }
            "recorder.setReplayBuffer" | "recorder_set_replay" => {
                let enabled = params
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let seconds = params.get("seconds").and_then(|v| v.as_u64()).unwrap_or(30) as u32;
                let status = self
                    .recorder
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .set_replay_buffer(enabled, seconds);
                self.emit_serializable("recorder:status", &status);
                serde_json::to_value(status).unwrap_or(Value::Null)
            }
            "recorder.pushChunk" | "recorder_push_chunk" => {
                if let Some(arr) = params.get("chunk").and_then(|v| v.as_array()) {
                    let bytes: Vec<u8> = arr
                        .iter()
                        .filter_map(|x| x.as_u64().map(|n| n as u8))
                        .collect();
                    let mut rec = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
                    rec.push_media_chunk(&bytes);
                }
                json!({ "ok": true })
            }
            "recorder.resetStream" | "recorder_reset" => {
                self.recorder
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .reset_stream();
                json!({ "ok": true })
            }
            "recorder.saveReplay" | "recorder_save_replay" => {
                // CORREÇÃO CRÍTICA DO DEADLOCK: o MutexGuard é dropado antes do match/remux!
                let save_res = {
                    let mut guard = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
                    guard.save_replay_webm()
                };
                match save_res {
                    Ok((webm_path, _)) => {
                        let snap = self.store.snapshot();
                        let (ffmpeg, format) = (snap.ffmpeg_path, snap.recording.format);
                        let final_path = match remux_recording(webm_path, format, ffmpeg).await {
                            Ok(p) => p,
                            Err((p, message)) => {
                                self.emit_serializable(
                                    "recorder:notice",
                                    &RecorderNotice {
                                        message,
                                        is_error: true,
                                        path: p.to_string_lossy().into_owned(),
                                    },
                                );
                                p
                            }
                        };
                        let status = {
                            let mut guard = self.recorder.lock().unwrap_or_else(|e| e.into_inner());
                            guard.mark_saved_replay_path(final_path.clone());
                            guard.status()
                        };
                        self.emit_serializable("recorder:status", &status);
                        json!({
                            "ok": true,
                            "path": final_path.to_string_lossy(),
                            "status": status,
                        })
                    }
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            }

            // ------------------------------------------------ Captura, Compositor & RTC Host
            "capture.list" | "sources.list" | "sources_list" => {
                let list = tokio::task::spawn_blocking(capture::list_capture_sources)
                    .await
                    .unwrap_or_default();
                serde_json::to_value(list).unwrap_or(json!([]))
            }
            "sources.select" | "sources_select" => json!({ "ok": true }),
            "bs_sync" | "bs_reload" | "bs_ack" => json!({ "ok": true }),
            "capture.pushBrowserDirtyRect" | "capture_push_browser_dirty_rect" => {
                let id = params.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let full_w = params
                    .get("fullWidth")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
                let full_h = params
                    .get("fullHeight")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
                let x = params.get("x").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let y = params.get("y").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let width = params.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let height = params.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
                let data: Vec<u8> = params
                    .get("data")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_u64().map(|n| n as u8))
                            .collect()
                    })
                    .unwrap_or_default();
                let res = self
                    .capture
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_browser_source_dirty_rect(
                        id,
                        full_w,
                        full_h,
                        DirtyRect {
                            x,
                            y,
                            width,
                            height,
                        },
                        &data,
                        now_ms(),
                    );
                match res {
                    Ok(()) => json!({ "ok": true }),
                    Err(error) => json!({ "ok": false, "error": error }),
                }
            }
            "studio.setLiveVertical" | "studio_set_live_vertical" => {
                let active = params
                    .get("active")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let mut comp = self.compositor.lock().unwrap_or_else(|e| e.into_inner());
                comp.set_live_vertical(active);
                json!({ "ok": true, "verticalActive": comp.is_vertical_active() })
            }
            "studio.setScenes" | "studio_set_scenes" => {
                let settings = self.store.snapshot();
                let prog_id = params
                    .get("activeSceneId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&settings.scenes.active_scene_id);
                let prev_id = params
                    .get("previewSceneId")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&settings.scenes.preview_scene_id);
                let transition = params
                    .get("transitionType")
                    .and_then(|v| serde_json::from_value::<TransitionType>(v.clone()).ok())
                    .unwrap_or(settings.scenes.transition_type);
                let duration_ms = params
                    .get("transitionDurationMs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(settings.scenes.transition_duration_ms as u64)
                    as u32;

                let prog = settings
                    .scenes
                    .scenes
                    .iter()
                    .find(|s| s.id == prog_id)
                    .cloned();
                let prev = settings
                    .scenes
                    .scenes
                    .iter()
                    .find(|s| s.id == prev_id)
                    .cloned();
                let mut comp = self.compositor.lock().unwrap_or_else(|e| e.into_inner());
                comp.set_scene_library(&settings.scenes.scenes);
                comp.set_scenes_with_config(
                    prog,
                    prev,
                    transition,
                    duration_ms,
                    Some(settings.scenes.custom_transition.clone()),
                    now_ms(),
                );
                json!({ "ok": true })
            }
            "studio.setSceneItemEnabled" | "studio_set_scene_item_enabled" => {
                let scene_id = params
                    .get("sceneId")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let item_id = params.get("itemId").and_then(|v| v.as_str()).unwrap_or("");
                let enabled = params
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let mut scenes = self.store.snapshot().scenes.scenes;
                let target_scene = match scene_id {
                    Some(sid) => scenes
                        .iter_mut()
                        .find(|s| s.id == sid || s.name.eq_ignore_ascii_case(&sid)),
                    None => {
                        let active = self.store.snapshot().scenes.active_scene_id;
                        scenes.iter_mut().find(|s| s.id == active)
                    }
                };
                if let Some(sc) = target_scene {
                    if let Some(item) = sc
                        .items
                        .iter_mut()
                        .find(|i| i.id == item_id || i.name.eq_ignore_ascii_case(item_id))
                    {
                        item.visible = enabled;
                        let _ = self
                            .apply_settings_patch_internal(
                                json!({ "scenes": { "scenes": scenes } }),
                            )
                            .await;
                        json!({ "ok": true })
                    } else {
                        json!({ "ok": false, "error": format!("Item '{item_id}' não encontrado na cena.") })
                    }
                } else {
                    json!({ "ok": false, "error": "Cena não encontrada." })
                }
            }
            "studio.triggerTransition" | "studio_trigger_transition" => {
                let snap = self.store.snapshot().scenes;
                if snap.preview_scene_id.is_empty() || snap.preview_scene_id == snap.active_scene_id
                {
                    json!({ "ok": true })
                } else {
                    let _ = self
                        .apply_settings_patch_internal(json!({
                            "scenes": {
                                "activeSceneId": snap.preview_scene_id,
                                "previewSceneId": snap.active_scene_id,
                            }
                        }))
                        .await;
                    json!({ "ok": true })
                }
            }
            "studio.telemetry" | "telemetry.get" | "telemetry.stats" | "telemetry_get" => {
                let stats = self.collect_telemetry().await;
                serde_json::to_value(stats).unwrap_or(Value::Null)
            }
            "rtc.preferOpusStereo" | "rtc_prefer_opus_stereo" => {
                let sdp = params.get("sdp").and_then(|v| v.as_str()).unwrap_or("");
                let bitrate = params
                    .get("bitrateBps")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(192_000) as u32;
                json!({ "sdp": prefer_opus_stereo(sdp, bitrate) })
            }
            "rtc.applyCodecPreference" | "rtc_apply_codec_preference" => {
                let sdp = params.get("sdp").and_then(|v| v.as_str()).unwrap_or("");
                let codec = params
                    .get("codec")
                    .and_then(|v| v.as_str())
                    .unwrap_or("auto");
                json!({ "sdp": apply_codec_preference(sdp, codec) })
            }
            "rtc.addPeer" | "rtc_add_peer" => {
                let vid = params
                    .get("viewerId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !vid.is_empty() {
                    self.rtc_host
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .add_peer(vid.to_string());
                }
                json!({ "ok": true })
            }
            "rtc.removePeer" | "rtc_remove_peer" => {
                let vid = params
                    .get("viewerId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                self.rtc_host
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove_peer(vid);
                json!({ "ok": true })
            }
            "rtc.onVoiceOffer" | "rtc_on_voice_offer" => {
                let vid = params
                    .get("viewerId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let drained = self
                    .rtc_host
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_voice_offer(vid);
                serde_json::to_value(drained).unwrap_or(Value::Null)
            }

            _ => json!({ "ok": false, "error": format!("Método desconhecido: {method}") }),
        }
    }

    /// Desligamento gracioso completo sem vazar processos filhos (FFmpeg/sockets/hotkeys/câmera virtual/áudio).
    pub async fn shutdown(&self) {
        self.bg_cancel.cancel();
        self.stop_audio_feeds();
        self.ndi_outputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop_all();
        self.audio_runtime.stop();
        {
            let mut vcam = self.virtual_cam.lock().unwrap_or_else(|e| e.into_inner());
            let _ = vcam.stop();
        }
        if let Some(ref mut obs) = *self.obs_ws.lock().await {
            obs.stop().await;
        }
        self.twitch_login.cancel_device_login().await;
        self.multichat.dispose().await;
        {
            let mut ms = self.multistream.lock().await;
            let _ = ms.stop_async().await;
        }
        {
            let session = self.native_recorder.lock().await.take_session();
            if let Some(session) = session {
                let _ = session.finish().await;
            }
        }
        self.viewer_client.lock().await.disconnect();
        self.signaling.lock().await.stop().await;
        self.discovery.lock().await.dispose().await;
        if let Some(mut hk) = self
            .hotkeys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            hk.stop();
        }
    }
}

mod obs_control;
mod server;

pub use server::{
    run_rpc_server, validate_ws_handshake, validate_ws_handshake_with_origins, RpcServerConfig,
};

#[allow(dead_code)]
fn _keep_unused_imports_happy() {
    let _: Option<PathBuf> = None;
    let _: Option<MultiChatEvent> = None;
}

/// `true` quando o patch altera a resolução base (mudança que exige compositor parado).
pub fn patch_changes_base_canvas(patch: &Value) -> bool {
    let video = patch.get("video");
    video.is_some_and(|v| v.get("baseWidth").is_some() || v.get("baseHeight").is_some())
}

/// Tamanhos dos canvas (horizontal, vertical) para uma base `video`. O vertical é o horizontal
/// girado (9:16 para 16:9), como sempre foi.
pub fn canvas_sizes(video: &VideoSettings) -> ((u32, u32), (u32, u32)) {
    let horiz = (video.base_width, video.base_height);
    (horiz, (video.base_height, video.base_width))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_engine(tag: &str) -> (Arc<AppEngine>, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "prismcast-rpc-test-{}-{}-{}",
            tag,
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(SettingsStore::with_dir(dir.clone()));
        let engine = AppEngine::with_store(store, false);
        (engine, dir)
    }

    #[test]
    fn test_token_constant_time_and_origin_rejection() {
        let token = generate_session_token();
        assert_eq!(token.len(), 64);

        let ok_req = http::Request::builder()
            .uri(format!("ws://127.0.0.1:41236/?token={token}"))
            .body(())
            .unwrap();
        assert!(validate_ws_handshake(&ok_req, &token).is_ok());

        let bearer_req = http::Request::builder()
            .uri("ws://127.0.0.1:41236/")
            .header("Authorization", format!("Bearer {token}"))
            .body(())
            .unwrap();
        assert!(validate_ws_handshake(&bearer_req, &token).is_ok());

        let bad_token_req = http::Request::builder()
            .uri("ws://127.0.0.1:41236/?token=wrong")
            .body(())
            .unwrap();
        assert_eq!(
            validate_ws_handshake(&bad_token_req, &token).unwrap_err().0,
            http::StatusCode::UNAUTHORIZED
        );

        let evil_origin_req = http::Request::builder()
            .uri(format!("ws://127.0.0.1:41236/?token={token}"))
            .header("Origin", "https://evil.example")
            .body(())
            .unwrap();
        assert_eq!(
            validate_ws_handshake(&evil_origin_req, &token)
                .unwrap_err()
                .0,
            http::StatusCode::FORBIDDEN
        );
    }

    /// "Gravar ao transmitir": a gravação nasce e termina com a live, a menos que o usuário peça
    /// para continuar ou a gravação já existisse antes.
    #[tokio::test]
    async fn recording_follows_the_stream_when_asked() {
        if std::process::Command::new("ffmpeg")
            .arg("-version")
            .output()
            .is_err()
        {
            eprintln!("ffmpeg ausente: teste pulado");
            return;
        }
        let (engine, dir) = test_engine("auto-record");
        engine
            .recorder
            .lock()
            .unwrap()
            .set_recording_dir(dir.join("videos").to_str());
        engine.multistream.lock().await.set_native_mode(true);
        let recording = |auto: bool, keep: bool| {
            engine.store.apply_patch(json!({
                "destinations": [{
                    "id": "teste", "platform": "custom", "name": "Teste", "enabled": true,
                    "server": "srt://127.0.0.1:9", "bitrateKbps": 1000
                }],
                "recording": {
                    "autoRecordOnStream": auto,
                    "keepRecordingAfterStream": keep
                }
            }));
        };
        let video = || engine.store.snapshot().video.clone();
        let is_recording = || async { engine.native_recorder.lock().await.is_active() };

        // Desligado: transmitir não grava.
        recording(false, false);
        engine.start_streaming(video()).await.expect("transmitir");
        assert!(!is_recording().await);
        engine.stop_streaming().await;

        // Ligado: começa e termina junto.
        recording(true, false);
        engine.start_streaming(video()).await.expect("transmitir");
        assert!(is_recording().await);
        engine.stop_streaming().await;
        assert!(!is_recording().await);

        // Continuar gravando: só para quando o usuário mandar.
        recording(true, true);
        engine.start_streaming(video()).await.expect("transmitir");
        engine.stop_streaming().await;
        assert!(is_recording().await);
        let _ = engine.stop_recording().await;
        assert!(!is_recording().await);

        // Gravação que já existia não é encerrada pela live.
        recording(true, false);
        engine.start_recording().await.expect("gravar");
        engine.start_streaming(video()).await.expect("transmitir");
        engine.stop_streaming().await;
        assert!(is_recording().await);
        let _ = engine.stop_recording().await;

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Importação do OBS de ponta a ponta: o preview não grava nada; o apply grava cenas,
    /// áudio, perfil e a chave no cofre (só porque foi pedida).
    #[tokio::test]
    async fn obs_import_preview_nao_grava_apply_grava() {
        let (engine, dir) = test_engine("obs-import");
        let basic = dir.join("obs").join("basic");
        let profile = basic.join("profiles").join("Stream Principal");
        std::fs::create_dir_all(basic.join("scenes")).unwrap();
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            basic.join("scenes").join("Stream Principal.json"),
            include_str!("../../tests/fixtures/obs/collection.json"),
        )
        .unwrap();
        std::fs::write(
            profile.join("basic.ini"),
            include_str!("../../tests/fixtures/obs/profile/basic.ini"),
        )
        .unwrap();
        std::fs::write(
            profile.join("streamEncoder.json"),
            include_str!("../../tests/fixtures/obs/profile/streamEncoder.json"),
        )
        .unwrap();
        std::fs::write(
            profile.join("recordEncoder.json"),
            include_str!("../../tests/fixtures/obs/profile/recordEncoder.json"),
        )
        .unwrap();
        std::fs::write(
            profile.join("service.json"),
            include_str!("../../tests/fixtures/obs/profile/service.json"),
        )
        .unwrap();

        let scan = engine
            .handle_command(
                "obs_import.scan",
                json!({ "dir": dir.join("obs").to_string_lossy() }),
            )
            .await;
        assert_eq!(scan["ok"], json!(true));
        assert_eq!(scan["roots"][0]["profiles"], json!(["Stream Principal"]));

        let params = json!({
            "root": dir.join("obs").to_string_lossy(),
            "collection": "Stream Principal",
            "profile": "Stream Principal",
            "importStreamKey": true,
        });
        let before_scenes = engine.store.snapshot().scenes.scenes.len();

        let preview = engine
            .handle_command("obs_import.preview", params.clone())
            .await;
        assert_eq!(preview["ok"], json!(true));
        assert_eq!(preview["summary"]["scenes"], json!(2));
        assert_eq!(engine.store.snapshot().scenes.scenes.len(), before_scenes);
        assert!(!engine
            .store
            .snapshot()
            .destinations
            .iter()
            .any(|d| d.server == "rtmp://ingest.exemplo.com/live"));

        let applied = engine.handle_command("obs_import.apply", params).await;
        assert_eq!(applied["ok"], json!(true), "{applied}");
        let snap = engine.store.snapshot();
        assert_eq!(snap.scenes.scenes.len(), 2);
        assert_eq!(snap.audio_mixer.channels.len(), 3);
        assert_eq!(snap.video.output_width, 1280);
        assert_eq!(
            snap.recording_dir.as_deref(),
            Some("/home/user/Videos/PrismCast")
        );
        let dest = snap
            .destinations
            .iter()
            .find(|d| d.server == "rtmp://ingest.exemplo.com/live")
            .expect("destino importado");
        assert!(dest.has_key && dest.enabled);
        assert_eq!(
            engine.store.destination_stream_key(&dest.id).as_deref(),
            Some("live_123456_abcdef")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_save_replay_no_deadlock() {
        let (engine, dir) = test_engine("save-replay");

        // Alimenta init segment + 1 cluster WebM via frame binário (sem Base64!)
        let mut init_frame = vec![BIN_TAG_RECORDER_CHUNK];
        init_frame.extend_from_slice(&[0x1A, 0x45, 0xDF, 0xA3, 0x01, 0x02]);
        engine.handle_binary(&init_frame).await;

        let mut cluster_frame = vec![BIN_TAG_RECORDER_CHUNK];
        cluster_frame.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75, 0xAA, 0xBB]);
        engine.handle_binary(&cluster_frame).await;

        let res = tokio::time::timeout(
            Duration::from_secs(3),
            engine.handle_command("recorder.saveReplay", Value::Null),
        )
        .await
        .expect("recorder.saveReplay must not deadlock");

        assert_eq!(res.get("ok").and_then(|v| v.as_bool()), Some(true));
        let path_str = res.get("path").and_then(|v| v.as_str()).unwrap();
        assert!(std::path::Path::new(path_str).exists());

        engine.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_command_routing_and_settings_deep_merge() {
        let (engine, dir) = test_engine("routing");

        let next = engine
            .handle_command(
                "settings.set",
                json!({
                    "quality": { "fps": 60 },
                    "hotkeys": {
                        "toggleMicMute": "Ctrl+Shift+M",
                        "toggleSystemMute": "Ctrl+Shift+M"
                    }
                }),
            )
            .await;

        assert_eq!(
            next.pointer("/quality/fps").and_then(|v| v.as_u64()),
            Some(60)
        );
        assert_eq!(
            next.pointer("/quality/maxHeight").and_then(|v| v.as_u64()),
            Some(1080)
        );

        let conflicts = engine
            .handle_command("hotkeys.conflicts", Value::Null)
            .await;
        let arr = conflicts.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(
            arr[0].get("accelerator").and_then(|v| v.as_str()),
            Some("CommandOrControl+Shift+M")
        );

        let info = engine.handle_command("app.info", Value::Null).await;
        assert_eq!(
            info.get("version").and_then(|v| v.as_str()),
            Some(env!("CARGO_PKG_VERSION"))
        );

        engine.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_origin_allowlist_and_wildcard_rejection() {
        let token = generate_session_token();
        let req_allowed = http::Request::builder()
            .uri(format!("ws://127.0.0.1:41236/?token={token}"))
            .header("Origin", "https://deck.local")
            .body(())
            .unwrap();

        // Sem allowlist: rejeita qualquer Origin
        assert_eq!(
            validate_ws_handshake_with_origins(&req_allowed, &token, &[])
                .unwrap_err()
                .0,
            http::StatusCode::FORBIDDEN
        );
        // Wildcard '*' nunca é aceito por segurança contra CSWSH
        assert_eq!(
            validate_ws_handshake_with_origins(&req_allowed, &token, &["*".to_string()])
                .unwrap_err()
                .0,
            http::StatusCode::FORBIDDEN
        );
        // Origem exata configurada: aceita
        assert!(validate_ws_handshake_with_origins(
            &req_allowed,
            &token,
            &["https://deck.local".to_string()]
        )
        .is_ok());
    }

    #[tokio::test]
    async fn test_pro_production_rpc_and_obs_control_host() {
        let (engine, dir) = test_engine("pro-prod");

        // 1. Plugins scan, GPU status, ABR status, Virtual Camera devices
        let plugins = engine.handle_command("plugins_scan", Value::Null).await;
        assert!(plugins.is_array());

        let gpu = engine.handle_command("gpu_status", Value::Null).await;
        assert!(gpu.get("compositorBackend").is_some());

        let abr = engine.handle_command("abr_status", Value::Null).await;
        assert!(abr.is_array());

        let vcam_devs = engine
            .handle_command("virtual_cam_devices", Value::Null)
            .await;
        assert!(vcam_devs.is_array());

        // 2. Virtual camera start + binary frame push + stop
        let started = engine
            .handle_command("virtual_cam_start", json!({ "orientation": "horizontal" }))
            .await;
        assert!(started.get("active").is_some());

        // Header de 8 bytes do bridge.ts com kind = 4 (Virtual Camera BGRA)
        let mut frame = vec![0x50, 0x43, 0x04, 0x00, 0x18, 0x00, 0x00, 0x00];
        frame.extend_from_slice(&2u32.to_le_bytes());
        frame.extend_from_slice(&2u32.to_le_bytes());
        frame.extend_from_slice(&[255u8; 16]);
        engine.handle_binary(&frame).await;

        let stopped = engine.handle_command("virtual_cam_stop", Value::Null).await;
        assert_eq!(stopped.get("active").and_then(|v| v.as_bool()), Some(false));

        // 3. OBS WebSocket v5 password + ObsControlHost live control
        let pw_res = engine
            .handle_command(
                "external_control_set_obs_password",
                json!({ "password": "stream-deck-secret" }),
            )
            .await;
        assert_eq!(pw_res.get("ok").and_then(|v| v.as_bool()), Some(true));
        assert!(engine.store.snapshot().external_control.obs_ws_has_password);

        let mut obs_rx = engine.subscribe_events().expect("obs event stream");

        // Ativar Studio Mode e trocar transição via ObsControlHost
        engine.set_studio_mode_enabled(true).await.unwrap();
        assert!(engine.get_studio_mode_enabled().await.unwrap());

        let tr = engine
            .set_current_scene_transition("Luma Wipe".to_string())
            .await
            .unwrap();
        assert_eq!(tr.transition_name, "Luma Wipe");
        engine
            .set_current_scene_transition_duration(650)
            .await
            .unwrap();
        assert_eq!(engine.store.snapshot().scenes.transition_duration_ms, 650);

        // Toggle mute no canal de áudio padrão via ObsControlHost
        let inputs = engine.get_input_list(None).await.unwrap();
        assert!(!inputs.is_empty());
        let first_uuid = inputs[0].input_uuid.clone();
        let before_mute = engine
            .get_input_mute(None, Some(first_uuid.clone()))
            .await
            .unwrap();
        let after_mute = engine
            .toggle_input_mute(None, Some(first_uuid.clone()))
            .await
            .unwrap();
        assert_eq!(after_mute, !before_mute);

        // Verifica que os ObsEvents em tempo real foram emitidos
        let mut saw_studio_ev = false;
        let mut saw_mute_ev = false;
        while let Ok(ev) = obs_rx.try_recv() {
            match ev {
                ObsEvent::StudioModeStateChanged {
                    studio_mode_enabled: true,
                } => saw_studio_ev = true,
                ObsEvent::InputMuteStateChanged { .. } => saw_mute_ev = true,
                _ => {}
            }
        }
        assert!(saw_studio_ev, "StudioModeStateChanged must be emitted");
        assert!(saw_mute_ev, "InputMuteStateChanged must be emitted");

        // Verifica telemetria enriquecida
        let tel = engine.collect_telemetry().await;
        assert!(!tel.compositor_backend.is_empty());

        engine.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[tokio::test]
    async fn test_destination_set_key_alias_and_remove() {
        let (engine, dir) = test_engine("dest-remove");
        let mut dests = engine.store.snapshot().destinations;
        let mut custom = crate::store::make_destination(PlatformId::Custom, Some("custom-x"));
        custom.server = "rtmp://example.invalid/live".to_string();
        dests.push(custom);
        engine
            .handle_command(
                "settings_set",
                json!({ "patch": { "destinations": serde_json::to_value(&dests).unwrap() } }),
            )
            .await;
        assert!(engine
            .store
            .snapshot()
            .destinations
            .iter()
            .any(|d| d.id == "custom-x"));

        // A UI nativa envia `destinationId`.
        let res = engine
            .handle_command(
                "dest_set_key",
                json!({ "destinationId": "custom-x", "key": "abcDEF123456" }),
            )
            .await;
        assert_eq!(res.get("ok").and_then(|v| v.as_bool()), Some(true), "{res}");
        assert!(engine.store.destination_stream_key("custom-x").is_some());

        // Destinos padrão não podem ser removidos.
        let refused = engine
            .handle_command("dest_remove", json!({ "id": "twitch-main" }))
            .await;
        assert_eq!(refused.get("ok").and_then(|v| v.as_bool()), Some(false));

        let removed = engine
            .handle_command("dest_remove", json!({ "id": "custom-x" }))
            .await;
        assert_eq!(removed.get("ok").and_then(|v| v.as_bool()), Some(true));
        assert!(!engine
            .store
            .snapshot()
            .destinations
            .iter()
            .any(|d| d.id == "custom-x"));
        assert!(engine.store.destination_stream_key("custom-x").is_none());

        engine.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }
}

//! Interface desktop 100% nativa em Rust (`eframe` + `egui` + `wgpu 30`).
//!
//! Substitui integralmente Tauri v2, WebView2 e React/Node.js:
//! - Palco GPU nativo alimentado por `NativeStudioPump` (DXGI / PrintWindow / wgpu).
//! - Seletor nativo de telas e janelas com miniaturas reais ao vivo (sem popup de navegador).
//! - Visual inspirado diretamente na landing page GitHub Pages (carbono fosco, vermilion tally,
//!   feixes espectrais do prisma e painéis translúcidos glassmorphism).

pub mod errors;
pub mod i18n;
pub mod icons;
pub mod keys;
pub mod layout;
pub mod motion;
pub mod palette;
pub mod panels;
pub mod picker;
pub mod stage;
pub mod theme;
pub mod undo;

use crate::capture::CaptureStatus;
use crate::compositor::capture_key_for_item;
use crate::native_capture::{NativeStudioPump, PreviewSnapshot};
use crate::native_ui::i18n::tr;
use crate::native_ui::picker::{PickerPurpose, PickerSelection, SourcePickerModal};
use crate::native_ui::stage::{StageAction, StageInteraction};
use crate::protocol::{
    AppSettings, AudioChannel, AudioChannelKind, AudioFilters, AudioLevelSample, CanvasOrientation,
    Destination, DiscoveredHost, ExternalControlStatus, GpuPipelineStatus, HotkeyScope,
    HotkeyTarget, KitInfo, MultiChatEvent, MultiChatMessage, MultistreamEngineStatus, PlatformId,
    RecorderStatus, Scene, SceneItem, SourceKind, SourceSettings, SourceTransform, SourceType,
    TelemetryStats, TransitionType, TwitchCapabilities, TwitchLoginState, UiAppearanceSettings,
    UpdateStatus, VirtualCameraStatus,
};
use crate::rpc::{AppEngine, RpcEvent};
use crate::scene_groups;
use egui::{ColorImage, Context, TextureHandle, TextureOptions, Vec2, ViewportCommand};
use egui_prismglass::{PrismContextExt, PrismTheme};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavTab {
    Studio,
    Widgets,
    Destinations,
    Lan,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RightTab {
    Properties,
    Chat,
    Scenes,
    Sources,
    Mixer,
}

#[derive(Debug, Clone)]
pub struct ToastNotice {
    pub message: String,
    /// Linha de detalhe (texto menor) abaixo do título, quando houver.
    pub detail: Option<String>,
    pub is_error: bool,
    pub expires_at: Instant,
    /// Rótulo e ação do botão opcional do toast.
    pub action_label: Option<String>,
    pub action: Option<errors::FriendlyAction>,
}

/// Encoders de vídeo que o FFmpeg deste PC oferece (nomes do FFmpeg, ex.: `h264_nvenc`).
#[derive(Debug, Clone)]
pub struct EncoderProbe {
    pub encoders: Vec<String>,
    pub detected: String,
}

#[derive(Debug)]
pub enum BgUiMsg {
    Toast {
        message: String,
        is_error: bool,
    },
    Error(errors::FriendlyError),
    SettingsRefreshed(AppSettings),
    MultistreamStatus(MultistreamEngineStatus),
    RecorderStatus(RecorderStatus),
    VirtualCamStatus(VirtualCameraStatus),
    ExternalControlStatus(ExternalControlStatus),
    UpdateStatus(UpdateStatus),
    TwitchCapabilities(TwitchCapabilities),
    TwitchLogin(TwitchLoginState),
    KitLoaded(Option<KitInfo>),
    LanHostStarted {
        ip: String,
        port: u16,
        pin: Option<String>,
    },
    LanHostStopped,
    DiscoveredHosts(Vec<DiscoveredHost>),
    FirewallChecked(bool),
    EncoderList(Option<EncoderProbe>),
    /// Resposta de um comando `obs_import.*` (`op` é o nome do comando).
    ObsImport {
        op: &'static str,
        value: Value,
    },
    ExitRequested,
}

/// Atalho "manter pressionado" em andamento: ao soltar, o canal volta ao estado normal após 200 ms.
#[derive(Debug, Clone)]
pub struct HoldState {
    pub channel_id: String,
    /// `true` = pressionar para falar (mudo ao soltar); `false` = pressionar para silenciar.
    pub talk: bool,
    pub held: bool,
    pub release_at: Option<Instant>,
}

pub struct PrismCastNativeApp {
    pub engine: Arc<AppEngine>,
    pub rt: tokio::runtime::Handle,
    pub pump: NativeStudioPump,

    pub settings: AppSettings,
    pub prism_theme: PrismTheme,
    applied_appearance: Option<UiAppearanceSettings>,
    /// Escala da interface já enviada ao egui (`set_zoom_factor` só roda quando ela muda).
    applied_ui_scale: f32,
    /// Ajuste da janela inicial ao monitor ainda pendente (roda uma vez por execução).
    window_fit: WindowFit,
    wgpu_blur_failed: Arc<AtomicBool>,
    blur_disabled_runtime: bool,
    pub undo_history: undo::UndoHistory,

    pub active_tab: NavTab,
    pub right_tab: RightTab,
    pub edit_vertical: bool,
    pub selected_item_id: Option<String>,
    /// Itens selecionados na Fontes (Ctrl/Shift+clique ou clique em grupo). Vazio = só `selected_item_id`.
    pub selection_ids: Vec<String>,
    pub filter_channel_id: Option<String>,
    /// Janela "Propriedades avançadas de áudio" (mixer → engrenagem ou paleta de comandos).
    pub audio_advanced_open: bool,
    /// Diálogos e janela de troca de Perfil / Coleção de cenas.
    pub profiles_ui: panels::profiles_menu::ProfilesUi,

    pub picker: SourcePickerModal,
    pub palette: palette::CommandPalette,
    pub stage_interaction: StageInteraction,

    // Texturas GPU ao vivo do palco
    pub tex_program_h: Option<TextureHandle>,
    pub tex_program_v: Option<TextureHandle>,
    pub tex_studio_preview: Option<TextureHandle>,
    last_preview_seq: u64,

    // Estado vivo vindo do AppEngine
    pub telemetry: TelemetryStats,
    pub gpu_status: GpuPipelineStatus,
    pub multistream: MultistreamEngineStatus,
    pub recorder: RecorderStatus,
    pub virtual_cam: VirtualCameraStatus,
    pub external_ctrl: ExternalControlStatus,
    pub updater: UpdateStatus,
    pub audio_levels: HashMap<String, AudioLevelSample>,
    /// Picos retidos dos medidores (por canal e do bus de programa).
    pub peak_holds: HashMap<String, theme::PeakHold>,
    /// Arrasto-para-reordenar em andamento (cenas ou fontes).
    pub reorder_drag: Option<theme::ReorderDrag>,
    /// Passo atual do assistente de primeiro uso e campos temporários.
    pub onboarding_step: usize,
    pub onboarding_dest: usize,
    pub onboarding_key: String,
    pub capture_statuses: HashMap<String, CaptureStatus>,
    pub chat_messages: Vec<MultiChatMessage>,
    pub chat_input: String,
    /// Chat em janela própria pedido pelo usuário (a janela em si chega na fase 3).
    pub chat_detached: bool,
    /// Pré-voo antes de transmitir (popover ancorado no botão Transmitir).
    pub preflight: panels::PreflightState,
    /// Retângulo do botão Transmitir no último quadro (âncora do pré-voo).
    pub go_live_anchor: Option<egui::Rect>,
    /// Diálogo "Encerrar a transmissão?" aberto.
    pub end_live_confirm_open: bool,
    /// Desde quando o microfone está sem sinal ao vivo (aviso fixo após 30 s).
    pub mic_silent_since: Option<Instant>,
    /// `PRISMCAST_DEBUG_OPEN` já aplicado (abre um popup no primeiro quadro, para capturas).
    debug_open_applied: bool,
    pub twitch_caps: TwitchCapabilities,
    pub twitch_login: TwitchLoginState,
    pub loaded_kit: Option<KitInfo>,

    // LAN P2P
    pub lan_hosting: bool,
    pub lan_ip: String,
    pub lan_port: u16,
    pub lan_pin: Option<String>,
    pub lan_hosts: Vec<DiscoveredHost>,
    pub firewall_ok: Option<bool>,
    /// `None` = ainda não consultado (ou o motor não respondeu com a lista).
    pub encoder_probe: Option<EncoderProbe>,
    pub encoder_probe_requested: bool,

    // Campos de edição temporários (chaves/senhas nunca exibidas em texto puro)
    pub dest_key_inputs: HashMap<String, String>,
    pub obs_password_input: String,
    pub new_scene_name: String,
    pub adding_scene: bool,
    /// Cena em renomeação inline (id, texto em edição) — duplo clique na lista de cenas.
    pub renaming_scene: Option<(String, String)>,
    /// Grupo em renomeação inline (id, texto em edição).
    pub renaming_group: Option<(String, String)>,
    /// Grupo aguardando a escolha entre remover os membros ou só desagrupar.
    pub pending_group_delete: Option<String>,
    pub new_dest_name: String,
    pub new_dest_server: String,

    // Modal de saída segura durante live/gravação
    pub confirm_quit_open: bool,
    /// Assistente "Importar do OBS" (aberto pelo onboarding, Ajustes ou Ctrl+K).
    pub obs_import_open: bool,
    pub(crate) obs_import: panels::ObsImportState,
    pub force_close: bool,

    /// Avisos flutuantes empilhados (canto inferior direito), do mais antigo ao mais novo.
    pub toasts: Vec<ToastNotice>,
    /// Janelas de projetor abertas (somente nesta sessão).
    pub projectors: Vec<panels::projectors::ProjectorState>,
    /// Janela de estatísticas visível.
    pub stats_open: bool,
    /// Assistente de auto-configuração (modal) e seu estado.
    pub autoconfig_ui: panels::AutoconfigUi,
    /// Visualizador de logs e aviso de falha da sessão anterior.
    pub log_viewer: panels::LogViewerState,
    /// Animações de início/fim de live e gravação, sparkline e modo ao vivo.
    pub motion: motion::MotionState,
    pub start_instant: Instant,
    last_status_poll: Instant,

    rpc_rx: tokio::sync::broadcast::Receiver<RpcEvent>,
    pub bg_tx: Sender<BgUiMsg>,
    /// Estado do editor de atalhos (Ajustes › Atalhos).
    pub hotkey_ui: panels::settings_hotkeys::HotkeyEditorState,
    /// Atalhos "manter pressionado" em andamento, por id do atalho.
    pub hold_states: HashMap<String, HoldState>,
    bg_rx: Receiver<BgUiMsg>,
}

impl PrismCastNativeApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        engine: Arc<AppEngine>,
        rt: tokio::runtime::Handle,
    ) -> Self {
        let mut settings = engine.store.snapshot();
        // O idioma precisa valer já aqui: os nomes padrão da cena inicial passam por `tr`.
        crate::native_ui::i18n::set_language(settings.ui_appearance.language);
        ensure_default_scene(&mut settings);
        let _ = engine
            .store
            .apply_patch(json!({ "scenes": settings.scenes }));

        // Inicializa captura DXGI e compositor wgpu em background agora que a janela UI existe.
        engine.init_gpu_pipeline_async(&rt);

        // Protege o dispositivo wgpu da UI contra panics por erro não capturado e habilita o
        // desfoque GPU real (`egui-prismglass`) apenas em adaptadores de hardware DX12/Vulkan.
        let wgpu_blur_failed = Arc::new(AtomicBool::new(false));
        let mut blur_disabled_runtime = false;
        if let Some(render_state) = cc.wgpu_render_state.as_ref() {
            let adapter_info = render_state.adapter.get_info();
            crate::startup_log::log_line(
                "native-ui",
                &format!(
                    "UI wgpu ativa: adapter='{}' backend={:?} tipo={:?} driver='{}' format={:?}",
                    adapter_info.name,
                    adapter_info.backend,
                    adapter_info.device_type,
                    adapter_info.driver,
                    render_state.target_format,
                ),
            );

            // `PRISMCAST_FORCE_REAL_BLUR=1` instala o provedor também em adaptador de software:
            // só para capturas, que assim passam pelo mesmo caminho de uma placa de vídeo real.
            let force_real_blur = std::env::var("PRISMCAST_FORCE_REAL_BLUR").as_deref() == Ok("1");
            let allow_real_blur = std::env::var("PRISMCAST_NO_REAL_BLUR").as_deref() != Ok("1")
                && (force_real_blur || adapter_info.device_type != wgpu::DeviceType::Cpu)
                && adapter_info.backend != wgpu::Backend::Gl;

            let blur_flag = wgpu_blur_failed.clone();
            render_state
                .device
                .on_uncaptured_error(Arc::new(move |err| {
                    crate::startup_log::log_line("ui-wgpu", &format!("Erro wgpu na UI: {err}"));
                    log::warn!("prismcast-ui wgpu erro não capturado: {err}");
                    if allow_real_blur {
                        blur_flag.store(true, Ordering::Relaxed);
                    }
                }));

            if allow_real_blur {
                egui_prismglass::blur_wgpu::install(&cc.egui_ctx, render_state);
            } else {
                blur_disabled_runtime = true;
                crate::startup_log::log_line(
                    "native-ui",
                    "Desfoque GPU real desativado automaticamente (adaptador software/GL ou PRISMCAST_NO_REAL_BLUR=1); usando vidro fallback",
                );
            }
        } else {
            blur_disabled_runtime = true;
            crate::startup_log::log_line(
                "native-ui",
                "UI nativa ativa com renderer Glow (fallback OpenGL sem blur-wgpu)",
            );
        }

        let mut prism_theme = theme::apply_prismcast_theme(&cc.egui_ctx, &settings.ui_appearance);
        if blur_disabled_runtime && prism_theme.real_blur_enabled {
            prism_theme.real_blur_enabled = false;
            cc.egui_ctx.set_prism_theme(prism_theme.clone());
            theme::apply_prismcast_style(&cc.egui_ctx, &prism_theme);
        }
        let applied_appearance = Some(settings.ui_appearance.clone());
        let applied_ui_scale = settings.ui_appearance.ui_scale.clamp(0.8, 1.5);
        cc.egui_ctx.set_zoom_factor(applied_ui_scale);

        // Ativa modo nativo no MultistreamEngine (sem MediaRecorder!)
        if let Ok(mut ms) = engine.multistream.try_lock() {
            ms.set_native_mode(true);
        }

        // Sincroniza compositor inicial
        sync_compositor_with_settings(&engine, &settings);

        let pump = NativeStudioPump::start(engine.clone());
        // Atalhos globais executam no engine, que precisa da prévia do pump (PNG de captura) e de
        // um jeito de acordar esta janela quando ela estiver minimizada ou oculta.
        engine.attach_preview_hub(pump.previews.clone());
        {
            let ctx = cc.egui_ctx.clone();
            engine.set_repaint_hook(move || ctx.request_repaint());
        }
        let rpc_rx = engine.subscribe();
        let (bg_tx, bg_rx) = mpsc::channel();

        let selected_item_id = settings
            .scenes
            .scenes
            .iter()
            .find(|s| s.id == settings.scenes.active_scene_id)
            .and_then(|s| s.items.first())
            .map(|i| i.id.clone());

        let mut app = Self {
            engine: engine.clone(),
            rt: rt.clone(),
            pump,
            settings,
            prism_theme,
            applied_appearance,
            applied_ui_scale,
            window_fit: if forced_window_size().is_some() {
                WindowFit::Done
            } else {
                WindowFit::Pending { frames_left: 60 }
            },
            wgpu_blur_failed,
            blur_disabled_runtime,
            undo_history: Default::default(),
            active_tab: start_tab_from_env(),
            right_tab: RightTab::Properties,
            edit_vertical: false,
            selected_item_id,
            filter_channel_id: None,
            audio_advanced_open: false,
            profiles_ui: Default::default(),
            picker: SourcePickerModal::default(),
            palette: palette::CommandPalette::default(),
            stage_interaction: StageInteraction::default(),
            tex_program_h: None,
            tex_program_v: None,
            tex_studio_preview: None,
            last_preview_seq: 0,
            telemetry: TelemetryStats::default(),
            gpu_status: GpuPipelineStatus::default(),
            multistream: MultistreamEngineStatus::default(),
            recorder: RecorderStatus::default(),
            virtual_cam: VirtualCameraStatus::default(),
            hotkey_ui: Default::default(),
            hold_states: HashMap::new(),
            external_ctrl: ExternalControlStatus::default(),
            updater: UpdateStatus::default(),
            audio_levels: HashMap::new(),
            peak_holds: HashMap::new(),
            reorder_drag: None,
            onboarding_step: 0,
            onboarding_dest: 0,
            onboarding_key: String::new(),
            capture_statuses: HashMap::new(),
            chat_messages: Vec::new(),
            chat_input: String::new(),
            chat_detached: false,
            preflight: panels::PreflightState::default(),
            go_live_anchor: None,
            end_live_confirm_open: false,
            mic_silent_since: None,
            debug_open_applied: false,
            twitch_caps: TwitchCapabilities::default(),
            twitch_login: TwitchLoginState::Idle,
            loaded_kit: None,
            lan_hosting: false,
            lan_ip: String::new(),
            lan_port: 41235,
            lan_pin: None,
            lan_hosts: Vec::new(),
            firewall_ok: None,
            encoder_probe: None,
            encoder_probe_requested: false,
            dest_key_inputs: HashMap::new(),
            obs_password_input: String::new(),
            new_scene_name: String::new(),
            adding_scene: false,
            renaming_scene: None,
            renaming_group: None,
            pending_group_delete: None,
            selection_ids: Vec::new(),
            new_dest_name: String::new(),
            new_dest_server: "rtmp://".to_string(),
            confirm_quit_open: false,
            force_close: false,
            toasts: Vec::new(),
            projectors: Vec::new(),
            stats_open: false,
            autoconfig_ui: panels::AutoconfigUi::default(),
            log_viewer: panels::LogViewerState::default(),
            obs_import_open: false,
            obs_import: panels::ObsImportState::default(),
            motion: motion::MotionState::default(),
            start_instant: Instant::now(),
            last_status_poll: Instant::now() - Duration::from_secs(5),
            rpc_rx,
            bg_tx,
            bg_rx,
        };

        app.refresh_async_statuses();
        // Falha da sessão anterior: avisa uma vez (o relatório fica marcado como visto ao agir).
        if let Some(report) = panels::LogViewerState::check_crash_on_start() {
            app.log_viewer.crash_notice = Some(report);
            app.notify(
                tr("O PrismCast fechou inesperadamente da última vez").to_string(),
                true,
            );
        }
        if let Some(ref kp) = app.settings.kit_path.clone() {
            if !kp.trim().is_empty() {
                app.load_kit_async(kp.clone());
            }
        }
        app
    }

    pub fn notify(&mut self, msg: impl Into<String>, is_error: bool) {
        self.push_toast(ToastNotice {
            message: msg.into(),
            detail: None,
            is_error,
            expires_at: Instant::now() + Duration::from_secs(4),
            action_label: None,
            action: None,
        });
    }

    /// Empilha um toast; com mais de três, o mais antigo sai.
    fn push_toast(&mut self, toast: ToastNotice) {
        self.toasts.push(toast);
        const MAX_TOASTS: usize = 3;
        if self.toasts.len() > MAX_TOASTS {
            let excess = self.toasts.len() - MAX_TOASTS;
            self.toasts.drain(..excess);
        }
    }

    /// Guarda o status da transmissão e avisa, com o motivo, quando um destino sai do ar.
    fn set_multistream_status(&mut self, next: MultistreamEngineStatus) {
        let failing: Vec<(String, String)> = next
            .destinations
            .iter()
            .filter_map(|d| {
                let error = d.error.as_ref()?;
                let before = self.multistream.destinations.iter().find(|b| b.id == d.id);
                // Uma vez por queda, e de novo quando as tentativas acabam.
                let known = before.is_some_and(|b| {
                    b.error.is_some() && (b.state == "error") == (d.state == "error")
                });
                (!known).then(|| (d.id.clone(), error.clone()))
            })
            .collect();
        self.multistream = next;
        for (id, detail) in failing {
            let name = self
                .settings
                .destinations
                .iter()
                .find(|d| d.id == id)
                .map(|d| d.name.clone())
                .unwrap_or(id);
            let action = if detail.contains("encoder") {
                errors::FriendlyAction::OpenSettings
            } else {
                errors::FriendlyAction::OpenDestinations
            };
            self.notify_friendly(errors::FriendlyError {
                title: format!("{name}: {}", tr("fora do ar")),
                detail,
                action: Some(action),
            });
        }
    }

    /// Mostra um erro traduzido, com detalhe e ação quando houver.
    pub fn notify_friendly(&mut self, err: errors::FriendlyError) {
        let has_action = err.action.is_some();
        self.push_toast(ToastNotice {
            message: err.title,
            detail: (!err.detail.is_empty()).then_some(err.detail),
            is_error: true,
            expires_at: Instant::now() + Duration::from_secs(if has_action { 8 } else { 5 }),
            action_label: err.action.as_ref().map(|a| a.label().to_string()),
            action: err.action,
        });
    }

    /// Executa um comando do motor em segundo plano. Sucesso mostra `success` (se houver);
    /// falha vira um toast de erro traduzido em vez de ser ignorada.
    pub fn run_command(&self, method: &'static str, params: Value, success: Option<String>) {
        let engine = self.engine.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let res = engine.handle_command(method, params).await;
            match errors::check_response(&res) {
                Some(err) => {
                    let _ = tx.send(BgUiMsg::Error(err));
                }
                None => {
                    if let Some(message) = success {
                        let _ = tx.send(BgUiMsg::Toast {
                            message,
                            is_error: false,
                        });
                    }
                }
            }
        });
    }

    /// Executa a ação sugerida por um toast de erro.
    fn perform_friendly_action(&mut self, action: errors::FriendlyAction) {
        match action {
            errors::FriendlyAction::OpenSettings => self.active_tab = NavTab::Settings,
            errors::FriendlyAction::OpenDestinations => self.active_tab = NavTab::Destinations,
            errors::FriendlyAction::OpenFolder(path) => {
                if let Err(e) = open::that(&path) {
                    self.notify(
                        crate::native_ui::i18n::pick(
                            format!("Não foi possível abrir a pasta: {e}"),
                            format!("Could not open the folder: {e}"),
                        ),
                        true,
                    );
                }
            }
            errors::FriendlyAction::Retry => {}
        }
    }

    /// Estado completo atual (cenas + canais de áudio) como passo de histórico.
    fn current_undo_snapshot(&self, label: String) -> undo::Snapshot {
        undo::Snapshot {
            label,
            scenes: self.settings.scenes.clone(),
            audio_channels: self.settings.audio_mixer.channels.clone(),
        }
    }

    /// Registra o estado antes de uma edição de cenas ou fontes (rótulo genérico).
    pub fn push_undo(&mut self) {
        let snap = self.current_undo_snapshot(tr("Alteração").to_string());
        self.undo_history.push_discrete(snap);
    }

    /// Registra o estado antes de uma edição com rótulo próprio. Edições seguidas com o mesmo
    /// rótulo em menos de 600 ms viram um único passo.
    pub fn push_undo_labeled(&mut self, label: &str) {
        let snap = self.current_undo_snapshot(label.to_string());
        self.undo_history.push(label, snap);
    }

    /// Registra uma edição de áudio feita em um quadro de interface. `before` são os canais
    /// antes do quadro; se algum canal mudou, o rótulo sai da alteração (volume, mudo etc.).
    /// Mudanças estruturais (canal criado ou removido) têm passo próprio e são ignoradas aqui.
    pub fn commit_audio_undo(&mut self, before: &[crate::protocol::AudioChannel]) {
        let after = &self.settings.audio_mixer.channels;
        let Some(label) = undo::audio_edit_label(before, after) else {
            return;
        };
        let snap = undo::Snapshot {
            label: label.clone(),
            scenes: self.settings.scenes.clone(),
            audio_channels: before.to_vec(),
        };
        self.undo_history.push(&label, snap);
    }

    /// Restaura um estado do histórico nas cenas e no áudio e reaplica no motor.
    fn apply_undo_snapshot(&mut self, snap: undo::Snapshot) {
        self.settings.scenes = snap.scenes;
        self.settings.audio_mixer.channels = snap.audio_channels;
        self.persist_scenes();
        self.persist_audio();
    }

    pub fn undo(&mut self) {
        let current = self.current_undo_snapshot(String::new());
        if let Some(prev) = self.undo_history.undo(current) {
            let label = prev.label.clone();
            self.apply_undo_snapshot(prev);
            self.notify(format!("{}: {}", tr("Desfeito"), label), false);
        }
    }

    pub fn redo(&mut self) {
        let current = self.current_undo_snapshot(String::new());
        if let Some(next) = self.undo_history.redo(current) {
            let label = next.label.clone();
            self.apply_undo_snapshot(next);
            self.notify(format!("{}: {}", tr("Refeito"), label), false);
        }
    }

    pub fn persist_settings(&self, patch: Value) {
        let engine = self.engine.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let _ = engine
                .handle_command("settings_set", json!({ "patch": patch }))
                .await;
            let snap = engine.store.snapshot();
            let _ = tx.send(BgUiMsg::SettingsRefreshed(snap));
        });
    }

    pub fn persist_scenes(&self) {
        sync_compositor_with_settings(&self.engine, &self.settings);
        if let Ok(val) = serde_json::to_value(&self.settings.scenes) {
            self.persist_settings(json!({ "scenes": val }));
        }
    }

    pub fn persist_studio(&self) {
        sync_compositor_with_settings(&self.engine, &self.settings);
        if let Ok(val) = serde_json::to_value(&self.settings.studio) {
            self.persist_settings(json!({ "studio": val }));
        }
    }

    pub fn persist_audio(&self) {
        if let Ok(val) = serde_json::to_value(&self.settings.audio_mixer) {
            self.persist_settings(json!({ "audioMixer": val }));
        }
    }

    /// Atualiza o estado do login da Twitch. Quando chega um código novo, abre a página de
    /// ativação no navegador uma única vez (o código continua visível em Destinos).
    pub fn set_twitch_login(&mut self, st: TwitchLoginState) {
        if let TwitchLoginState::Code {
            user_code,
            verification_uri,
            ..
        } = &st
        {
            let already = matches!(
                &self.twitch_login,
                TwitchLoginState::Code { user_code: prev, .. } if prev == user_code
            );
            if !already && crate::auth_twitch::validate_https_url(verification_uri).is_ok() {
                if let Err(e) = open::that(verification_uri) {
                    crate::startup_log::log_line(
                        "native-ui",
                        &format!("Não foi possível abrir o navegador para a Twitch: {e}"),
                    );
                }
            }
        }
        self.twitch_login = st;
    }

    pub fn persist_destinations(&self) {
        if let Ok(val) = serde_json::to_value(&self.settings.destinations) {
            self.persist_settings(json!({ "destinations": val }));
        }
    }

    pub fn persist_appearance(&self) {
        if let Ok(val) = serde_json::to_value(&self.settings.ui_appearance) {
            self.persist_settings(json!({ "uiAppearance": val }));
        }
    }

    pub fn sync_theme(&mut self, ctx: &Context) {
        if !self.blur_disabled_runtime && self.wgpu_blur_failed.load(Ordering::Relaxed) {
            self.blur_disabled_runtime = true;
            egui_prismglass::clear_blur_provider(ctx);
            self.prism_theme.real_blur_enabled = false;
            ctx.set_prism_theme(self.prism_theme.clone());
            theme::apply_prismcast_style(ctx, &self.prism_theme);
            crate::startup_log::log_line(
                "native-ui",
                "Erro wgpu detectado durante a renderização; desfoque GPU real desativado automaticamente",
            );
        }
        // Escala da interface: só chama o egui quando o valor muda (não a cada frame).
        let scale = self.settings.ui_appearance.ui_scale.clamp(0.8, 1.5);
        if (scale - self.applied_ui_scale).abs() > f32::EPSILON {
            ctx.set_zoom_factor(scale);
            self.applied_ui_scale = scale;
        }
        if self.applied_appearance.as_ref() != Some(&self.settings.ui_appearance) {
            self.prism_theme = theme::apply_prismcast_theme(ctx, &self.settings.ui_appearance);
            if self.blur_disabled_runtime && self.prism_theme.real_blur_enabled {
                self.prism_theme.real_blur_enabled = false;
                ctx.set_prism_theme(self.prism_theme.clone());
                theme::apply_prismcast_style(ctx, &self.prism_theme);
            }
            // O título da janela acompanha o idioma escolhido em tempo de execução.
            ctx.send_viewport_cmd(ViewportCommand::Title(window_title(
                self.settings.ui_appearance.language,
            )));
            self.applied_appearance = Some(self.settings.ui_appearance.clone());
        }
    }

    /// De quanto em quanto tempo a janela se redesenha sem nada pedir antes (mouse, teclado,
    /// animações e avisos do motor redesenham na hora). A GPU e a CPU poupadas aqui ficam para o
    /// encoder e para o jogo.
    fn idle_repaint_interval(&self, ctx: &Context) -> Duration {
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        repaint_interval(
            minimized,
            self.active_tab == NavTab::Studio,
            !self.projectors.is_empty(),
        )
    }

    /// Ajusta a janela inicial a ~90% do monitor (limitado a 1600×1000) e a centraliza.
    ///
    /// A janela nasce em 1280×720 (cabe em telas 1366×768). Como o eframe aqui não usa a feature
    /// `persistence`, o tamanho não é salvo entre execuções: o ajuste roda uma vez por execução,
    /// no primeiro frame em que o tamanho do monitor é conhecido, e nunca mais depois (não briga
    /// com o redimensionamento manual do usuário).
    fn fit_initial_window(&mut self, ctx: &Context) {
        let WindowFit::Pending { frames_left } = self.window_fit else {
            return;
        };
        let (monitor, inner, outer, maximized, fullscreen) = ctx.input(|i| {
            let v = i.viewport();
            (
                v.monitor_size,
                v.inner_rect,
                v.outer_rect,
                v.maximized.unwrap_or(false),
                v.fullscreen.unwrap_or(false),
            )
        });
        if maximized || fullscreen {
            self.window_fit = WindowFit::Done;
            return;
        }
        let Some(monitor) = monitor.filter(|m| m.x > 1.0 && m.y > 1.0) else {
            // Ainda sem informação do monitor: tenta de novo nos próximos frames.
            self.window_fit = if frames_left <= 1 {
                WindowFit::Done
            } else {
                WindowFit::Pending {
                    frames_left: frames_left - 1,
                }
            };
            return;
        };
        self.window_fit = WindowFit::Done;
        let target = initial_window_size(monitor);
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(target));
        // Centraliza só se a janela está no monitor de origem (0,0): `monitor_size` não informa
        // o deslocamento do monitor, e em outro monitor a posição absoluta ficaria errada.
        if let (Some(inner), Some(outer)) = (inner, outer) {
            let deco = outer.size() - inner.size();
            let on_origin_monitor = outer.min.x >= -8.0
                && outer.min.y >= -8.0
                && outer.min.x < monitor.x
                && outer.min.y < monitor.y;
            if on_origin_monitor {
                let x = ((monitor.x - (target.x + deco.x)) * 0.5).max(0.0);
                let y = ((monitor.y - (target.y + deco.y)) * 0.5).max(0.0);
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(x, y)));
            }
        }
    }

    /// Seleciona uma cena: vai para a prévia no Modo Estúdio, ou direto para o programa.
    pub fn select_scene(&mut self, id: String) {
        if self.settings.scenes.studio_mode {
            self.settings.scenes.preview_scene_id = id;
        } else {
            self.settings.scenes.active_scene_id = id.clone();
            self.settings.scenes.preview_scene_id = id;
        }
        self.selection_ids.clear();
        self.selected_item_id = self
            .editing_scene()
            .and_then(|s| s.items.first())
            .map(|i| i.id.clone());
        self.persist_scenes();
    }

    /// Itens selecionados de fato: a seleção múltipla quando inclui o item principal; senão, só o principal.
    pub fn effective_selection(&self) -> Vec<String> {
        match self.selected_item_id.as_deref() {
            Some(p) if self.selection_ids.iter().any(|i| i == p) => self.selection_ids.clone(),
            Some(p) => vec![p.to_string()],
            None => Vec::new(),
        }
    }

    /// Define a seleção: `ids` são os itens selecionados e `primary` é o item de referência (propriedades).
    pub fn set_selection(&mut self, ids: Vec<String>, primary: Option<String>) {
        self.selection_ids = ids;
        self.selected_item_id = primary;
    }

    /// Descarta da seleção os itens que não existem mais na cena em edição.
    fn prune_selection(&mut self) {
        let existing: Vec<String> = self
            .editing_scene()
            .map(|sc| sc.items.iter().map(|i| i.id.clone()).collect())
            .unwrap_or_default();
        self.selection_ids.retain(|i| existing.contains(i));
        if self
            .selected_item_id
            .as_ref()
            .is_some_and(|p| !existing.contains(p))
        {
            self.selected_item_id = None;
        }
    }

    /// Aplica ações de grupo sobre a cena em edição. Toda alteração registra o desfazer antes.
    pub fn apply_group_actions(&mut self, actions: Vec<GroupAction>) {
        let mut dirty = false;
        for act in actions {
            match act {
                GroupAction::SelectMembers(gid) => {
                    let ids = self
                        .editing_scene()
                        .map(|sc| scene_groups::members(sc, &gid))
                        .unwrap_or_default();
                    let primary = ids.first().cloned();
                    self.set_selection(ids, primary);
                }
                GroupAction::Create(ids) => {
                    self.push_undo();
                    let n = self.editing_scene().map_or(0, |sc| sc.groups.len()) + 1;
                    let name =
                        crate::native_ui::i18n::pick(format!("Grupo {n}"), format!("Group {n}"));
                    let created = self
                        .editing_scene_mut()
                        .and_then(|sc| scene_groups::create_group(sc, &ids, &name));
                    if let Some(gid) = created {
                        let ids = self
                            .editing_scene()
                            .map(|sc| scene_groups::members(sc, &gid))
                            .unwrap_or_default();
                        let primary = ids.first().cloned();
                        self.set_selection(ids, primary);
                        dirty = true;
                    }
                }
                other => {
                    self.push_undo();
                    if let Some(sc) = self.editing_scene_mut() {
                        match other {
                            GroupAction::Ungroup(gid) => scene_groups::ungroup(sc, &gid),
                            GroupAction::Delete {
                                group_id,
                                delete_members,
                            } => scene_groups::delete_group(sc, &group_id, delete_members),
                            GroupAction::Rename { group_id, name } => {
                                scene_groups::rename_group(sc, &group_id, &name);
                            }
                            GroupAction::ToggleVisible(gid) => {
                                if let Some(g) = scene_groups::group_mut(sc, &gid) {
                                    g.visible = !g.visible;
                                }
                            }
                            GroupAction::ToggleLock(gid) => {
                                if let Some(g) = scene_groups::group_mut(sc, &gid) {
                                    g.locked = !g.locked;
                                }
                            }
                            GroupAction::ToggleCollapsed(gid) => {
                                if let Some(g) = scene_groups::group_mut(sc, &gid) {
                                    g.collapsed = !g.collapsed;
                                }
                            }
                            GroupAction::SetItemGroup { item_id, group_id } => {
                                scene_groups::set_item_group(sc, &item_id, group_id.as_deref());
                            }
                            GroupAction::Create(_) | GroupAction::SelectMembers(_) => {}
                        }
                    }
                    dirty = true;
                }
            }
        }
        self.prune_selection();
        if dirty {
            self.persist_scenes();
        }
    }

    /// Leva a prévia para o programa (Modo Estúdio).
    pub fn transition_to_program(&mut self) {
        if self.settings.scenes.studio_mode && !self.settings.scenes.preview_scene_id.is_empty() {
            self.settings.scenes.active_scene_id = self.settings.scenes.preview_scene_id.clone();
            self.persist_scenes();
        }
    }

    /// Comandos da paleta (`Ctrl+K`) a partir do estado atual.
    pub fn palette_commands(&self) -> Vec<palette::PaletteCommand> {
        use icons::Icon;
        use palette::{PaletteAction as A, PaletteCommand as C};
        let c =
            |title: String, group: &'static str, icon: Icon, shortcut: Option<&str>, action: A| C {
                title,
                group,
                icon,
                shortcut: shortcut.map(str::to_string),
                action,
            };
        let mut v = Vec::new();
        let live = self.multistream.active;
        v.push(c(
            if live {
                tr("Encerrar live").into()
            } else {
                tr("Entrar ao vivo").into()
            },
            tr("Ao vivo"),
            if live { Icon::Stop } else { Icon::Broadcast },
            None,
            A::ToggleLive,
        ));
        v.push(c(
            if self.recorder.recording {
                tr("Parar gravação").into()
            } else {
                tr("Iniciar gravação").into()
            },
            tr("Ao vivo"),
            Icon::Record,
            None,
            A::ToggleRecording,
        ));
        v.push(c(
            tr("Salvar replay").into(),
            tr("Ao vivo"),
            Icon::Replay,
            None,
            A::SaveReplay,
        ));
        if self.settings.scenes.studio_mode {
            v.push(c(
                tr("Transição: prévia → programa").into(),
                tr("Ao vivo"),
                Icon::Swap,
                None,
                A::Transition,
            ));
        }
        for (i, s) in self.settings.scenes.scenes.iter().enumerate() {
            let key = (i < 9).then(|| (i + 1).to_string());
            v.push(c(
                format!("{}: {}", tr("Cena"), s.name),
                tr("Cenas"),
                Icon::Layers,
                key.as_deref(),
                A::SelectScene(s.id.clone()),
            ));
        }
        v.push(c(
            tr("Adicionar captura de tela").into(),
            tr("Fontes"),
            Icon::Monitor,
            None,
            A::AddCapture(SourceKind::Screen),
        ));
        v.push(c(
            tr("Adicionar captura de janela").into(),
            tr("Fontes"),
            Icon::Window,
            None,
            A::AddCapture(SourceKind::Window),
        ));
        v.push(c(
            tr("Adicionar imagem").into(),
            tr("Fontes"),
            Icon::Image,
            None,
            A::AddSource(SourceType::ImageSource),
        ));
        v.push(c(
            tr("Adicionar texto").into(),
            tr("Fontes"),
            Icon::Text,
            None,
            A::AddSource(SourceType::TextSource),
        ));
        v.push(c(
            tr("Cena").into(),
            tr("Fontes"),
            Icon::Layers,
            None,
            A::AddSource(SourceType::SceneSource),
        ));
        v.push(c(
            tr("Adicionar arquivo de mídia").into(),
            tr("Fontes"),
            Icon::Replay,
            None,
            A::AddSource(SourceType::MediaSource),
        ));
        v.push(c(
            tr("Adicionar slideshow de imagens").into(),
            tr("Fontes"),
            Icon::Columns,
            None,
            A::AddSource(SourceType::ImageSlideshow),
        ));
        v.push(c(
            tr("Adicionar cor sólida").into(),
            tr("Fontes"),
            Icon::Swatch,
            None,
            A::AddSource(SourceType::ColorSource),
        ));
        v.push(c(
            tr("Adicionar widget HTML / URL").into(),
            tr("Fontes"),
            Icon::Globe,
            None,
            A::AddSource(SourceType::BrowserSource),
        ));
        v.push(c(
            tr("Adicionar câmera").into(),
            tr("Fontes"),
            Icon::Camera,
            None,
            A::AddSource(SourceType::CameraInput),
        ));
        let toggle = |on: bool, what: &str| {
            format!("{} {what}", if on { tr("Desativar") } else { tr("Ativar") })
        };
        v.push(c(
            toggle(self.settings.scenes.studio_mode, tr("Modo Estúdio")),
            tr("Visualização"),
            Icon::Columns,
            None,
            A::ToggleStudioMode,
        ));
        v.push(c(
            toggle(
                self.settings.studio.dual_output_enabled,
                tr("saída dupla 9:16"),
            ),
            tr("Visualização"),
            Icon::Vertical,
            None,
            A::ToggleDualOutput,
        ));
        v.push(c(
            toggle(
                self.settings.studio.privacy_shield_active,
                tr("tela de pausa"),
            ),
            tr("Visualização"),
            Icon::Pause,
            None,
            A::TogglePrivacy,
        ));
        v.push(c(
            tr("Alternar tema claro / escuro").into(),
            tr("Visualização"),
            Icon::Sun,
            None,
            A::TogglePolarity,
        ));
        for (kind, title) in panels::projectors::palette_entries() {
            v.push(c(
                title.into(),
                tr("Visualização"),
                Icon::Monitor,
                None,
                A::OpenProjector(kind),
            ));
        }
        v.push(c(
            tr("Estatísticas").into(),
            tr("Visualização"),
            Icon::Sliders,
            None,
            A::OpenStats,
        ));
        v.push(c(
            tr("Propriedades avançadas de áudio").into(),
            tr("Áudio"),
            Icon::Sliders,
            None,
            A::OpenAudioAdvanced,
        ));
        v.push(c(
            tr("Trocar perfil…").into(),
            tr("Perfil"),
            Icon::Sliders,
            None,
            A::SwitchProfile,
        ));
        v.push(c(
            tr("Trocar coleção de cenas…").into(),
            tr("Perfil"),
            Icon::Layers,
            None,
            A::SwitchCollection,
        ));
        v.push(c(
            tr("Assistente de configuração").into(),
            tr("Ferramentas"),
            Icon::Sliders,
            None,
            A::OpenAutoconfig,
        ));
        v.push(c(
            tr("Logs da sessão e relatórios").into(),
            tr("Ferramentas"),
            Icon::Sliders,
            None,
            A::OpenLogViewer,
        ));
        v.push(c(
            tr("Importar do OBS").into(),
            tr("Ajustes"),
            Icon::Download,
            None,
            A::OpenObsImport,
        ));
        if let Some(label) = self.undo_history.undo_label() {
            v.push(c(
                format!("{}: {}", tr("Desfazer"), label),
                tr("Edição"),
                Icon::Undo,
                Some("Ctrl Z"),
                A::Undo,
            ));
        }
        if let Some(label) = self.undo_history.redo_label() {
            v.push(c(
                format!("{}: {}", tr("Refazer"), label),
                tr("Edição"),
                Icon::Undo,
                Some("Ctrl Shift Z"),
                A::Redo,
            ));
        }
        for (tab, title, icon) in [
            (NavTab::Studio, tr("Ir para Estúdio"), Icon::Studio),
            (NavTab::Widgets, tr("Ir para Widgets"), Icon::Widgets),
            (
                NavTab::Destinations,
                tr("Ir para Destinos"),
                Icon::Broadcast,
            ),
            (NavTab::Lan, tr("Ir para Rede local"), Icon::Network),
            (NavTab::Settings, tr("Ir para Ajustes"), Icon::Settings),
        ] {
            v.push(c(title.into(), tr("Navegação"), icon, None, A::GoTab(tab)));
        }
        v
    }

    /// Executa uma ação escolhida na paleta.
    pub fn apply_palette_action(&mut self, action: palette::PaletteAction) {
        use palette::PaletteAction as A;
        match action {
            A::GoTab(tab) => self.active_tab = tab,
            A::SelectScene(id) => {
                self.active_tab = NavTab::Studio;
                self.select_scene(id);
            }
            A::AddCapture(kind) => {
                self.active_tab = NavTab::Studio;
                self.picker
                    .open(picker::PickerPurpose::AddNewSource, kind, None);
            }
            A::AddSource(t) => {
                self.active_tab = NavTab::Studio;
                self.add_simple_source(t);
            }
            A::ToggleLive => {
                if self.multistream.active {
                    self.request_end_live();
                } else {
                    self.request_go_live();
                }
            }
            A::ToggleRecording => self.toggle_recording(),
            A::SaveReplay => self.save_replay(),
            A::ToggleStudioMode => {
                self.settings.scenes.studio_mode = !self.settings.scenes.studio_mode;
                if self.settings.scenes.studio_mode
                    && self.settings.scenes.preview_scene_id.is_empty()
                {
                    self.settings.scenes.preview_scene_id =
                        self.settings.scenes.active_scene_id.clone();
                }
                self.persist_scenes();
            }
            A::ToggleDualOutput => {
                self.settings.studio.dual_output_enabled =
                    !self.settings.studio.dual_output_enabled;
                if !self.settings.studio.dual_output_enabled {
                    self.edit_vertical = false;
                }
                self.persist_studio();
            }
            A::TogglePrivacy => {
                self.settings.studio.privacy_shield_active =
                    !self.settings.studio.privacy_shield_active;
                self.persist_studio();
            }
            A::Transition => self.transition_to_program(),
            A::TogglePolarity => {
                self.settings.ui_appearance.preset =
                    self.settings.ui_appearance.preset.toggled_polarity();
                self.persist_appearance();
            }
            A::Undo => self.undo(),
            A::Redo => self.redo(),
            A::OpenProjector(kind) => self.open_projector(kind, None),
            A::OpenStats => self.stats_open = true,
            A::OpenAudioAdvanced => self.audio_advanced_open = true,
            A::SwitchProfile => {
                self.profiles_ui.switcher = Some(panels::profiles_menu::LibraryTarget::Profile)
            }
            A::SwitchCollection => {
                self.profiles_ui.switcher = Some(panels::profiles_menu::LibraryTarget::Collection)
            }
            A::OpenAutoconfig => self.autoconfig_ui.open_wizard(),
            A::OpenLogViewer => self.log_viewer.open = true,
            A::OpenObsImport => self.obs_import_open = true,
        }
    }

    pub fn editing_scene_id(&self) -> String {
        if self.settings.scenes.studio_mode && !self.settings.scenes.preview_scene_id.is_empty() {
            self.settings.scenes.preview_scene_id.clone()
        } else {
            self.settings.scenes.active_scene_id.clone()
        }
    }

    pub fn editing_scene(&self) -> Option<&Scene> {
        let id = self.editing_scene_id();
        self.settings
            .scenes
            .scenes
            .iter()
            .find(|s| s.id == id)
            .or_else(|| self.settings.scenes.scenes.first())
    }

    pub fn editing_scene_mut(&mut self) -> Option<&mut Scene> {
        let id = self.editing_scene_id();
        if let Some(idx) = self.settings.scenes.scenes.iter().position(|s| s.id == id) {
            return self.settings.scenes.scenes.get_mut(idx);
        }
        self.settings.scenes.scenes.first_mut()
    }

    pub fn program_scene(&self) -> Option<&Scene> {
        self.settings
            .scenes
            .scenes
            .iter()
            .find(|s| s.id == self.settings.scenes.active_scene_id)
            .or_else(|| self.settings.scenes.scenes.first())
    }

    pub fn refresh_async_statuses(&self) {
        let engine = self.engine.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let ms = engine
                .handle_command("multistream_status", Value::Null)
                .await;
            if let Ok(parsed) = serde_json::from_value::<MultistreamEngineStatus>(ms) {
                let _ = tx.send(BgUiMsg::MultistreamStatus(parsed));
            }
            let rec = engine.handle_command("recorder_status", Value::Null).await;
            if let Ok(parsed) = serde_json::from_value::<RecorderStatus>(rec) {
                let _ = tx.send(BgUiMsg::RecorderStatus(parsed));
            }
            let vc = engine
                .handle_command("virtual_cam_status", Value::Null)
                .await;
            if let Ok(parsed) = serde_json::from_value::<VirtualCameraStatus>(vc) {
                let _ = tx.send(BgUiMsg::VirtualCamStatus(parsed));
            }
            let ext = engine
                .handle_command("external_control_status", Value::Null)
                .await;
            if let Ok(parsed) = serde_json::from_value::<ExternalControlStatus>(ext) {
                let _ = tx.send(BgUiMsg::ExternalControlStatus(parsed));
            }
            let upd = engine.handle_command("updater_status", Value::Null).await;
            if let Ok(parsed) = serde_json::from_value::<UpdateStatus>(upd) {
                let _ = tx.send(BgUiMsg::UpdateStatus(parsed));
            }
            let tw = engine
                .handle_command("twitch_capabilities", Value::Null)
                .await;
            if let Ok(parsed) = serde_json::from_value::<TwitchCapabilities>(tw) {
                let _ = tx.send(BgUiMsg::TwitchCapabilities(parsed));
            }
        });
    }

    pub fn load_kit_async(&self, path: String) {
        let engine = self.engine.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let res = engine
                .handle_command("kit_load", json!({ "path": path }))
                .await;
            let info = serde_json::from_value::<KitInfo>(res).ok();
            let _ = tx.send(BgUiMsg::KitLoaded(info));
        });
    }

    /// Pede ao motor a lista de encoders do FFmpeg (uma vez; a tela de ajustes mostra só o que existe).
    pub fn request_encoder_list(&mut self) {
        self.encoder_probe_requested = true;
        let engine = self.engine.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let res = engine.handle_command("encoder_list", Value::Null).await;
            let probe = if res.get("ok").and_then(Value::as_bool) == Some(true) {
                res.get("encoders")
                    .and_then(Value::as_array)
                    .map(|list| EncoderProbe {
                        encoders: list
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect(),
                        detected: res
                            .get("detected")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    })
            } else {
                None
            };
            let _ = tx.send(BgUiMsg::EncoderList(probe));
        });
    }

    /// Intenção "Transmitir" (botão e paleta): com o pré-voo ligado, abre o popover; senão inicia.
    pub fn request_go_live(&mut self) {
        if self.multistream.active {
            self.request_end_live();
            return;
        }
        if self.settings.ui_appearance.skip_preflight {
            self.toggle_live();
        } else if !self.preflight.open {
            self.preflight.open_now();
        }
    }

    /// Intenção "Encerrar" (botão e paleta): pede confirmação antes de parar a transmissão.
    pub fn request_end_live(&mut self) {
        if self.multistream.active {
            self.end_live_confirm_open = true;
        }
    }

    pub fn toggle_live(&mut self) {
        let engine = self.engine.clone();
        let tx = self.bg_tx.clone();
        let is_live = self.multistream.active;
        if is_live {
            self.run_command(
                "multistream_stop",
                Value::Null,
                Some(tr("Transmissão encerrada.").to_string()),
            );
            return;
        }
        self.rt.spawn(async move {
            {
                let mut ms = engine.multistream.lock().await;
                ms.set_native_mode(true);
            }
            let res = engine.handle_command("multistream_start", json!({})).await;
            let ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            if let Some(st_val) = res.get("status") {
                if let Ok(st) = serde_json::from_value::<MultistreamEngineStatus>(st_val.clone()) {
                    let _ = tx.send(BgUiMsg::MultistreamStatus(st));
                }
            }
            if ok {
                let _ = tx.send(BgUiMsg::Toast {
                    message: tr("Você está AO VIVO!").to_string(),
                    is_error: false,
                });
            } else {
                let err = errors::check_response(&res)
                    .unwrap_or_else(|| errors::humanize("Nenhum destino configurado"));
                let _ = tx.send(BgUiMsg::Error(err));
            }
        });
    }

    pub fn toggle_recording(&mut self) {
        let active = self.recorder.recording;
        let cmd = if active {
            "recorder_stop"
        } else {
            "recorder_start"
        };
        let msg = if active {
            tr("Gravação salva.")
        } else {
            tr("Gravação iniciada.")
        };
        // O status atualizado do gravador chega pelo evento "recorder:status".
        self.run_command(cmd, Value::Null, Some(msg.to_string()));
    }

    /// Pausa ou retoma a gravação conforme o estado atual exibido.
    pub fn toggle_recording_pause(&mut self) {
        let (cmd, msg) = if self.recorder.paused {
            ("recorder_resume", tr("Gravação retomada."))
        } else {
            ("recorder_pause", tr("Gravação pausada."))
        };
        self.run_command(cmd, Value::Null, Some(msg.to_string()));
    }

    pub fn save_replay(&mut self) {
        let engine = self.engine.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let res = engine
                .handle_command("recorder_save_replay", Value::Null)
                .await;
            let ok = res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            if ok {
                let path = res.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let _ = tx.send(BgUiMsg::Toast {
                    message: crate::native_ui::i18n::pick(
                        format!("Replay salvo: {path}"),
                        format!("Replay saved: {path}"),
                    ),
                    is_error: false,
                });
            } else {
                let err = res
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or(tr("Buffer de replay ainda vazio."));
                let _ = tx.send(BgUiMsg::Toast {
                    message: err.to_string(),
                    is_error: true,
                });
            }
        });
    }

    /// Abre o modal "Adicionar fonte" na categoria indicada (botões "+" e a paleta).
    pub fn open_add_source(&mut self, category: picker::AddCategory) {
        let plugins = panels::settings_plugins::plugin_source_choices(self);
        self.picker.open_add(category, plugins);
    }

    /// Cria a fonte escolhida num cartão do modal (fontes simples e de plugin).
    pub fn apply_simple_choice(&mut self, choice: picker::SimpleChoice) {
        self.active_tab = NavTab::Studio;
        match choice {
            picker::SimpleChoice::Source(t) => self.add_simple_source(t),
            picker::SimpleChoice::Plugin(pc) => {
                panels::settings_plugins::apply_plugin_source(self, &pc);
            }
        }
    }

    /// Depuração de capturas: finge uma transmissão ativa (só em memória). Com `banners`, um
    /// destino falha ao conectar e o ABR mostra o bitrate reduzido.
    fn debug_force_live(&mut self, banners: bool) {
        self.multistream.active = true;
        let live = |i: usize| crate::protocol::DestinationStatus {
            id: format!("debug-{i}"),
            state: "live".into(),
            uptime_sec: 5_047,
            ..Default::default()
        };
        self.multistream.destinations = if banners {
            vec![
                live(0),
                crate::protocol::DestinationStatus {
                    id: self
                        .settings
                        .destinations
                        .get(1)
                        .map(|d| d.id.clone())
                        .unwrap_or_default(),
                    state: "error".into(),
                    error: Some("A chave de transmissão expirou.".into()),
                    ..Default::default()
                },
                live(2),
            ]
        } else {
            (0..3).map(live).collect()
        };
        if banners {
            self.telemetry.abr_active = true;
            self.telemetry.abr_target_bitrate_kbps = 3_800;
        }
    }

    /// Depuração de capturas (`PRISMCAST_DEBUG_OPEN`): abre um popup logo no primeiro quadro.
    /// Valores: `palette`, `addsource[:categoria]`, `preflight`, `endconfirm`, `quitconfirm`,
    /// `filters` (filtros do 1º canal), `advaudio`, `settings:<n>[:advanced]` (categoria de Ajustes), `toast`.
    fn apply_debug_open(&mut self) {
        let Ok(spec) = std::env::var("PRISMCAST_DEBUG_OPEN") else {
            return;
        };
        let (what, arg) = spec.split_once(':').unwrap_or((spec.as_str(), ""));
        match what {
            "palette" => {
                let cmds = self.palette_commands();
                self.palette.open_with(cmds);
            }
            "addsource" => {
                // `addsource:<categoria>[:sel]`: com `sel`, já seleciona o primeiro item.
                let (cat_key, select) = arg.split_once(':').unwrap_or((arg, ""));
                let cat = picker::AddCategory::ALL
                    .into_iter()
                    .find(|c| c.debug_key() == cat_key)
                    .unwrap_or(picker::AddCategory::Window);
                self.open_add_source(cat);
                if select == "sel" {
                    self.picker.debug_select_first();
                }
            }
            "toast" => self.notify(tr("Gravação salva."), false),
            "quitconfirm" => self.confirm_quit_open = true,
            "filters" => {
                self.filter_channel_id = self
                    .settings
                    .audio_mixer
                    .channels
                    .first()
                    .map(|c| c.id.clone());
            }
            "advaudio" => self.audio_advanced_open = true,
            "stats" => self.stats_open = true,
            "logs" => self.log_viewer.open = true,
            "autoconfig" => self.autoconfig_ui.open_wizard(),
            "obsimport" => self.obs_import_open = true,
            "chatwindow" => self.chat_detached = true,
            "emptyscene" => {
                // Só em memória: esvazia a cena em edição para ver o estado vazio do palco.
                if let Some(sc) = self.editing_scene_mut() {
                    sc.items.clear();
                }
            }
            "preflight" => {
                // Só em memória (não persiste): liga os dois primeiros destinos com chave.
                for d in self.settings.destinations.iter_mut().take(2) {
                    d.enabled = true;
                    d.has_key = true;
                }
                self.preflight.open_now();
                self.preflight.hold_for_capture();
            }
            "endconfirm" => {
                self.debug_force_live(false);
                self.end_live_confirm_open = true;
            }
            "banners" => {
                // Só em memória: liga os três primeiros destinos com chave para o ABR ter base.
                for d in self.settings.destinations.iter_mut().take(3) {
                    d.enabled = true;
                    d.has_key = true;
                }
                self.debug_force_live(true);
            }
            _ => {}
        }
    }

    pub fn apply_picker_selection(&mut self, sel: PickerSelection) {
        self.push_undo();
        match sel.purpose {
            PickerPurpose::AddNewSource => {
                let source_type = match sel.kind {
                    SourceKind::Screen => SourceType::ScreenCapture,
                    SourceKind::Window => SourceType::WindowCapture,
                };
                let new_id = format!("item-{}", Uuid::new_v4());
                let z = self
                    .editing_scene()
                    .map(|sc| {
                        sc.items
                            .iter()
                            .map(|i| i.transform.z_index)
                            .max()
                            .unwrap_or(-1)
                            + 1
                    })
                    .unwrap_or(0);
                let item = SceneItem {
                    id: new_id.clone(),
                    source_id: format!("src-{}", Uuid::new_v4()),
                    name: sel.source_name.clone(),
                    source_type,
                    visible: true,
                    locked: false,
                    transform: SourceTransform {
                        z_index: z,
                        ..Default::default()
                    },
                    vertical_transform: SourceTransform {
                        z_index: z,
                        ..Default::default()
                    },
                    show_on_horizontal: true,
                    show_on_vertical: true,
                    settings: SourceSettings {
                        capture_id: Some(sel.source_id),
                        capture_name: Some(sel.source_name.clone()),
                        ..Default::default()
                    },
                    video_filters: Vec::new(),
                    group_id: None,
                    plugin_filters: Vec::new(),
                };
                if let Some(sc) = self.editing_scene_mut() {
                    sc.items.push(item);
                }
                self.selected_item_id = Some(new_id);
                self.persist_scenes();
                self.notify(
                    crate::native_ui::i18n::pick(
                        format!("Capturando nativamente: {}", sel.source_name),
                        format!("Capturing natively: {}", sel.source_name),
                    ),
                    false,
                );
            }
            PickerPurpose::RebindItem { item_id } => {
                if let Some(sc) = self.editing_scene_mut() {
                    if let Some(it) = sc.items.iter_mut().find(|i| i.id == item_id) {
                        it.source_type = match sel.kind {
                            SourceKind::Screen => SourceType::ScreenCapture,
                            SourceKind::Window => SourceType::WindowCapture,
                        };
                        it.name = sel.source_name.clone();
                        it.settings.capture_id = Some(sel.source_id);
                        it.settings.capture_name = Some(sel.source_name.clone());
                    }
                }
                self.persist_scenes();
                self.notify(
                    crate::native_ui::i18n::pick(
                        format!("Fonte atualizada para: {}", sel.source_name),
                        format!("Source updated to: {}", sel.source_name),
                    ),
                    false,
                );
            }
        }
    }

    pub fn add_simple_source(&mut self, source_type: SourceType) {
        self.push_undo();
        let new_id = format!("item-{}", Uuid::new_v4());
        let z = self
            .editing_scene()
            .map(|sc| {
                sc.items
                    .iter()
                    .map(|i| i.transform.z_index)
                    .max()
                    .unwrap_or(-1)
                    + 1
            })
            .unwrap_or(0);

        let (name, settings, tf) = match source_type {
            SourceType::ColorSource => (
                tr("Cor sólida").to_string(),
                SourceSettings {
                    color: Some("#1c1c19".to_string()),
                    ..Default::default()
                },
                SourceTransform {
                    x: 0.1,
                    y: 0.1,
                    width: 0.35,
                    height: 0.35,
                    z_index: z,
                    ..Default::default()
                },
            ),
            SourceType::TextSource => (
                tr("Texto").to_string(),
                SourceSettings {
                    text: Some("PrismCast Studio".to_string()),
                    font_size: Some(48),
                    color: Some("#f1ede4".to_string()),
                    ..Default::default()
                },
                SourceTransform {
                    x: 0.1,
                    y: 0.8,
                    width: 0.4,
                    height: 0.12,
                    z_index: z,
                    ..Default::default()
                },
            ),
            SourceType::BrowserSource => (
                tr("Widget HTML").to_string(),
                SourceSettings {
                    url: Some("https://".to_string()),
                    width: Some(1920),
                    height: Some(1080),
                    fps: Some(30),
                    ..Default::default()
                },
                SourceTransform {
                    z_index: z,
                    ..Default::default()
                },
            ),
            SourceType::CameraInput => (
                tr("Câmera").to_string(),
                SourceSettings {
                    rounded: Some(true),
                    ..Default::default()
                },
                SourceTransform {
                    x: 0.72,
                    y: 0.64,
                    width: 0.25,
                    height: 0.32,
                    z_index: z,
                    ..Default::default()
                },
            ),
            SourceType::SceneSource => {
                // Usa a primeira cena que não seja a que está sendo editada
                let current = self.editing_scene().map(|sc| sc.id.clone());
                let Some(target) = self
                    .settings
                    .scenes
                    .scenes
                    .iter()
                    .find(|sc| Some(&sc.id) != current.as_ref())
                    .cloned()
                else {
                    self.notify(tr("Crie outra cena antes de usá-la como fonte."), true);
                    return;
                };
                (
                    target.name.clone(),
                    SourceSettings {
                        scene_id: Some(target.id.clone()),
                        ..Default::default()
                    },
                    SourceTransform {
                        x: 0.1,
                        y: 0.1,
                        width: 0.35,
                        height: 0.35,
                        z_index: z,
                        ..Default::default()
                    },
                )
            }
            SourceType::ImageSource => {
                let picked = rfd::FileDialog::new()
                    .add_filter(tr("Imagens"), &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
                    .pick_file();
                let Some(path) = picked else {
                    return;
                };
                let fname = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(tr("Imagem"))
                    .to_string();
                (
                    fname,
                    SourceSettings {
                        path: Some(path.to_string_lossy().to_string()),
                        ..Default::default()
                    },
                    SourceTransform {
                        x: 0.25,
                        y: 0.2,
                        width: 0.5,
                        height: 0.5,
                        z_index: z,
                        ..Default::default()
                    },
                )
            }
            SourceType::MediaSource => {
                let picked = rfd::FileDialog::new()
                    .add_filter(
                        tr("Vídeo e áudio"),
                        &[
                            "mp4", "mkv", "mov", "webm", "avi", "m4v", "mp3", "wav", "flac", "ogg",
                            "m4a", "aac",
                        ],
                    )
                    .pick_file();
                let Some(path) = picked else {
                    return;
                };
                let fname = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(tr("Mídia"))
                    .to_string();
                let path_str = path.to_string_lossy().to_string();
                let ch_id = ensure_media_audio_channel(&mut self.settings, &fname);
                (
                    fname,
                    SourceSettings {
                        path: Some(path_str.clone()),
                        audio_channel_id: Some(ch_id),
                        extra: extra_settings(&[
                            ("playlist", json!([path_str])),
                            ("loop", json!(true)),
                            ("closeWhenInactive", json!(false)),
                        ]),
                        ..Default::default()
                    },
                    SourceTransform {
                        x: 0.25,
                        y: 0.2,
                        width: 0.5,
                        height: 0.5,
                        z_index: z,
                        ..Default::default()
                    },
                )
            }
            SourceType::ImageSlideshow => {
                let Some(folder) = rfd::FileDialog::new().pick_folder() else {
                    return;
                };
                let fname = folder
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("Slideshow")
                    .to_string();
                (
                    fname,
                    SourceSettings {
                        path: Some(folder.to_string_lossy().to_string()),
                        extra: extra_settings(&[
                            ("slideDurationMs", json!(5000)),
                            ("loop", json!(true)),
                            ("random", json!(false)),
                        ]),
                        ..Default::default()
                    },
                    SourceTransform {
                        x: 0.25,
                        y: 0.2,
                        width: 0.5,
                        height: 0.5,
                        z_index: z,
                        ..Default::default()
                    },
                )
            }
            SourceType::NdiSource => {
                let ch_id = ensure_media_audio_channel(&mut self.settings, "NDI");
                (
                    tr("Fonte NDI").to_string(),
                    SourceSettings {
                        audio_channel_id: Some(ch_id),
                        extra: extra_settings(&[("ndiName", json!(""))]),
                        ..Default::default()
                    },
                    SourceTransform {
                        x: 0.25,
                        y: 0.2,
                        width: 0.5,
                        height: 0.5,
                        z_index: z,
                        ..Default::default()
                    },
                )
            }
            _ => return,
        };
        if matches!(source_type, SourceType::MediaSource | SourceType::NdiSource) {
            self.persist_audio();
        }

        let item = SceneItem {
            id: new_id.clone(),
            source_id: format!("src-{}", Uuid::new_v4()),
            name,
            source_type,
            visible: true,
            locked: false,
            transform: tf.clone(),
            vertical_transform: tf,
            show_on_horizontal: true,
            show_on_vertical: true,
            settings,
            video_filters: Vec::new(),
            group_id: None,
            plugin_filters: Vec::new(),
        };
        if let Some(sc) = self.editing_scene_mut() {
            sc.items.push(item);
        }
        self.selected_item_id = Some(new_id);
        self.persist_scenes();
    }

    pub fn apply_stage_actions(&mut self, actions: Vec<StageAction>) {
        let mut dirty = false;
        for act in actions {
            match act {
                StageAction::Select(id) => {
                    self.set_selection(id.iter().cloned().collect(), id);
                    if self.selected_item_id.is_some() {
                        self.right_tab = RightTab::Properties;
                    }
                }
                StageAction::UpdateTransform {
                    item_id,
                    vertical,
                    transform,
                    commit_undo,
                } => {
                    if commit_undo {
                        self.push_undo();
                    }
                    if let Some(sc) = self.editing_scene_mut() {
                        if let Some(it) = sc.items.iter_mut().find(|i| i.id == item_id) {
                            if vertical {
                                it.vertical_transform = transform;
                            } else {
                                it.transform = transform;
                            }
                            dirty = true;
                        }
                    }
                }
                StageAction::BringForward(id) => {
                    self.push_undo();
                    if let Some(sc) = self.editing_scene_mut() {
                        if let Some(it) = sc.items.iter_mut().find(|i| i.id == id) {
                            it.transform.z_index += 1;
                            it.vertical_transform.z_index += 1;
                            dirty = true;
                        }
                    }
                }
                StageAction::SendBackward(id) => {
                    self.push_undo();
                    if let Some(sc) = self.editing_scene_mut() {
                        if let Some(it) = sc.items.iter_mut().find(|i| i.id == id) {
                            it.transform.z_index = (it.transform.z_index - 1).max(0);
                            it.vertical_transform.z_index =
                                (it.vertical_transform.z_index - 1).max(0);
                            dirty = true;
                        }
                    }
                }
                StageAction::FillCanvas { item_id, vertical } => {
                    self.push_undo();
                    if let Some(sc) = self.editing_scene_mut() {
                        if let Some(it) = sc.items.iter_mut().find(|i| i.id == item_id) {
                            let tf = if vertical {
                                &mut it.vertical_transform
                            } else {
                                &mut it.transform
                            };
                            tf.x = 0.0;
                            tf.y = 0.0;
                            tf.width = 1.0;
                            tf.height = 1.0;
                            dirty = true;
                        }
                    }
                }
                StageAction::CenterCanvas { item_id, vertical } => {
                    self.push_undo();
                    if let Some(sc) = self.editing_scene_mut() {
                        if let Some(it) = sc.items.iter_mut().find(|i| i.id == item_id) {
                            let tf = if vertical {
                                &mut it.vertical_transform
                            } else {
                                &mut it.transform
                            };
                            tf.x = (1.0 - tf.width) * 0.5;
                            tf.y = (1.0 - tf.height) * 0.5;
                            dirty = true;
                        }
                    }
                }
                StageAction::ToggleLock(id) => {
                    self.push_undo();
                    if let Some(sc) = self.editing_scene_mut() {
                        if let Some(it) = sc.items.iter_mut().find(|i| i.id == id) {
                            it.locked = !it.locked;
                            dirty = true;
                        }
                    }
                }
                StageAction::RemoveItem(id) => {
                    self.push_undo();
                    if let Some(sc) = self.editing_scene_mut() {
                        sc.items.retain(|i| i.id != id);
                        dirty = true;
                    }
                    self.selection_ids.retain(|i| *i != id);
                    if self.selected_item_id.as_deref() == Some(id.as_str()) {
                        self.selected_item_id = None;
                    }
                }
                StageAction::OpenProjector(stage_id) => self.open_projector_for_stage(&stage_id),
                StageAction::OpenSceneProjector(stage_id) => {
                    self.open_scene_projector_for_stage(&stage_id)
                }
                StageAction::OpenPickerForNewScreen => {
                    self.picker
                        .open(PickerPurpose::AddNewSource, SourceKind::Screen, None);
                }
                StageAction::OpenPickerForNewWindow => {
                    self.picker
                        .open(PickerPurpose::AddNewSource, SourceKind::Window, None);
                }
                StageAction::OpenAddSource => {
                    self.open_add_source(picker::AddCategory::Window);
                }
                StageAction::OpenPickerForItem(item_id) => {
                    let (tab, cur_id) = self
                        .editing_scene()
                        .and_then(|sc| sc.items.iter().find(|i| i.id == item_id))
                        .map(|it| {
                            let k = if it.source_type == SourceType::ScreenCapture {
                                SourceKind::Screen
                            } else {
                                SourceKind::Window
                            };
                            (k, it.settings.capture_id.clone())
                        })
                        .unwrap_or((SourceKind::Window, None));
                    self.picker
                        .open(PickerPurpose::RebindItem { item_id }, tab, cur_id);
                }
            }
        }
        if dirty {
            self.persist_scenes();
        }
    }

    /// Executa um atalho que o engine repassou à interface (escopo App, ou ação só de visualização).
    /// Atalhos globais que o engine executa nunca chegam aqui, então não rodam duas vezes.
    pub fn dispatch_hotkey(&mut self, id: &str, pressed: bool) {
        let Some(binding) = self
            .settings
            .hotkeys
            .entries()
            .into_iter()
            .find(|b| b.id == id)
        else {
            return;
        };
        if crate::hotkeys::effective_scope(&binding) == HotkeyScope::Global
            && !crate::hotkey_dispatch::runs_in_ui(&binding.action)
        {
            return;
        }
        self.run_hotkey_target(&binding.id, &binding.action, pressed);
    }

    /// Roteia uma ação de atalho para o mesmo código que os botões usam.
    pub fn run_hotkey_target(&mut self, id: &str, target: &HotkeyTarget, pressed: bool) {
        match target {
            HotkeyTarget::PushToTalk { channel_id } => {
                self.run_push_hold(id, channel_id, true, pressed);
                return;
            }
            HotkeyTarget::PushToMute { channel_id } => {
                self.run_push_hold(id, channel_id, false, pressed);
                return;
            }
            _ => {}
        }
        // Ações de disparo único só reagem ao pressionar.
        if !pressed {
            return;
        }
        match target {
            HotkeyTarget::StartStream => {
                if !self.multistream.active {
                    self.toggle_live();
                }
            }
            HotkeyTarget::StopStream => {
                if self.multistream.active {
                    self.toggle_live();
                }
            }
            HotkeyTarget::ToggleStream => self.toggle_live(),
            HotkeyTarget::StartRecording => {
                if !self.recorder.recording {
                    self.toggle_recording();
                }
            }
            HotkeyTarget::StopRecording => {
                if self.recorder.recording {
                    self.toggle_recording();
                }
            }
            HotkeyTarget::ToggleRecording => self.toggle_recording(),
            HotkeyTarget::TogglePauseRecording => {
                if self.recorder.recording {
                    self.toggle_recording_pause();
                }
            }
            HotkeyTarget::SaveReplay => self.save_replay(),
            HotkeyTarget::Screenshot => self.take_screenshot(),
            HotkeyTarget::SwitchScene { scene_id } => self.switch_program_scene(scene_id),
            HotkeyTarget::SetPreviewScene { scene_id } => {
                let exists = self
                    .settings
                    .scenes
                    .scenes
                    .iter()
                    .any(|s| &s.id == scene_id);
                if exists && self.settings.scenes.studio_mode {
                    self.settings.scenes.preview_scene_id = scene_id.clone();
                    self.persist_scenes();
                }
            }
            HotkeyTarget::Transition => self.transition_to_program(),
            HotkeyTarget::ToggleStudioMode => {
                self.apply_palette_action(palette::PaletteAction::ToggleStudioMode)
            }
            HotkeyTarget::ToggleSourceVisibility { scene_id, item_id } => {
                self.set_scene_item_visible(scene_id, item_id, None)
            }
            HotkeyTarget::ShowSource { scene_id, item_id } => {
                self.set_scene_item_visible(scene_id, item_id, Some(true))
            }
            HotkeyTarget::HideSource { scene_id, item_id } => {
                self.set_scene_item_visible(scene_id, item_id, Some(false))
            }
            HotkeyTarget::MuteChannel { channel_id } => {
                self.set_channel_muted(channel_id, Some(true))
            }
            HotkeyTarget::UnmuteChannel { channel_id } => {
                self.set_channel_muted(channel_id, Some(false))
            }
            HotkeyTarget::ToggleMuteChannel { channel_id } => {
                self.set_channel_muted(channel_id, None)
            }
            HotkeyTarget::ToggleVirtualCamera => self.toggle_virtual_camera(),
            HotkeyTarget::ToggleCamera => {
                self.settings.studio.camera_enabled = !self.settings.studio.camera_enabled;
                self.persist_studio();
            }
            HotkeyTarget::TogglePrivacyShield => {
                self.apply_palette_action(palette::PaletteAction::TogglePrivacy)
            }
            HotkeyTarget::ToggleVerticalPreview => {
                if self.settings.studio.dual_output_enabled {
                    self.edit_vertical = !self.edit_vertical;
                }
            }
            HotkeyTarget::PushToTalk { .. } | HotkeyTarget::PushToMute { .. } => {}
        }
    }

    /// Define o mudo de um canal (`None` alterna) e persiste só quando muda.
    fn set_channel_muted(&mut self, channel_id: &str, muted: Option<bool>) {
        let Some(ch) = self
            .settings
            .audio_mixer
            .channels
            .iter_mut()
            .find(|c| c.id == channel_id)
        else {
            return;
        };
        let next = muted.unwrap_or(!ch.muted);
        if ch.muted == next {
            return;
        }
        ch.muted = next;
        self.persist_audio();
    }

    /// Pressionar para falar (`talk`) ou para silenciar: muda o canal ao apertar e volta 200 ms
    /// depois de soltar.
    fn run_push_hold(&mut self, id: &str, channel_id: &str, talk: bool, pressed: bool) {
        let st = self
            .hold_states
            .entry(id.to_string())
            .or_insert_with(|| HoldState {
                channel_id: channel_id.to_string(),
                talk,
                held: false,
                release_at: None,
            });
        if pressed {
            st.held = true;
            st.release_at = None;
            // Pressionar para falar desmuta; pressionar para silenciar muta.
            self.set_channel_muted(channel_id, Some(!talk));
        } else if st.held {
            st.held = false;
            st.release_at = Some(Instant::now() + Duration::from_millis(200));
        }
    }

    /// Aplica os soltares pendentes (após 200 ms) e mantém o laço de repintura enquanto houver.
    fn tick_hotkey_holds(&mut self, ctx: &Context) {
        if self.hold_states.is_empty() {
            return;
        }
        let now = Instant::now();
        let due: Vec<String> = self
            .hold_states
            .iter()
            .filter(|(_, s)| !s.held && s.release_at.is_some_and(|t| now >= t))
            .map(|(k, _)| k.clone())
            .collect();
        for key in due {
            if let Some(st) = self.hold_states.remove(&key) {
                // Ao soltar, pressionar para falar volta ao mudo; pressionar para silenciar, ao ativo.
                self.set_channel_muted(&st.channel_id, Some(st.talk));
            }
        }
        if self.hold_states.values().any(|s| s.release_at.is_some()) {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }

    /// Atalhos de escopo App: só com a janela focada (o `handle_global_shortcuts` já saiu se
    /// houver campo de texto ou paleta abertos). Escopo Global sem suporte do SO também cai aqui.
    fn handle_app_hotkeys(&mut self, ctx: &Context) {
        if self.hotkey_ui.capturing.is_some() {
            return;
        }
        let app_bindings: Vec<(String, crate::hotkeys::ParsedAccelerator)> = self
            .settings
            .hotkeys
            .entries()
            .into_iter()
            .filter(|b| {
                !b.accelerator.trim().is_empty()
                    && crate::hotkeys::effective_scope(b) == HotkeyScope::App
            })
            .filter_map(|b| {
                let parsed = crate::hotkeys::parse_accelerator(&b.accelerator).ok()?;
                Some((b.id, parsed))
            })
            .collect();
        for (id, parsed) in app_bindings {
            let Some(token) = parsed.canonical.rsplit('+').next() else {
                continue;
            };
            let Some(key) = panels::settings_hotkeys::token_to_key(token) else {
                continue;
            };
            let (pressed, released) = ctx.input(|i| {
                let mods = keys::modifiers_of(parsed.ctrl, parsed.alt, parsed.shift);
                let meta_ok = !parsed.meta || i.modifiers.mac_cmd;
                (
                    meta_ok && keys::shortcut_pressed(&i.events, key, mods),
                    i.key_released(key),
                )
            });
            if pressed {
                self.dispatch_hotkey(&id, true);
            }
            if released {
                self.dispatch_hotkey(&id, false);
            }
        }
    }

    fn switch_program_scene(&mut self, scene_id: &str) {
        if !self.settings.scenes.scenes.iter().any(|s| s.id == scene_id) {
            return;
        }
        self.settings.scenes.active_scene_id = scene_id.to_string();
        if !self.settings.scenes.studio_mode {
            self.settings.scenes.preview_scene_id = scene_id.to_string();
        }
        self.persist_scenes();
    }

    /// Mostra ou oculta um item de cena (`None` alterna).
    fn set_scene_item_visible(&mut self, scene_id: &str, item_id: &str, visible: Option<bool>) {
        let Some(item) = self
            .settings
            .scenes
            .scenes
            .iter_mut()
            .find(|s| s.id == scene_id)
            .and_then(|s| s.items.iter_mut().find(|i| i.id == item_id))
        else {
            return;
        };
        item.visible = visible.unwrap_or(!item.visible);
        self.persist_scenes();
    }

    fn toggle_virtual_camera(&mut self) {
        let active = self.virtual_cam.active;
        let orientation = match self.settings.virtual_camera.orientation {
            CanvasOrientation::Horizontal => "horizontal",
            CanvasOrientation::Vertical => "vertical",
        };
        let engine = self.engine.clone();
        let tx = self.bg_tx.clone();
        self.rt.spawn(async move {
            let res = if active {
                engine.handle_command("virtual_cam_stop", Value::Null).await
            } else {
                engine
                    .handle_command("virtual_cam_start", json!({ "orientation": orientation }))
                    .await
            };
            if let Ok(st) = serde_json::from_value::<VirtualCameraStatus>(res) {
                let _ = tx.send(BgUiMsg::VirtualCamStatus(st));
            }
        });
    }

    /// Salva o frame do programa como PNG na pasta de gravação (em segundo plano).
    fn take_screenshot(&self) {
        let snap = self
            .pump
            .previews
            .program_h
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|s| s.width > 0 && s.height > 0);
        let tx = self.bg_tx.clone();
        let Some(snap) = snap else {
            let _ = tx.send(BgUiMsg::Toast {
                message: tr("Nenhum frame do programa disponível.").to_string(),
                is_error: true,
            });
            return;
        };
        let dir = self
            .settings
            .recording_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| dirs::video_dir().map(|d| d.join("PrismCast")))
            .unwrap_or_else(|| std::path::PathBuf::from("."));
        std::thread::spawn(move || {
            let result = image::RgbaImage::from_raw(snap.width, snap.height, snap.rgba)
                .ok_or_else(|| tr("Frame do programa inválido.").to_string())
                .and_then(|img| {
                    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                    let path = dir.join(format!("PrismCast-{}.png", now_ms()));
                    img.save_with_format(&path, image::ImageFormat::Png)
                        .map_err(|e| e.to_string())?;
                    Ok(path)
                });
            let msg = match result {
                Ok(path) => BgUiMsg::Toast {
                    message: crate::native_ui::i18n::pick(
                        format!("Captura salva: {}", path.display()),
                        format!("Screenshot saved: {}", path.display()),
                    ),
                    is_error: false,
                },
                Err(err) => BgUiMsg::Toast {
                    message: err,
                    is_error: true,
                },
            };
            let _ = tx.send(msg);
        });
    }

    fn drain_events(&mut self, ctx: &Context) {
        while let Ok(ev) = self.rpc_rx.try_recv() {
            match ev.event.as_str() {
                "hotkey:triggered" => {
                    let id = ev
                        .payload
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let pressed = ev
                        .payload
                        .get("pressed")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    if !id.is_empty() {
                        self.dispatch_hotkey(&id, pressed);
                    }
                }
                "hotkey:settings" => {
                    // Ação de atalho executada no engine: adota o estado completo que ele enviou.
                    if let Ok(settings) = serde_json::from_value::<AppSettings>(ev.payload) {
                        self.settings = settings;
                    }
                }
                "hotkey:notice" => {
                    let message = ev
                        .payload
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let is_error = ev
                        .payload
                        .get("isError")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let _ = self.bg_tx.send(BgUiMsg::Toast { message, is_error });
                }
                "autoconfig:progress" | "autoconfig:result" => {
                    self.autoconfig_ui.on_event(&ev.event, &ev.payload);
                }
                "audio:levels" => {
                    if let Ok(levels) = serde_json::from_value::<Vec<AudioLevelSample>>(ev.payload)
                    {
                        for sample in levels {
                            self.audio_levels.insert(sample.id.clone(), sample);
                        }
                    }
                }
                "telemetry:stats" => {
                    if let Ok(st) = serde_json::from_value::<TelemetryStats>(ev.payload) {
                        self.telemetry = st;
                    }
                }
                "multichat:event" => {
                    if let Ok(mce) = serde_json::from_value::<MultiChatEvent>(ev.payload) {
                        match mce {
                            MultiChatEvent::Messages { messages } => {
                                self.chat_messages.extend(messages);
                                if self.chat_messages.len() > 200 {
                                    let drain = self.chat_messages.len() - 200;
                                    self.chat_messages.drain(0..drain);
                                }
                            }
                            MultiChatEvent::Delete { id, .. } => {
                                self.chat_messages.retain(|m| m.id != id);
                            }
                            MultiChatEvent::Status { .. } => {}
                        }
                    }
                }
                "dest:twitch-state" => {
                    if let Ok(st) = serde_json::from_value::<TwitchLoginState>(ev.payload) {
                        self.set_twitch_login(st);
                    }
                }
                "multistream:status" => {
                    if let Ok(st) = serde_json::from_value::<MultistreamEngineStatus>(ev.payload) {
                        self.set_multistream_status(st);
                    }
                }
                "virtual-cam:status" => {
                    if let Ok(st) = serde_json::from_value::<VirtualCameraStatus>(ev.payload) {
                        self.virtual_cam = st;
                    }
                }
                "external-control:status" => {
                    if let Ok(st) = serde_json::from_value::<ExternalControlStatus>(ev.payload) {
                        self.external_ctrl = st;
                    }
                }
                "gpu:status" => {
                    if let Ok(st) = serde_json::from_value::<GpuPipelineStatus>(ev.payload) {
                        self.gpu_status = st;
                    }
                }
                "recorder:status" => {
                    if let Ok(st) = serde_json::from_value::<RecorderStatus>(ev.payload) {
                        self.recorder = st;
                    }
                }
                "recorder:notice" => {
                    let message = ev
                        .payload
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let is_error = ev
                        .payload
                        .get("isError")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let path = ev
                        .payload
                        .get("path")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let folder = std::path::Path::new(path)
                        .parent()
                        .filter(|p| !path.is_empty() && !p.as_os_str().is_empty())
                        .map(|p| p.to_string_lossy().into_owned());
                    if is_error {
                        // "o que houve: motivo técnico" vira título e detalhe.
                        let (title, detail) = message.split_once(": ").unwrap_or((&message, ""));
                        let mut chars = title.chars();
                        let title = chars
                            .next()
                            .map(|c| c.to_uppercase().chain(chars).collect())
                            .unwrap_or_default();
                        self.notify_friendly(errors::FriendlyError {
                            title,
                            detail: detail.to_string(),
                            action: folder.map(errors::FriendlyAction::OpenFolder),
                        });
                    } else {
                        self.notify(message, false);
                    }
                }
                "discovery:hosts" => {
                    if let Ok(hosts) = serde_json::from_value::<Vec<DiscoveredHost>>(ev.payload) {
                        self.lan_hosts = hosts;
                    }
                }
                "updater:status" => {
                    if let Ok(st) = serde_json::from_value::<UpdateStatus>(ev.payload) {
                        self.updater = st;
                    }
                }
                _ => {}
            }
        }

        while let Ok(msg) = self.bg_rx.try_recv() {
            match msg {
                BgUiMsg::Toast { message, is_error } => self.notify(message, is_error),
                BgUiMsg::Error(err) => self.notify_friendly(err),
                BgUiMsg::SettingsRefreshed(s) => {
                    self.settings = s;
                }
                BgUiMsg::MultistreamStatus(st) => self.set_multistream_status(st),
                BgUiMsg::RecorderStatus(st) => self.recorder = st,
                BgUiMsg::VirtualCamStatus(st) => self.virtual_cam = st,
                BgUiMsg::ExternalControlStatus(st) => self.external_ctrl = st,
                BgUiMsg::UpdateStatus(st) => self.updater = st,
                BgUiMsg::TwitchCapabilities(caps) => self.twitch_caps = caps,
                BgUiMsg::TwitchLogin(st) => self.set_twitch_login(st),
                BgUiMsg::KitLoaded(k) => self.loaded_kit = k,
                BgUiMsg::LanHostStarted { ip, port, pin } => {
                    self.lan_hosting = true;
                    self.lan_ip = ip;
                    self.lan_port = port;
                    self.lan_pin = pin;
                }
                BgUiMsg::LanHostStopped => {
                    self.lan_hosting = false;
                    self.lan_pin = None;
                }
                BgUiMsg::DiscoveredHosts(hosts) => self.lan_hosts = hosts,
                BgUiMsg::FirewallChecked(ok) => self.firewall_ok = Some(ok),
                BgUiMsg::EncoderList(probe) => self.encoder_probe = probe,
                BgUiMsg::ObsImport { op, value } => self.obs_import_result(op, value),
                BgUiMsg::ExitRequested => {
                    self.force_close = true;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
    }

    fn upload_live_previews(&mut self, ctx: &Context) {
        let seq = self.pump.previews.seq.load(Ordering::Acquire);
        if seq == self.last_preview_seq {
            return;
        }
        self.last_preview_seq = seq;

        fn update_tex(
            ctx: &Context,
            name: &str,
            slot: &mut Option<TextureHandle>,
            snap: Option<PreviewSnapshot>,
        ) {
            let Some(s) = snap else { return };
            if s.width == 0 || s.height == 0 {
                return;
            }
            let img =
                ColorImage::from_rgba_unmultiplied([s.width as usize, s.height as usize], &s.rgba);
            match slot {
                Some(tex) => tex.set(img, TextureOptions::LINEAR),
                None => *slot = Some(ctx.load_texture(name, img, TextureOptions::LINEAR)),
            }
        }

        let snap_h = self
            .pump
            .previews
            .program_h
            .lock()
            .ok()
            .and_then(|g| g.clone());
        update_tex(ctx, "stage_program_h", &mut self.tex_program_h, snap_h);

        if self.settings.studio.dual_output_enabled {
            let snap_v = self
                .pump
                .previews
                .program_v
                .lock()
                .ok()
                .and_then(|g| g.clone());
            update_tex(ctx, "stage_program_v", &mut self.tex_program_v, snap_v);
        }

        if self.settings.scenes.studio_mode {
            let snap_p = self
                .pump
                .previews
                .studio_preview
                .lock()
                .ok()
                .and_then(|g| g.clone());
            update_tex(
                ctx,
                "stage_studio_preview",
                &mut self.tex_studio_preview,
                snap_p,
            );
        }

        // Atualiza snapshot rápido de telemetria e status de captura
        if let Ok(comp) = self.engine.compositor.lock() {
            self.telemetry = comp.telemetry();
            let (backend_name, adapter, driver) = comp.backend_info();
            if let Ok(gc) = self.engine.gpu_capture.lock() {
                self.gpu_status = gc.status(&backend_name, &adapter, &driver);
            }
        }
        let keys: Vec<String> = self
            .editing_scene()
            .map(|sc| sc.items.iter().filter_map(capture_key_for_item).collect())
            .unwrap_or_default();
        if let Ok(cm) = self.engine.capture.lock() {
            self.capture_statuses.clear();
            for k in keys {
                if let Some(st) = cm.status(&k) {
                    self.capture_statuses.insert(k, st);
                }
            }
        }
    }

    fn handle_global_shortcuts(&mut self, ctx: &Context) {
        // Ctrl+K abre/fecha a paleta de comandos de qualquer tela.
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            if self.palette.open {
                self.palette.close();
            } else if !self.picker.open {
                let cmds = self.palette_commands();
                self.palette.open_with(cmds);
            }
            return;
        }
        if self.palette.open || self.picker.open || ctx.egui_wants_keyboard_input() {
            return;
        }
        self.handle_app_hotkeys(ctx);
        // 1–9 trocam de cena (prévia no Modo Estúdio, programa caso contrário).
        if self.active_tab == NavTab::Studio {
            let digit = ctx.input(|i| {
                if i.modifiers.any() {
                    return None;
                }
                SCENE_KEYS.iter().position(|k| i.key_pressed(*k))
            });
            if let Some(idx) = digit {
                if let Some(id) = self.settings.scenes.scenes.get(idx).map(|s| s.id.clone()) {
                    self.select_scene(id);
                }
                return;
            }
        }
        // Modificadores do próprio evento (ver `keys`): com `i.modifiers` um Ctrl+Z rápido sumia.
        let (undo_pressed, redo_pressed) = ctx.input(|i| {
            let ev = &i.events;
            let cmd = egui::Modifiers::COMMAND;
            (
                keys::shortcut_pressed(ev, egui::Key::Z, cmd),
                keys::shortcut_pressed(ev, egui::Key::Z, cmd | egui::Modifiers::SHIFT)
                    || keys::shortcut_pressed(ev, egui::Key::Y, cmd),
            )
        });
        if undo_pressed {
            self.undo();
            return;
        }
        if redo_pressed {
            self.redo();
            return;
        }
        if self.active_tab != NavTab::Studio {
            return;
        }
        let Some(sel_id) = self.selected_item_id.clone() else {
            return;
        };
        let del_pressed = ctx.input(|i| i.key_pressed(egui::Key::Delete));
        if del_pressed {
            self.apply_stage_actions(vec![StageAction::RemoveItem(sel_id)]);
            return;
        }
        let (dx, dy) = ctx.input(|i| {
            let step = if i.modifiers.shift { 0.01 } else { 0.002 };
            let mut x = 0.0f32;
            let mut y = 0.0f32;
            if i.key_pressed(egui::Key::ArrowLeft) {
                x -= step;
            }
            if i.key_pressed(egui::Key::ArrowRight) {
                x += step;
            }
            if i.key_pressed(egui::Key::ArrowUp) {
                y -= step;
            }
            if i.key_pressed(egui::Key::ArrowDown) {
                y += step;
            }
            (x, y)
        });
        if dx != 0.0 || dy != 0.0 {
            let vertical = self.edit_vertical;
            if let Some(sc) = self.editing_scene_mut() {
                if let Some(it) = sc.items.iter_mut().find(|i| i.id == sel_id && !i.locked) {
                    let tf = if vertical {
                        &mut it.vertical_transform
                    } else {
                        &mut it.transform
                    };
                    tf.x += dx;
                    tf.y += dy;
                    self.persist_scenes();
                }
            }
        }
    }
}

/// Ações sobre grupos de itens da cena em edição (painel Fontes).
#[derive(Debug, Clone)]
pub enum GroupAction {
    /// Agrupa os itens indicados em um grupo novo.
    Create(Vec<String>),
    Ungroup(String),
    Delete {
        group_id: String,
        delete_members: bool,
    },
    Rename {
        group_id: String,
        name: String,
    },
    ToggleVisible(String),
    ToggleLock(String),
    ToggleCollapsed(String),
    /// Coloca o item no grupo, ou tira-o do grupo quando `group_id` é `None`.
    SetItemGroup {
        item_id: String,
        group_id: Option<String>,
    },
    /// Seleciona todos os membros do grupo no palco.
    SelectMembers(String),
}

impl eframe::App for PrismCastNativeApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Intercepta fechamento acidental durante live/gravação
        if ctx.input(|i| i.viewport().close_requested())
            && !self.force_close
            && self.engine.is_busy()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm_quit_open = true;
        }

        self.drain_events(&ctx);
        self.stage_interaction.multi_ids = self.effective_selection();
        self.motion.observe_frame(
            self.multistream.active,
            self.recorder.recording,
            Instant::now(),
        );
        self.sync_theme(&ctx);
        motion::set_reduce_motion(&ctx, self.settings.ui_appearance.reduce_motion);
        self.fit_initial_window(&ctx);
        self.upload_live_previews(&ctx);
        self.tick_hotkey_holds(&ctx);
        self.handle_global_shortcuts(&ctx);
        // Depuração: espera 2 s e reaplica o estado falso de transmissão a cada quadro, porque a
        // leitura do motor sobrescreve o estado vivo (só com PRISMCAST_DEBUG_OPEN=endconfirm).
        if !self.debug_open_applied && self.start_instant.elapsed() > Duration::from_secs(2) {
            self.debug_open_applied = true;
            self.apply_debug_open();
        }
        match std::env::var("PRISMCAST_DEBUG_OPEN").as_deref() {
            Ok("endconfirm") if self.debug_open_applied => self.debug_force_live(false),
            Ok(spec) if spec.starts_with("settings:") => {
                let mut parts = spec["settings:".len()..].split(':');
                if let Some(n) = parts.next().and_then(|n| n.parse().ok()) {
                    panels::open_settings_index(&ctx, n);
                }
                if parts.next() == Some("advanced") {
                    panels::settings_output::open_advanced(&ctx);
                }
            }
            Ok("banners") if self.debug_open_applied => self.debug_force_live(true),
            _ => {}
        }

        // Os status chegam por eventos do AppEngine (multistream/recorder/vcam/controle externo/GPU);
        // a consulta completa fica só como rede de segurança.
        if self.last_status_poll.elapsed() >= STATUS_SAFETY_POLL {
            self.last_status_poll = Instant::now();
            self.refresh_async_statuses();
        }

        let now = Instant::now();
        self.toasts.retain(|t| now < t.expires_at);

        // Fundo volumétrico 3D (`egui-prismglass`) + espectro óptico do PrismCast
        let screen_rect = ctx.content_rect();
        let time_sec = self.start_instant.elapsed().as_secs_f64();
        theme::paint_studio_backdrop(
            ui,
            screen_rect,
            &self.prism_theme,
            &self.settings.ui_appearance,
            time_sec,
        );

        // Barra superior (contexto, Tally com cronômetro e ações) + barra de status inferior
        panels::show_top_bar(self, ui);
        panels::show_status_bar(self, ui);

        // Trilho de navegação em vidro (`egui-prismglass::GlassSidebar`)
        panels::show_nav_rail(self, ui);

        // Conteúdo principal por aba
        match self.active_tab {
            NavTab::Studio => panels::show_studio_workspace(self, ui),
            NavTab::Widgets => panels::show_widgets_screen(self, ui),
            NavTab::Destinations => panels::show_destinations_screen(self, ui),
            NavTab::Lan => panels::show_lan_screen(self, ui),
            NavTab::Settings => panels::show_settings_screen(self, ui),
        }

        // Assistente de primeiro uso (uma vez; pode ser pulado)
        panels::show_onboarding(self, &ctx);

        // Assistente "Importar do OBS"
        panels::show_obs_import_window(self, &ctx);

        // Paleta de comandos (Ctrl+K)
        if let Some(action) = self.palette.show(&ctx) {
            self.apply_palette_action(action);
        }

        // Modal "Adicionar fonte": capturas nativas com miniaturas reais e cartões de fontes simples
        if let Some(outcome) = self.picker.show(&ctx) {
            match outcome {
                picker::PickerOutcome::Capture(sel) => self.apply_picker_selection(sel),
                picker::PickerOutcome::Simple(choice) => self.apply_simple_choice(choice),
            }
        }

        // Chat em janela própria (viewport separada; o egui a embute se não houver suporte)
        panels::show_chat_window(self, &ctx);

        // Pré-voo (popover ancorado em Transmitir) e confirmação de encerramento
        panels::show_preflight(self, &ctx);
        panels::show_end_live_confirm(self, &ctx);

        // Modal de confirmação de saída durante live/gravação
        if self.confirm_quit_open {
            panels::show_confirm_quit_modal(self, &ctx);
        }

        // Assistente de auto-configuração e visualizador de logs (janelas próprias)
        panels::show_autoconfig_wizard(self, &ctx);
        panels::show_log_viewer(self, &ctx);

        // Projetores, Multiview e Estatísticas (janelas próprias)
        panels::show_projectors(self, &ctx);
        panels::show_profile_windows(self, &ctx);

        // Toasts flutuantes empilhados (canto inferior direito, acima da barra de status)
        if let Some((idx, action)) = panels::show_toast_overlay(&ctx, &self.toasts) {
            if idx < self.toasts.len() {
                self.toasts.remove(idx);
            }
            self.perform_friendly_action(action);
        }

        ctx.request_repaint_after(self.idle_repaint_interval(&ctx));
    }
}

/// Ver [`PrismCastNativeApp::idle_repaint_interval`]. Projetores são desenhados junto com a janela
/// principal, então mantêm o ritmo cheio mesmo com ela minimizada.
fn repaint_interval(minimized: bool, studio: bool, projectors: bool) -> Duration {
    Duration::from_millis(match (projectors, minimized, studio) {
        (true, _, _) => 16,
        // Os eventos do motor continuam sendo lidos, sem encher a fila.
        (false, true, _) => 100,
        // Palco e medidores a 60 quadros por segundo.
        (false, false, true) => 16,
        // Telas de formulário: só relógio e indicadores de estado mudam sozinhos.
        (false, false, false) => 50,
    })
}

/// Intervalo da consulta de segurança de status (o caminho normal é por eventos).
const STATUS_SAFETY_POLL: Duration = Duration::from_secs(15);

/// Teclas de troca rápida de cena (1–9).
pub const SCENE_KEYS: [egui::Key; 9] = [
    egui::Key::Num1,
    egui::Key::Num2,
    egui::Key::Num3,
    egui::Key::Num4,
    egui::Key::Num5,
    egui::Key::Num6,
    egui::Key::Num7,
    egui::Key::Num8,
    egui::Key::Num9,
];

/// Aba inicial (`PRISMCAST_START_TAB=studio|widgets|destinations|lan|settings`), útil para
/// capturas de tela automatizadas da documentação.
fn start_tab_from_env() -> NavTab {
    match std::env::var("PRISMCAST_START_TAB").as_deref() {
        Ok("widgets") => NavTab::Widgets,
        Ok("destinations") => NavTab::Destinations,
        Ok("lan") => NavTab::Lan,
        Ok("settings") => NavTab::Settings,
        _ => NavTab::Studio,
    }
}

fn ensure_default_scene(settings: &mut AppSettings) {
    if settings.scenes.scenes.is_empty() {
        let scene_id = "scene-main".to_string();
        let default_screen = SceneItem {
            id: "item-screen-primary".to_string(),
            source_id: "src-screen-primary".to_string(),
            name: tr("Tela principal").to_string(),
            source_type: SourceType::ScreenCapture,
            visible: true,
            locked: false,
            transform: SourceTransform::default(),
            vertical_transform: SourceTransform::default(),
            show_on_horizontal: true,
            show_on_vertical: true,
            settings: SourceSettings {
                capture_id: Some("screen:0:0".to_string()),
                capture_name: Some("Tela 1".to_string()),
                ..Default::default()
            },
            video_filters: Vec::new(),
            group_id: None,
            plugin_filters: Vec::new(),
        };
        settings.scenes.scenes.push(Scene {
            id: scene_id.clone(),
            name: tr("Cena principal").to_string(),
            items: vec![default_screen],
            created_at: now_ms(),
            transition_override: None,
            groups: Vec::new(),
        });
        settings.scenes.active_scene_id = scene_id.clone();
        settings.scenes.preview_scene_id = scene_id;
    } else if settings.scenes.active_scene_id.is_empty() {
        settings.scenes.active_scene_id = settings.scenes.scenes[0].id.clone();
    }

    if settings.destinations.is_empty() {
        settings.destinations = default_destinations();
    }
}

pub fn default_destinations() -> Vec<Destination> {
    vec![
        Destination {
            id: "twitch".to_string(),
            platform: PlatformId::Twitch,
            name: "Twitch".to_string(),
            enabled: false,
            server: "rtmp://live.twitch.tv/app".to_string(),
            has_key: false,
            orientation: CanvasOrientation::Horizontal,
            bitrate_kbps: 6000,
            account: None,
        },
        Destination {
            id: "youtube".to_string(),
            platform: PlatformId::Youtube,
            name: "YouTube".to_string(),
            enabled: false,
            server: "rtmp://a.rtmp.youtube.com/live2".to_string(),
            has_key: false,
            orientation: CanvasOrientation::Horizontal,
            bitrate_kbps: 8000,
            account: None,
        },
        Destination {
            id: "kick".to_string(),
            platform: PlatformId::Kick,
            name: "Kick".to_string(),
            enabled: false,
            server: "rtmps://fa723fc1b171.global-contribute.live-video.net/app".to_string(),
            has_key: false,
            orientation: CanvasOrientation::Horizontal,
            bitrate_kbps: 6000,
            account: None,
        },
        Destination {
            id: "tiktok".to_string(),
            platform: PlatformId::Tiktok,
            name: "TikTok Live".to_string(),
            enabled: false,
            server: "rtmp://push.tiktokv.com/live".to_string(),
            has_key: false,
            orientation: CanvasOrientation::Vertical,
            bitrate_kbps: 4500,
            account: None,
        },
    ]
}

pub fn sync_compositor_with_settings(engine: &AppEngine, settings: &AppSettings) {
    if let Ok(mut comp) = engine.compositor.lock() {
        comp.apply_settings(settings.studio.clone());
        let prog = settings
            .scenes
            .scenes
            .iter()
            .find(|s| s.id == settings.scenes.active_scene_id)
            .cloned()
            .or_else(|| settings.scenes.scenes.first().cloned());
        let prev = if settings.scenes.studio_mode {
            settings
                .scenes
                .scenes
                .iter()
                .find(|s| s.id == settings.scenes.preview_scene_id)
                .cloned()
        } else {
            None
        };
        comp.set_scene_library(&settings.scenes.scenes);
        comp.set_scenes_with_config(
            prog,
            prev,
            settings.scenes.transition_type,
            settings.scenes.transition_duration_ms,
            Some(settings.scenes.custom_transition.clone()),
            now_ms(),
        );
    }
}

pub(crate) fn load_app_icon() -> Option<egui::IconData> {
    let png_bytes = include_bytes!("../../build/128x128@2x.png");
    let img = image::load_from_memory(png_bytes).ok()?.to_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

/// Título da janela principal no idioma da interface (sem depender do idioma global ainda não aplicado).
fn window_title(lang: crate::protocol::UiLanguage) -> String {
    let suffix = match lang {
        crate::protocol::UiLanguage::PtBr => "Nativo em Rust",
        crate::protocol::UiLanguage::En => "Native in Rust",
    };
    format!("PrismCast Studio v{} — {suffix}", env!("CARGO_PKG_VERSION"))
}

/// Tamanho inicial da janela (pontos lógicos), antes de conhecermos o monitor.
const INITIAL_WINDOW_SIZE: (f32, f32) = (1280.0, 720.0);
/// Tamanho mínimo da janela (pontos lógicos).
const MIN_WINDOW_SIZE: (f32, f32) = (960.0, 600.0);
/// Teto do ajuste automático da janela inicial em monitores grandes.
const MAX_AUTO_WINDOW_SIZE: (f32, f32) = (1600.0, 1000.0);

/// Estado do ajuste da janela inicial ao monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowFit {
    /// Aguardando o tamanho do monitor (tenta por `frames_left` frames).
    Pending {
        frames_left: u32,
    },
    Done,
}

/// Tamanho fixo da janela (`PRISMCAST_WINDOW_SIZE=1366x768`), para capturas de tela
/// automatizadas em várias resoluções. Desliga o ajuste automático ao monitor.
fn forced_window_size() -> Option<Vec2> {
    let raw = std::env::var("PRISMCAST_WINDOW_SIZE").ok()?;
    let (w, h) = raw.trim().split_once(['x', 'X'])?;
    let (w, h) = (w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?);
    (w >= 320.0 && h >= 240.0).then(|| Vec2::new(w, h))
}

/// ~90% do monitor, entre o mínimo e o teto, sem passar do próprio monitor (pontos lógicos).
fn initial_window_size(monitor: Vec2) -> Vec2 {
    let w = (monitor.x * 0.9)
        .min(MAX_AUTO_WINDOW_SIZE.0)
        .max(MIN_WINDOW_SIZE.0)
        .min(monitor.x);
    let h = (monitor.y * 0.9)
        .min(MAX_AUTO_WINDOW_SIZE.1)
        .max(MIN_WINDOW_SIZE.1)
        .min(monitor.y);
    Vec2::new(w.floor(), h.floor())
}

fn build_main_viewport(lang: crate::protocol::UiLanguage) -> egui::ViewportBuilder {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(window_title(lang))
        // Cabe em telas 1366×768; no primeiro frame `fit_initial_window` amplia para ~90% do monitor.
        .with_inner_size(Vec2::new(INITIAL_WINDOW_SIZE.0, INITIAL_WINDOW_SIZE.1))
        .with_min_inner_size(Vec2::new(MIN_WINDOW_SIZE.0, MIN_WINDOW_SIZE.1));
    if let Some(size) = forced_window_size() {
        viewport = viewport
            .with_inner_size(size)
            .with_min_inner_size(size.min(Vec2::new(MIN_WINDOW_SIZE.0, MIN_WINDOW_SIZE.1)))
            .with_position(egui::pos2(0.0, 0.0));
    }

    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    viewport
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartupRenderAttempt {
    Wgpu(wgpu::Backends),
    Glow,
}

impl StartupRenderAttempt {
    fn label(self) -> String {
        match self {
            Self::Wgpu(backends) => format!("wgpu ({backends:?})"),
            Self::Glow => "glow (OpenGL)".to_string(),
        }
    }
}

fn startup_render_attempts(
    renderer_override: Option<&str>,
    wgpu_backends_override: Option<wgpu::Backends>,
) -> Vec<StartupRenderAttempt> {
    let wgpu_list = || -> Vec<StartupRenderAttempt> {
        match wgpu_backends_override.filter(|b| !b.is_empty()) {
            Some(b) => vec![StartupRenderAttempt::Wgpu(b)],
            None => crate::gpu_compositor::preferred_wgpu_backend_candidates()
                .into_iter()
                .map(StartupRenderAttempt::Wgpu)
                .collect(),
        }
    };

    if let Some(raw) = renderer_override {
        match raw.trim().to_ascii_lowercase().as_str() {
            "glow" | "gl" | "opengl" => return vec![StartupRenderAttempt::Glow],
            "wgpu" => {
                let mut attempts = wgpu_list();
                attempts.push(StartupRenderAttempt::Glow);
                return attempts;
            }
            _ => {}
        }
    }

    let mut attempts = wgpu_list();
    attempts.push(StartupRenderAttempt::Glow);
    attempts
}

fn adapter_device_priority(device_type: wgpu::DeviceType) -> u8 {
    match device_type {
        wgpu::DeviceType::DiscreteGpu => 0,
        wgpu::DeviceType::IntegratedGpu => 1,
        wgpu::DeviceType::VirtualGpu => 2,
        wgpu::DeviceType::Other => 3,
        wgpu::DeviceType::Cpu => 4,
    }
}

fn select_best_wgpu_adapter(
    adapters: &[wgpu::Adapter],
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<wgpu::Adapter, String> {
    let mut compatible: Vec<&wgpu::Adapter> = adapters
        .iter()
        .filter(|adapter| match surface {
            Some(surf) => {
                adapter.is_surface_supported(surf)
                    && !surf.get_capabilities(adapter).formats.is_empty()
            }
            None => true,
        })
        .collect();

    if compatible.is_empty() {
        let summary = adapters
            .iter()
            .map(|a| {
                let info = a.get_info();
                format!("{} ({:?}/{:?})", info.name, info.backend, info.device_type)
            })
            .collect::<Vec<_>>()
            .join(", ");
        return Err(if summary.is_empty() {
            "nenhum adaptador wgpu encontrado".to_string()
        } else {
            format!("nenhum adaptador compatível com a superfície entre: {summary}")
        });
    }

    compatible.sort_by_key(|a| adapter_device_priority(a.get_info().device_type));
    Ok(compatible[0].clone())
}

fn build_wgpu_configuration(backends: wgpu::Backends) -> eframe::egui_wgpu::WgpuConfiguration {
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor = crate::gpu_compositor::build_wgpu_instance_descriptor(backends);
    setup.native_adapter_selector = Some(Arc::new(select_best_wgpu_adapter));
    setup.device_descriptor = Arc::new(|adapter| wgpu::DeviceDescriptor {
        label: Some("prismcast-egui-wgpu-device"),
        required_limits: crate::gpu_compositor::safe_required_limits(adapter),
        ..Default::default()
    });
    eframe::egui_wgpu::WgpuConfiguration {
        wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

fn describe_panic_payload(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "pânico interno sem mensagem".to_string()
    }
}

/// Inicia a janela desktop 100% nativa em Rust (`eframe` + `wgpu 30` com fallback automático).
///
/// No Windows, tenta na ordem:
/// 1. `wgpu` DirectX 12 (`Dx12Compiler::Fxc`, evitando `atio6axx.dll` e `dxcompiler.dll` sem `dxil.dll`,
///    com fallback automático para adaptador software WARP);
/// 2. `wgpu` Vulkan;
/// 3. `glow` (OpenGL nativo via `egui_glow`).
pub fn run_native_app(engine: Arc<AppEngine>, rt: tokio::runtime::Handle) -> Result<(), String> {
    let renderer_env = std::env::var("PRISMCAST_RENDERER").ok();
    let backends_env = wgpu::Backends::from_env();
    let attempts = startup_render_attempts(renderer_env.as_deref(), backends_env);
    let mut errors = Vec::new();

    for (idx, attempt) in attempts.iter().copied().enumerate() {
        let label = attempt.label();
        crate::startup_log::log_line(
            "native-ui",
            &format!(
                "Tentativa {}/{}: iniciando interface com {}",
                idx + 1,
                attempts.len(),
                label
            ),
        );

        let startup_lang = engine.store.snapshot().ui_appearance.language;
        let options = match attempt {
            StartupRenderAttempt::Wgpu(backends) => eframe::NativeOptions {
                viewport: build_main_viewport(startup_lang),
                renderer: eframe::Renderer::Wgpu,
                wgpu_options: build_wgpu_configuration(backends),
                run_and_return: true,
                ..Default::default()
            },
            StartupRenderAttempt::Glow => eframe::NativeOptions {
                viewport: build_main_viewport(startup_lang),
                renderer: eframe::Renderer::Glow,
                run_and_return: true,
                ..Default::default()
            },
        };

        let app_created = Arc::new(AtomicBool::new(false));
        let created_flag = app_created.clone();
        let eng = engine.clone();
        let rt_h = rt.clone();

        let run_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            eframe::run_native(
                "PrismCast Studio",
                options,
                Box::new(move |cc| {
                    created_flag.store(true, Ordering::SeqCst);
                    Ok(Box::new(PrismCastNativeApp::new(cc, eng, rt_h)))
                }),
            )
        }));

        match run_res {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(err)) => {
                let msg = format!("{label}: {err}");
                crate::startup_log::log_line("native-ui", &format!("Falha em {msg}"));
                errors.push(msg);
                if app_created.load(Ordering::SeqCst) {
                    break;
                }
            }
            Err(payload) => {
                let msg = format!(
                    "{label}: panic ({})",
                    describe_panic_payload(payload.as_ref())
                );
                crate::startup_log::log_line("native-ui", &format!("Falha em {msg}"));
                errors.push(msg);
                if app_created.load(Ordering::SeqCst) {
                    break;
                }
            }
        }
    }

    Err(format!(
        "Falha ao iniciar interface nativa Rust após {} tentativa(s):\n{}",
        errors.len(),
        errors.join("\n")
    ))
}

pub fn transition_label(t: TransitionType) -> &'static str {
    match t {
        TransitionType::Cut => tr("Corte"),
        TransitionType::Fade => tr("Esmaecer"),
        TransitionType::FadeToBlack => "Fade to Black",
        TransitionType::Slide => tr("Deslizar"),
        TransitionType::Stinger => "Stinger",
        TransitionType::LumaWipe => "Luma Wipe",
        TransitionType::CustomShader => "Shader WGSL",
    }
}

pub fn source_type_badge(t: SourceType) -> &'static str {
    match t {
        SourceType::ScreenCapture => tr("TELA"),
        SourceType::WindowCapture => tr("JANELA"),
        SourceType::CameraInput => "CAM",
        SourceType::BrowserSource => "HTML",
        SourceType::ImageSource => "IMG",
        SourceType::ColorSource => tr("COR"),
        SourceType::TextSource => "TXT",
        SourceType::AudioInput => "MIC",
        SourceType::AudioOutput => "AUD",
        SourceType::MediaSource => tr("MÍDIA"),
        SourceType::ImageSlideshow => "SLIDES",
        SourceType::SceneSource => tr("CENA"),
        SourceType::NdiSource => "NDI",
        SourceType::PluginSource => "PLUGIN",
    }
}

/// Cria um canal de áudio `Media` para uma fonte de arquivo e devolve o seu id.
pub fn ensure_media_audio_channel(settings: &mut AppSettings, item_name: &str) -> String {
    let ch_id = format!("media-{}", Uuid::new_v4());
    settings.audio_mixer.channels.push(AudioChannel {
        id: ch_id.clone(),
        kind: AudioChannelKind::Media,
        name: format!("{} · {item_name}", tr("Áudio")),
        filters: AudioFilters::default_for(AudioChannelKind::Media),
        ..Default::default()
    });
    ch_id
}

/// Monta `SourceSettings::extra` a partir de pares chave/valor.
pub fn extra_settings(pairs: &[(&str, Value)]) -> std::collections::HashMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

pub fn ensure_window_audio_channel(settings: &mut AppSettings, item_name: &str) -> String {
    let ch_id = format!("app-{}", Uuid::new_v4());
    settings.audio_mixer.channels.push(AudioChannel {
        id: ch_id.clone(),
        kind: AudioChannelKind::App,
        name: format!("{} · {item_name}", tr("Áudio")),
        app_exe: Some(item_name.to_string()),
        filters: AudioFilters::default_for(AudioChannelKind::App),
        ..Default::default()
    });
    ch_id
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    #[test]
    fn hidden_window_repaints_less_but_projectors_keep_full_rate() {
        let ms = |minimized, studio, projectors| {
            repaint_interval(minimized, studio, projectors).as_millis()
        };
        assert_eq!(ms(false, true, false), 16);
        assert!(ms(false, false, false) > 16);
        assert!(ms(true, true, false) >= 100);
        assert_eq!(ms(true, true, true), 16);
    }

    #[test]
    fn initial_window_size_fits_monitor() {
        // 1366×768: ~90% (1229×691), cabe na tela.
        let s = initial_window_size(Vec2::new(1366.0, 768.0));
        assert_eq!((s.x, s.y), (1229.0, 691.0));
        // Monitor grande: limitado a 1600×1000.
        let s = initial_window_size(Vec2::new(3840.0, 2160.0));
        assert_eq!((s.x, s.y), (1600.0, 1000.0));
        // Monitor pequeno: respeita o mínimo, mas nunca passa do monitor.
        let s = initial_window_size(Vec2::new(1024.0, 600.0));
        assert_eq!((s.x, s.y), (960.0, 600.0));
    }

    #[test]
    fn startup_attempts_respect_glow_override() {
        assert_eq!(
            startup_render_attempts(Some("glow"), None),
            vec![StartupRenderAttempt::Glow]
        );
        assert_eq!(
            startup_render_attempts(Some("OpenGL"), None),
            vec![StartupRenderAttempt::Glow]
        );
    }

    #[test]
    fn startup_attempts_respect_wgpu_backend_override_and_keep_glow_fallback() {
        assert_eq!(
            startup_render_attempts(None, Some(wgpu::Backends::VULKAN)),
            vec![
                StartupRenderAttempt::Wgpu(wgpu::Backends::VULKAN),
                StartupRenderAttempt::Glow,
            ]
        );
    }

    #[test]
    fn startup_attempts_always_end_with_glow_fallback() {
        let attempts = startup_render_attempts(None, None);
        assert!(attempts.len() >= 2);
        assert_eq!(attempts.last().copied(), Some(StartupRenderAttempt::Glow));
    }

    #[test]
    fn adapter_priority_prefers_hardware_over_cpu_fallback() {
        assert!(
            adapter_device_priority(wgpu::DeviceType::DiscreteGpu)
                < adapter_device_priority(wgpu::DeviceType::IntegratedGpu)
        );
        assert!(
            adapter_device_priority(wgpu::DeviceType::IntegratedGpu)
                < adapter_device_priority(wgpu::DeviceType::Cpu)
        );
    }
}

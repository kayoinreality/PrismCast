#![allow(non_snake_case)]
//! Fonte única da verdade para contratos de rede, IPC e Schema v3 do PrismCast Studio.
//!
//! Todos os structs de configuração e estado usam `#[serde(default)]` e
//! `#[serde(rename_all = "camelCase")]` para compatibilidade retroativa com
//! JSONs existentes do frontend e persistência segura entre versões.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const PROTOCOL_VERSION: u32 = 1;
pub const SCHEMA_VERSION: u32 = 3;

pub const DISCOVERY_PORT: u16 = 41234;
pub const SIGNALING_PORT: u16 = 41235;
pub const RUST_RPC_PORT: u16 = 41236;
pub const OBS_WS_DEFAULT_PORT: u16 = 4455;

pub const ANNOUNCE_INTERVAL_MS: u64 = 2000;
pub const HOST_TTL_MS: u64 = 6000;
pub const MAX_VIEWERS: usize = 4;

pub const PIN_MAX_ATTEMPTS: u32 = 5;
pub const PIN_BLOCK_MS: u64 = 60_000;

pub const MIN_DB: f32 = -60.0;
pub const MAX_DB: f32 = 12.0;

pub const PRISMCAST_TWITCH_CLIENT_ID: &str = "xsohreda00eufw5ifqsxtakmgwyys6";

// ------------------------------------------------------------------ Qualidade & Presets

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum DegradationPreference {
    Balanced,
    MaintainFramerate,
    #[default]
    MaintainResolution,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    #[default]
    Auto,
    H264,
    Vp9,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PresetId {
    Leve,
    #[default]
    Filme,
    Jogo,
    Maxima,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct QualitySettings {
    pub max_height: Option<u32>,
    pub fps: u32,
    pub max_bitrate_kbps: u32,
    pub degradation: DegradationPreference,
    pub codec: VideoCodec,
    pub audio: bool,
}

impl Default for QualitySettings {
    fn default() -> Self {
        Self {
            max_height: Some(1080),
            fps: 30,
            max_bitrate_kbps: 8000,
            degradation: DegradationPreference::MaintainResolution,
            codec: VideoCodec::Auto,
            audio: true,
        }
    }
}

impl QualitySettings {
    pub fn normalize(&mut self) {
        self.fps = match self.fps {
            0..=20 => 15,
            21..=27 => 24,
            28..=39 => 30,
            40..=54 => 48,
            _ => 60,
        };
        self.max_bitrate_kbps = self.max_bitrate_kbps.clamp(1000, 40_000);
        if let Some(h) = self.max_height {
            self.max_height = Some(h.clamp(360, 4320));
        }
    }
}

// ------------------------------------------------------------------ Plataformas & Destinos

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    #[default]
    Screen,
    Window,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CanvasOrientation {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PlatformId {
    #[default]
    Twitch,
    Youtube,
    Kick,
    Tiktok,
    #[serde(alias = "prismcast")]
    Custom,
}

/// Alias mantido para compatibilidade com módulos legados (`store.rs` / `multistream.rs`).
pub type StreamProvider = PlatformId;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PlatformAccount {
    pub login: String,
    pub display_name: String,
    pub avatar_url: String,
    pub id: Option<String>,
    pub scopes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct LiveInfo {
    pub title: String,
    pub category_id: String,
    pub category_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct TwitchCategory {
    pub id: String,
    pub name: String,
    pub box_art_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct TwitchCapabilities {
    pub linked: bool,
    pub login: Option<String>,
    pub can_edit_info: bool,
    pub can_chat: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TwitchActionResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub needs_relogin: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(tag = "step", rename_all = "lowercase")]
pub enum TwitchLoginState {
    #[default]
    Idle,
    #[serde(rename_all = "camelCase")]
    Code {
        user_code: String,
        verification_uri: String,
        expires_at: u64,
    },
    Done {
        account: PlatformAccount,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Destination {
    pub id: String,
    pub platform: PlatformId,
    pub name: String,
    pub enabled: bool,
    pub server: String,
    pub has_key: bool,
    pub orientation: CanvasOrientation,
    pub bitrate_kbps: u32,
    pub account: Option<PlatformAccount>,
}

impl Destination {
    pub fn normalize(&mut self) {
        self.bitrate_kbps = self.bitrate_kbps.clamp(1000, 25_000);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct DestinationStatus {
    pub id: String,
    pub state: String, // "idle" | "connecting" | "live" | "reconnecting" | "error"
    pub uptime_sec: u64,
    pub bytes_sent: u64,
    pub bitrate_kbps: u32,
    pub error: Option<String>,
    /// Tentativa de reconexão em curso (0 = nenhuma).
    pub reconnect_attempt: u32,
    /// Máximo de tentativas de reconexão (0 = sem limite).
    pub reconnect_max_retries: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct MultistreamEngineStatus {
    pub active: bool,
    pub encoder: String,
    pub ffmpeg_found: bool,
    pub horizontal_live: bool,
    pub vertical_live: bool,
    pub destinations: Vec<DestinationStatus>,
}

/// Estrutura usada pelo `multistream.rs` atual (mantida até refatoração para `Destination`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct MultistreamTarget {
    pub id: String,
    pub provider: StreamProvider,
    pub name: String,
    pub enabled: bool,
    pub rtmpUrl: String,
    pub streamKey: String,
    pub orientation: CanvasOrientation,
    pub bitrateKbps: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct MultistreamTargetStatus {
    pub id: String,
    pub provider: StreamProvider,
    pub name: String,
    pub orientation: CanvasOrientation,
    pub state: String, // "idle" | "connecting" | "live" | "error"
    pub uptimeSec: u64,
    pub bytesSent: u64,
    pub lastError: Option<String>,
    /// Tentativa de reconexão em curso (0 = nenhuma).
    pub reconnectAttempt: u32,
    /// Máximo de tentativas de reconexão (0 = sem limite).
    pub reconnectMaxRetries: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct MultistreamStatus {
    pub active: bool,
    pub encoder: String,
    pub horizontalLive: bool,
    pub verticalLive: bool,
    pub targets: Vec<MultistreamTargetStatus>,
}

// ------------------------------------------------------------------ Widgets Legados (store.rs v2 compat)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum WidgetKind {
    #[default]
    StreamElements,
    AlertBox,
    ChatOverlay,
    GoalBar,
    ViewerCounter,
    LowerThird,
    CustomUrl,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamWidget {
    pub id: String,
    pub name: String,
    pub kind: WidgetKind,
    pub enabled: bool,
    pub url: String,
    pub primaryText: String,
    pub secondaryText: String,
    pub accentColor: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub verticalX: f32,
    pub verticalY: f32,
    pub showOnHorizontal: bool,
    pub showOnVertical: bool,
    pub opacity: f32,
}

// ------------------------------------------------------------------ Cenas, Fontes & Transições

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SourceType {
    #[default]
    ScreenCapture,
    WindowCapture,
    CameraInput,
    BrowserSource,
    ImageSource,
    ColorSource,
    TextSource,
    AudioInput,
    AudioOutput,
    /// Arquivo de vídeo/áudio local (loop, playlist), decodificado pelo FFmpeg.
    MediaSource,
    /// Sequência de imagens de uma pasta com tempo por imagem.
    ImageSlideshow,
    /// Outra cena usada como fonte (cena dentro de cena).
    SceneSource,
    /// Fonte NDI da rede (nome da fonte em `settings.extra["ndiName"]`).
    NdiSource,
    /// Fonte fornecida por um plugin WASM (`settings.extra["pluginId"]`, `["sourceKind"]`).
    PluginSource,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct SourceSettings {
    pub capture_id: Option<String>,
    pub capture_name: Option<String>,
    pub device_id: Option<String>,
    pub device_label: Option<String>,
    pub url: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub kit_widget: Option<String>,
    pub path: Option<String>,
    pub color: Option<String>,
    pub text: Option<String>,
    pub font_size: Option<u32>,
    pub rounded: Option<bool>,
    pub restart_on_show: Option<bool>,
    pub audio_channel_id: Option<String>,
    /// Id da cena referenciada por `SourceType::SceneSource` (serializado como `sceneId`).
    pub scene_id: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SourceTransform {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub z_index: i32,
    pub crop_top: Option<f32>,
    pub crop_bottom: Option<f32>,
    pub crop_left: Option<f32>,
    pub crop_right: Option<f32>,
    pub flip_x: bool,
    pub opacity: f32,
    /// Rotação em graus, no sentido horário, em torno do centro do item.
    pub rotation_deg: f32,
    pub flip_y: bool,
    pub blend_mode: BlendMode,
}

impl Default for SourceTransform {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            z_index: 0,
            crop_top: None,
            crop_bottom: None,
            crop_left: None,
            crop_right: None,
            flip_x: false,
            opacity: 1.0,
            rotation_deg: 0.0,
            flip_y: false,
            blend_mode: BlendMode::Normal,
        }
    }
}

/// Modo de mesclagem do item com o que está abaixo dele.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum BlendMode {
    #[default]
    Normal,
    Additive,
    Subtract,
    Screen,
    Multiply,
    Lighten,
    Darken,
}

impl SourceTransform {
    pub fn normalize(&mut self) {
        self.width = self.width.clamp(0.02, 4.0);
        self.height = self.height.clamp(0.02, 4.0);
        self.x = self.x.clamp(-2.0, 2.0);
        self.y = self.y.clamp(-2.0, 2.0);
        self.opacity = self.opacity.clamp(0.0, 1.0);
        self.rotation_deg = if self.rotation_deg.is_finite() {
            self.rotation_deg.rem_euclid(360.0)
        } else {
            0.0
        };
        self.crop_top = self.crop_top.map(|v| v.clamp(0.0, 0.9));
        self.crop_bottom = self.crop_bottom.map(|v| v.clamp(0.0, 0.9));
        self.crop_left = self.crop_left.map(|v| v.clamp(0.0, 0.9));
        self.crop_right = self.crop_right.map(|v| v.clamp(0.0, 0.9));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TransitionType {
    Cut,
    #[default]
    Fade,
    FadeToBlack,
    Slide,
    Stinger,
    LumaWipe,
    CustomShader,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TransitionEasing {
    Linear,
    #[default]
    EaseInOut,
    CubicOut,
    ExpoOut,
}

impl TransitionEasing {
    pub fn apply(self, t: f32) -> f32 {
        let x = t.clamp(0.0, 1.0);
        match self {
            TransitionEasing::Linear => x,
            TransitionEasing::EaseInOut => {
                if x < 0.5 {
                    2.0 * x * x
                } else {
                    1.0 - (-2.0 * x + 2.0).powi(2) / 2.0
                }
            }
            TransitionEasing::CubicOut => 1.0 - (1.0 - x).powi(3),
            TransitionEasing::ExpoOut => {
                if x >= 1.0 {
                    1.0
                } else {
                    1.0 - 2.0_f32.powf(-10.0 * x)
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum CustomShaderPreset {
    #[default]
    ZoomBlur,
    RadialWipe,
    GlitchCut,
    Swirl,
    CustomWgsl,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomTransitionConfig {
    pub stinger_path: Option<String>,
    pub stinger_transition_point_ms: u32,
    pub stinger_audio_gain_db: f32,
    pub luma_matte_path: Option<String>,
    pub luma_preset: String,
    pub luma_softness: f32,
    pub luma_invert: bool,
    pub shader_preset: CustomShaderPreset,
    pub custom_wgsl: Option<String>,
    pub easing: TransitionEasing,
}

impl Default for CustomTransitionConfig {
    fn default() -> Self {
        Self {
            stinger_path: None,
            stinger_transition_point_ms: 500,
            stinger_audio_gain_db: 0.0,
            luma_matte_path: None,
            luma_preset: "horizontal-wipe".to_string(),
            luma_softness: 0.15,
            luma_invert: false,
            shader_preset: CustomShaderPreset::ZoomBlur,
            custom_wgsl: None,
            easing: TransitionEasing::EaseInOut,
        }
    }
}

impl CustomTransitionConfig {
    pub fn normalize(&mut self) {
        self.stinger_transition_point_ms = self.stinger_transition_point_ms.clamp(0, 10_000);
        self.stinger_audio_gain_db = self.stinger_audio_gain_db.clamp(-60.0, 12.0);
        self.luma_softness = self.luma_softness.clamp(0.0, 0.5);
        if self.luma_preset.trim().is_empty() {
            self.luma_preset = "horizontal-wipe".to_string();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SceneTransitionOverride {
    pub transition_type: TransitionType,
    pub duration_ms: u32,
    pub custom: Option<CustomTransitionConfig>,
}

impl Default for SceneTransitionOverride {
    fn default() -> Self {
        Self {
            transition_type: TransitionType::Fade,
            duration_ms: 300,
            custom: None,
        }
    }
}

impl SceneTransitionOverride {
    pub fn normalize(&mut self) {
        self.duration_ms = self.duration_ms.clamp(50, 10_000);
        if let Some(ref mut c) = self.custom {
            c.normalize();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct SceneItem {
    pub id: String,
    pub source_id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub source_type: SourceType,
    pub visible: bool,
    pub locked: bool,
    pub transform: SourceTransform,
    pub vertical_transform: SourceTransform,
    pub show_on_horizontal: bool,
    pub show_on_vertical: bool,
    pub settings: SourceSettings,
    /// Filtros de vídeo aplicados, em ordem, aos quadros desta fonte antes da composição.
    pub video_filters: Vec<VideoFilter>,
    /// Grupo ao qual o item pertence (`Scene.groups`), se houver.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    /// Filtros fornecidos por plugins WASM, aplicados após os filtros embutidos (`plugins.rs`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugin_filters: Vec<PluginFilterRef>,
}

/// Referência a um filtro fornecido por um plugin instalado (vídeo em `SceneItem`, áudio em `AudioChannel`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginFilterRef {
    /// Id do plugin (`plugin.json` → `id`).
    pub plugin_id: String,
    /// Tipo do filtro declarado em `provides.videoFilters` / `provides.audioFilters`.
    pub kind: String,
    /// Parâmetros, no formato do esquema declarado pelo filtro.
    pub params: serde_json::Value,
    pub enabled: bool,
}

impl Default for PluginFilterRef {
    fn default() -> Self {
        Self {
            plugin_id: String::new(),
            kind: String::new(),
            params: serde_json::Value::Null,
            enabled: true,
        }
    }
}

/// Um filtro de vídeo da cadeia de uma fonte (equivalente aos Filtros de efeito do OBS).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VideoFilter {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub kind: VideoFilterKind,
}

impl Default for VideoFilter {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: true,
            kind: VideoFilterKind::ColorCorrection {
                gamma: 0.0,
                contrast: 0.0,
                brightness: 0.0,
                saturation: 0.0,
                hue_shift: 0.0,
                opacity: 1.0,
            },
        }
    }
}

/// Tipo e parâmetros de cada filtro. Cores em `#RRGGBB`; frações em `0..1` salvo indicação.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum VideoFilterKind {
    /// Remove um fundo de cor (verde/azul) com bordas suaves e supressão de vazamento.
    ChromaKey {
        key_color: String,
        similarity: f32,
        smoothness: f32,
        spill: f32,
    },
    /// Torna transparente uma cor exata (com tolerância), sem supressão de vazamento.
    ColorKey {
        key_color: String,
        similarity: f32,
        smoothness: f32,
    },
    /// Gama, contraste, brilho e saturação em `-1..1`; matiz em graus `-180..180`; opacidade `0..1`.
    ColorCorrection {
        gamma: f32,
        contrast: f32,
        brightness: f32,
        saturation: f32,
        hue_shift: f32,
        opacity: f32,
    },
    /// Tabela de cores `.cube` (3D) ou PNG (OBS), com intensidade `0..1`.
    Lut { path: String, amount: f32 },
    /// Máscara por imagem: alfa (canal alfa da imagem) ou luminância.
    ImageMask {
        path: String,
        use_luma: bool,
        invert: bool,
    },
    /// Nitidez (unsharp mask), `0..1`.
    Sharpen { amount: f32 },
    /// Rolagem contínua em pixels por segundo, com repetição.
    Scroll { speed_x: f32, speed_y: f32 },
    /// Atraso dos quadros desta fonte, em milissegundos (útil para sincronizar câmera e áudio).
    RenderDelay { delay_ms: u32 },
}

/// Grupo de itens dentro de uma cena (organização, visibilidade e trava em conjunto).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SceneGroup {
    pub id: String,
    pub name: String,
    pub visible: bool,
    pub locked: bool,
    pub collapsed: bool,
}

impl Default for SceneGroup {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            visible: true,
            locked: false,
            collapsed: false,
        }
    }
}

impl SceneItem {
    pub fn normalize(&mut self) {
        self.transform.normalize();
        self.vertical_transform.normalize();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Scene {
    pub id: String,
    pub name: String,
    pub items: Vec<SceneItem>,
    pub created_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transition_override: Option<SceneTransitionOverride>,
    /// Grupos de itens desta cena (itens apontam para eles via `SceneItem.group_id`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<SceneGroup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StudioScenesState {
    pub scenes: Vec<Scene>,
    pub active_scene_id: String,
    pub preview_scene_id: String,
    pub studio_mode: bool,
    pub transition_type: TransitionType,
    pub transition_duration_ms: u32,
    pub custom_transition: CustomTransitionConfig,
}

impl Default for StudioScenesState {
    fn default() -> Self {
        Self {
            scenes: Vec::new(),
            active_scene_id: String::new(),
            preview_scene_id: String::new(),
            studio_mode: false,
            transition_type: TransitionType::Fade,
            transition_duration_ms: 300,
            custom_transition: CustomTransitionConfig::default(),
        }
    }
}

impl StudioScenesState {
    pub fn normalize(&mut self) {
        self.transition_duration_ms = self.transition_duration_ms.clamp(50, 10_000);
        self.custom_transition.normalize();
        for scene in &mut self.scenes {
            if let Some(ref mut ov) = scene.transition_override {
                ov.normalize();
            }
            for item in &mut scene.items {
                item.normalize();
            }
            // Referências a grupos removidos viram "sem grupo".
            crate::scene_groups::clean_dangling(scene);
        }
    }
}

// ------------------------------------------------------------------ Browser Sources & Kit de Widgets

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct BrowserSourceSpec {
    pub id: String,
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum KitRole {
    Scene,
    #[default]
    Overlay,
    Frame,
    Chat,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct KitParamOption {
    pub value: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum KitParam {
    #[serde(rename_all = "camelCase")]
    Text {
        key: String,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        placeholder: String,
    },
    #[serde(rename_all = "camelCase")]
    Number {
        key: String,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        placeholder: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Select {
        key: String,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        options: Vec<KitParamOption>,
    },
    #[serde(rename_all = "camelCase")]
    Toggle {
        key: String,
        label: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
        on: String,
        off: String,
        default_on: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KitCameraRule {
    Hide(String),
    Param { param: String, off: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct KitOverlay {
    pub file: String,
    pub name: String,
    pub description: String,
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub role: KitRole,
    pub params: Vec<KitParam>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart_on_show: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub camera: Option<KitCameraRule>,
}

pub type KitWidget = KitOverlay;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct KitSocialLink {
    pub rede: String,
    pub handle: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KitConfig {
    pub canal: String,
    pub nome: String,
    pub jogo: String,
    pub contagem: u32,
    pub agenda: String,
    pub pix: String,
    pub redes: Vec<KitSocialLink>,
    pub recados: Vec<String>,
    pub extra: HashMap<String, serde_json::Value>,
}

impl Default for KitConfig {
    fn default() -> Self {
        Self {
            canal: String::new(),
            nome: String::new(),
            jogo: String::new(),
            contagem: 5,
            agenda: String::new(),
            pix: String::new(),
            redes: Vec::new(),
            recados: Vec::new(),
            extra: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct KitInfo {
    pub path: String,
    pub name: String,
    pub widgets: Vec<KitOverlay>,
    pub has_stream_elements: bool,
}

pub type WidgetKit = KitInfo;

// ------------------------------------------------------------------ Áudio, DSP, EQ 3 Bandas & Ducking

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioGateSettings {
    pub enabled: bool,
    pub threshold_db: f32,
    pub release_ms: u32,
}

impl Default for AudioGateSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -45.0,
            release_ms: 150,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioCompressorSettings {
    pub enabled: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
}

impl Default for AudioCompressorSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            threshold_db: -18.0,
            ratio: 4.0,
            attack_ms: 6.0,
            release_ms: 150.0,
            makeup_db: 0.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioLimiterSettings {
    pub enabled: bool,
    pub ceiling_db: f32,
}

impl Default for AudioLimiterSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            ceiling_db: -1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AudioPluginFormat {
    #[default]
    Vst3,
    Clap,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioPluginParam {
    pub id: u32,
    pub name: String,
    pub value: f32,
    pub min: f32,
    pub max: f32,
    pub default_value: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioPluginSlot {
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub format: AudioPluginFormat,
    pub path: String,
    pub plugin_uid: String,
    pub enabled: bool,
    pub wet_dry: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state_b64: Option<String>,
    pub params: HashMap<String, f32>,
}

impl Default for AudioPluginSlot {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            vendor: String::new(),
            format: AudioPluginFormat::Vst3,
            path: String::new(),
            plugin_uid: String::new(),
            enabled: true,
            wet_dry: 1.0,
            state_b64: None,
            params: HashMap::new(),
        }
    }
}

impl AudioPluginSlot {
    pub fn normalize(&mut self) {
        self.wet_dry = self.wet_dry.clamp(0.0, 1.0);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioPluginInfo {
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub format: AudioPluginFormat,
    pub path: String,
    pub plugin_uid: String,
    pub has_gui: bool,
    pub params: Vec<AudioPluginParam>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioFilters {
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    pub highpass_hz: f32,
    pub gate: AudioGateSettings,
    pub compressor: AudioCompressorSettings,
    pub gain_db: f32,
    pub limiter: AudioLimiterSettings,
    // Equalizador 3 bandas (Fase 5)
    pub eq_enabled: bool,
    pub eq_low_db: f32,
    pub eq_mid_db: f32,
    pub eq_high_db: f32,
    // Audio Ducking (Fase 5)
    pub ducking_enabled: bool,
    pub ducking_source_id: Option<String>,
    pub ducking_amount_db: f32,
    pub ducking_release_ms: u32,
    // Cadeia de plugins VST3 / CLAP por canal
    pub plugins: Vec<AudioPluginSlot>,
}

impl Default for AudioFilters {
    fn default() -> Self {
        Self {
            noise_suppression: false,
            echo_cancellation: false,
            auto_gain: false,
            highpass_hz: 0.0,
            gate: AudioGateSettings::default(),
            compressor: AudioCompressorSettings::default(),
            gain_db: 0.0,
            limiter: AudioLimiterSettings::default(),
            eq_enabled: false,
            eq_low_db: 0.0,
            eq_mid_db: 0.0,
            eq_high_db: 0.0,
            ducking_enabled: false,
            ducking_source_id: None,
            ducking_amount_db: -12.0,
            ducking_release_ms: 350,
            plugins: Vec::new(),
        }
    }
}

impl AudioFilters {
    pub fn default_for(kind: AudioChannelKind) -> Self {
        let mut f = Self::default();
        if kind == AudioChannelKind::Mic {
            f.noise_suppression = true;
            f.echo_cancellation = true;
            f.highpass_hz = 85.0;
            f.compressor.enabled = true;
            f.limiter.enabled = true;
        }
        f
    }

    pub fn normalize(&mut self) {
        self.highpass_hz = self.highpass_hz.clamp(0.0, 500.0);
        self.gate.threshold_db = self.gate.threshold_db.clamp(-80.0, 0.0);
        self.gate.release_ms = self.gate.release_ms.clamp(10, 2000);
        self.compressor.threshold_db = self.compressor.threshold_db.clamp(-60.0, 0.0);
        self.compressor.ratio = self.compressor.ratio.clamp(1.0, 20.0);
        self.compressor.attack_ms = self.compressor.attack_ms.clamp(0.5, 250.0);
        self.compressor.release_ms = self.compressor.release_ms.clamp(10.0, 2000.0);
        self.compressor.makeup_db = self.compressor.makeup_db.clamp(-12.0, 24.0);
        self.gain_db = self.gain_db.clamp(-24.0, 24.0);
        self.limiter.ceiling_db = self.limiter.ceiling_db.clamp(-12.0, 0.0);
        self.eq_low_db = self.eq_low_db.clamp(-12.0, 12.0);
        self.eq_mid_db = self.eq_mid_db.clamp(-12.0, 12.0);
        self.eq_high_db = self.eq_high_db.clamp(-12.0, 12.0);
        self.ducking_amount_db = self.ducking_amount_db.clamp(-40.0, 0.0);
        self.ducking_release_ms = self.ducking_release_ms.clamp(50, 5000);
        for slot in &mut self.plugins {
            slot.normalize();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioChannelKind {
    #[default]
    Desktop,
    Mic,
    App,
    PartyVoice,
    /// Áudio decodificado de uma fonte de arquivo de mídia (`MediaSource`).
    Media,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum AudioMonitorMode {
    #[default]
    Off,
    Monitor,
    MonitorOnly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioChannel {
    pub id: String,
    pub kind: AudioChannelKind,
    pub name: String,
    pub device_id: Option<String>,
    pub app_exe: Option<String>,
    pub volume_db: f32,
    pub muted: bool,
    pub monitor: AudioMonitorMode,
    pub sync_offset_ms: i32,
    pub filters: AudioFilters,
    /// Faixas de áudio (1–6) em que este canal entra, como máscara de bits (bit 0 = faixa 1).
    /// Padrão: só a faixa 1, que é a mixagem principal.
    #[serde(default = "default_audio_tracks")]
    pub tracks: u8,
    /// Balanço estéreo: -1 = só esquerda, 0 = centro, 1 = só direita (lei de potência constante).
    pub balance: f32,
    /// Mistura os dois canais em mono antes do balanço (útil para microfones gravando só de um lado).
    pub mono: bool,
    /// Filtros de áudio fornecidos por plugins WASM, aplicados após a cadeia embutida do canal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugin_filters: Vec<PluginFilterRef>,
}

pub fn default_audio_tracks() -> u8 {
    0b0000_0001
}

impl Default for AudioChannel {
    fn default() -> Self {
        Self {
            id: String::new(),
            kind: AudioChannelKind::default(),
            name: String::new(),
            device_id: None,
            app_exe: None,
            volume_db: 0.0,
            muted: false,
            monitor: AudioMonitorMode::default(),
            sync_offset_ms: 0,
            filters: AudioFilters::default(),
            tracks: default_audio_tracks(),
            balance: 0.0,
            mono: false,
            plugin_filters: Vec::new(),
        }
    }
}

/// Menor atraso de sincronia de um canal, em ms (avanço). Igual ao OBS: -950 ms.
pub const SYNC_OFFSET_MIN_MS: i32 = -950;
/// Maior atraso de sincronia de um canal, em ms (+20 s, igual ao OBS).
pub const SYNC_OFFSET_MAX_MS: i32 = 20_000;

impl AudioChannel {
    pub fn normalize(&mut self) {
        self.volume_db = self.volume_db.clamp(MIN_DB, MAX_DB);
        self.sync_offset_ms = self
            .sync_offset_ms
            .clamp(SYNC_OFFSET_MIN_MS, SYNC_OFFSET_MAX_MS);
        self.filters.normalize();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioMixerSettings {
    pub channels: Vec<AudioChannel>,
    pub party_voice_enabled: bool,
    pub monitor_device_id: Option<String>,
}

impl Default for AudioMixerSettings {
    fn default() -> Self {
        Self {
            channels: vec![
                AudioChannel {
                    id: "desktop".to_string(),
                    kind: AudioChannelKind::Desktop,
                    name: "Áudio do PC".to_string(),
                    filters: AudioFilters::default_for(AudioChannelKind::Desktop),
                    ..Default::default()
                },
                AudioChannel {
                    id: "mic".to_string(),
                    kind: AudioChannelKind::Mic,
                    name: "Microfone".to_string(),
                    filters: AudioFilters::default_for(AudioChannelKind::Mic),
                    ..Default::default()
                },
            ],
            party_voice_enabled: true,
            monitor_device_id: None,
        }
    }
}

impl AudioMixerSettings {
    pub fn normalize(&mut self) {
        for ch in &mut self.channels {
            ch.normalize();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioChannelStatus {
    pub id: String,
    pub state: String, // "ok" | "waiting" | "error" | "off"
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioApp {
    pub hwnd: isize,
    pub pid: u32,
    pub exe: String,
    pub title: String,
    pub audio: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioLevelSample {
    pub id: String,
    pub peak_db: f32,
    pub input_db: f32,
    pub muted_speech: bool,
    /// Loudness momentânea (janela 400 ms, ITU-R BS.1770) — só no bus de programa.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs_momentary: Option<f32>,
    /// Loudness de curto prazo (janela 3 s, ITU-R BS.1770) — só no bus de programa.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lufs_short_term: Option<f32>,
}

/// Id reservado do medidor do bus de programa (saída mixada) em `audio:levels`.
pub const PROGRAM_BUS_LEVEL_ID: &str = "__program__";

// ------------------------------------------------------------------ Estúdio, Hotkeys, Telemetria & Gravador

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StudioCompositorSettings {
    pub camera_enabled: bool,
    pub dual_output_enabled: bool,
    pub fps: u32,
    pub privacy_shield_active: bool,
    pub privacy_shield_title: String,
    pub privacy_shield_subtitle: String,
    pub replay_buffer_seconds: u32,
}

impl Default for StudioCompositorSettings {
    fn default() -> Self {
        Self {
            camera_enabled: true,
            dual_output_enabled: false,
            fps: 60,
            privacy_shield_active: false,
            privacy_shield_title: "VOLTO JÁ".to_string(),
            privacy_shield_subtitle: "Só um minutinho".to_string(),
            replay_buffer_seconds: 30,
        }
    }
}

impl StudioCompositorSettings {
    pub fn normalize(&mut self) {
        self.fps = if self.fps <= 35 { 30 } else { 60 };
        self.replay_buffer_seconds = self.replay_buffer_seconds.clamp(10, 180);
    }
}

/// Escopo de um atalho: `Global` funciona com o app em segundo plano (quando a plataforma
/// permite); `App` só dispara com a janela focada e sem campo de texto em foco.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum HotkeyScope {
    #[default]
    Global,
    App,
}

/// O que um atalho faz. Paridade com os atalhos de cena, fonte, áudio e transmissão do OBS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum HotkeyTarget {
    StartStream,
    StopStream,
    ToggleStream,
    StartRecording,
    StopRecording,
    ToggleRecording,
    TogglePauseRecording,
    SaveReplay,
    /// Salva um PNG do frame do programa na pasta de gravação.
    Screenshot,
    /// Troca a cena do programa (no Modo Estúdio, troca direto sem transição).
    SwitchScene {
        scene_id: String,
    },
    /// Define a cena de prévia (Modo Estúdio).
    SetPreviewScene {
        scene_id: String,
    },
    /// Leva a prévia ao programa (corte/transição).
    Transition,
    ToggleStudioMode,
    ToggleSourceVisibility {
        scene_id: String,
        item_id: String,
    },
    ShowSource {
        scene_id: String,
        item_id: String,
    },
    HideSource {
        scene_id: String,
        item_id: String,
    },
    MuteChannel {
        channel_id: String,
    },
    UnmuteChannel {
        channel_id: String,
    },
    ToggleMuteChannel {
        channel_id: String,
    },
    /// Enquanto a tecla está pressionada o canal fica ativo; ao soltar, volta ao mudo (200 ms).
    PushToTalk {
        channel_id: String,
    },
    /// Inverso do pressionar para falar: mudo enquanto a tecla está pressionada.
    PushToMute {
        channel_id: String,
    },
    ToggleVirtualCamera,
    /// Liga/desliga a câmera do estúdio (ação legada `toggle-camera`).
    ToggleCamera,
    /// Liga/desliga o escudo de privacidade (ação legada `toggle-privacy-shield`).
    TogglePrivacyShield,
    /// Alterna a prévia vertical no modo Dual Output (ação legada `toggle-vertical-preview`).
    ToggleVerticalPreview,
}

impl HotkeyTarget {
    /// Ações de manter pressionado: precisam de evento de soltar a tecla.
    pub fn is_hold(&self) -> bool {
        matches!(
            self,
            HotkeyTarget::PushToTalk { .. } | HotkeyTarget::PushToMute { .. }
        )
    }
}

/// Um atalho configurado pelo usuário.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyBinding {
    pub id: String,
    pub action: HotkeyTarget,
    /// Formato Electron (`CommandOrControl+Shift+M`) ou `e.code` do DOM. Vazio = sem atalho.
    #[serde(default)]
    pub accelerator: String,
    #[serde(default)]
    pub scope: HotkeyScope,
}

/// Atalhos do app. Os campos `toggle_*` são o formato antigo (fixo em 7 ações), mantidos para
/// ler configurações salvas; `normalize` move-os para `custom` e zera os campos antigos.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotkeyBindings {
    #[serde(default)]
    pub toggle_mic_mute: String,
    #[serde(default)]
    pub toggle_system_mute: String,
    #[serde(default)]
    pub toggle_privacy_shield: String,
    #[serde(default)]
    pub save_replay_clip: String,
    #[serde(default)]
    pub toggle_vertical_preview: String,
    #[serde(default)]
    pub toggle_camera: String,
    /// Vazio = sem atalho (o padrão de pausa da gravação não é atribuído).
    #[serde(default)]
    pub toggle_pause_recording: String,
    /// Lista geral de atalhos (todas as ações).
    #[serde(default)]
    pub custom: Vec<HotkeyBinding>,
}

impl Default for HotkeyBindings {
    fn default() -> Self {
        Self {
            toggle_mic_mute: String::new(),
            toggle_system_mute: String::new(),
            toggle_privacy_shield: String::new(),
            save_replay_clip: String::new(),
            toggle_vertical_preview: String::new(),
            toggle_camera: String::new(),
            toggle_pause_recording: String::new(),
            custom: Self::default_custom(),
        }
    }
}

impl HotkeyBindings {
    /// Atalhos padrão de um app novo (os mesmos de antes da lista geral).
    pub fn default_custom() -> Vec<HotkeyBinding> {
        HotkeyAction::ALL
            .iter()
            .filter_map(|action| {
                let accelerator = action.default_accelerator();
                (!accelerator.is_empty()).then(|| HotkeyBinding {
                    id: action.as_str().to_string(),
                    action: action.to_target(),
                    accelerator: accelerator.to_string(),
                    scope: HotkeyScope::Global,
                })
            })
            .collect()
    }

    /// Converte os campos antigos em entradas de `custom` (ids iguais ao nome legado).
    fn legacy_entries(&self) -> Vec<HotkeyBinding> {
        HotkeyAction::ALL
            .iter()
            .filter_map(|action| {
                let accelerator = self.legacy_accelerator(*action);
                (!accelerator.trim().is_empty()).then(|| HotkeyBinding {
                    id: action.as_str().to_string(),
                    action: action.to_target(),
                    accelerator: accelerator.to_string(),
                    scope: HotkeyScope::Global,
                })
            })
            .collect()
    }

    fn legacy_accelerator(&self, action: HotkeyAction) -> &str {
        match action {
            HotkeyAction::ToggleMicMute => &self.toggle_mic_mute,
            HotkeyAction::ToggleSystemMute => &self.toggle_system_mute,
            HotkeyAction::TogglePrivacyShield => &self.toggle_privacy_shield,
            HotkeyAction::SaveReplayClip => &self.save_replay_clip,
            HotkeyAction::ToggleVerticalPreview => &self.toggle_vertical_preview,
            HotkeyAction::ToggleCamera => &self.toggle_camera,
            HotkeyAction::TogglePauseRecording => &self.toggle_pause_recording,
        }
    }

    /// Todas as entradas efetivas: a lista geral mais os campos antigos que ainda têm valor.
    pub fn entries(&self) -> Vec<HotkeyBinding> {
        let mut out = self.legacy_entries();
        out.extend(self.custom.iter().cloned());
        out
    }

    /// Migra os campos antigos para `custom` e zera-os. Idempotente: um campo antigo preenchido
    /// (de uma configuração antiga ou de um patch no formato antigo) atualiza a entrada de mesmo
    /// id. Também garante ids únicos e não vazios.
    pub fn normalize(&mut self) {
        for entry in self.legacy_entries() {
            match self.custom.iter_mut().find(|c| c.id == entry.id) {
                Some(existing) => existing.accelerator = entry.accelerator,
                None => self.custom.push(entry),
            }
        }
        self.toggle_mic_mute.clear();
        self.toggle_system_mute.clear();
        self.toggle_privacy_shield.clear();
        self.save_replay_clip.clear();
        self.toggle_vertical_preview.clear();
        self.toggle_camera.clear();
        self.toggle_pause_recording.clear();
        let mut seen = std::collections::HashSet::new();
        for entry in &mut self.custom {
            if entry.id.trim().is_empty() || !seen.insert(entry.id.clone()) {
                entry.id = uuid::Uuid::new_v4().to_string();
                seen.insert(entry.id.clone());
            }
        }
    }

    /// Volta à configuração padrão (a lista geral passa a ser só os atalhos padrão).
    pub fn reset_to_defaults(&mut self) {
        *self = Self::default();
    }
}

/// Ações legadas (7) usadas pelo obs-websocket e pelos atalhos antigos. Cada uma é um
/// [`HotkeyTarget`] equivalente, então os nomes continuam válidos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HotkeyAction {
    ToggleMicMute,
    ToggleSystemMute,
    TogglePrivacyShield,
    SaveReplayClip,
    ToggleVerticalPreview,
    ToggleCamera,
    TogglePauseRecording,
}

impl HotkeyAction {
    pub const ALL: [HotkeyAction; 7] = [
        HotkeyAction::ToggleMicMute,
        HotkeyAction::ToggleSystemMute,
        HotkeyAction::TogglePrivacyShield,
        HotkeyAction::SaveReplayClip,
        HotkeyAction::ToggleVerticalPreview,
        HotkeyAction::ToggleCamera,
        HotkeyAction::TogglePauseRecording,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            HotkeyAction::ToggleMicMute => "toggle-mic-mute",
            HotkeyAction::ToggleSystemMute => "toggle-system-mute",
            HotkeyAction::TogglePrivacyShield => "toggle-privacy-shield",
            HotkeyAction::SaveReplayClip => "save-replay-clip",
            HotkeyAction::ToggleVerticalPreview => "toggle-vertical-preview",
            HotkeyAction::ToggleCamera => "toggle-camera",
            HotkeyAction::TogglePauseRecording => "toggle-pause-recording",
        }
    }

    /// Acelerador padrão de cada ação legada (vazio = sem atalho).
    pub fn default_accelerator(&self) -> &'static str {
        match self {
            HotkeyAction::ToggleMicMute => "CommandOrControl+Shift+M",
            HotkeyAction::ToggleSystemMute => "CommandOrControl+Shift+D",
            HotkeyAction::TogglePrivacyShield => "CommandOrControl+Shift+P",
            HotkeyAction::SaveReplayClip => "CommandOrControl+Shift+S",
            HotkeyAction::ToggleVerticalPreview => "CommandOrControl+Shift+V",
            HotkeyAction::ToggleCamera => "CommandOrControl+Shift+C",
            HotkeyAction::TogglePauseRecording => "",
        }
    }

    /// Ação equivalente no modelo geral. Mute do microfone e do sistema usam os canais padrão.
    pub fn to_target(self) -> HotkeyTarget {
        match self {
            HotkeyAction::ToggleMicMute => HotkeyTarget::ToggleMuteChannel {
                channel_id: "mic".to_string(),
            },
            HotkeyAction::ToggleSystemMute => HotkeyTarget::ToggleMuteChannel {
                channel_id: "desktop".to_string(),
            },
            HotkeyAction::TogglePrivacyShield => HotkeyTarget::TogglePrivacyShield,
            HotkeyAction::SaveReplayClip => HotkeyTarget::SaveReplay,
            HotkeyAction::ToggleVerticalPreview => HotkeyTarget::ToggleVerticalPreview,
            HotkeyAction::ToggleCamera => HotkeyTarget::ToggleCamera,
            HotkeyAction::TogglePauseRecording => HotkeyTarget::TogglePauseRecording,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum GpuCaptureBackendKind {
    #[default]
    Auto,
    DxgiDuplication,
    WindowsGraphicsCapture,
    PipewireDmabuf,
    SoftwareFallback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct GpuPipelineSettings {
    pub zero_copy_enabled: bool,
    pub prefer_wgpu: bool,
    pub capture_backend: GpuCaptureBackendKind,
    pub native_encoder_pipe: bool,
}

impl Default for GpuPipelineSettings {
    fn default() -> Self {
        Self {
            zero_copy_enabled: true,
            prefer_wgpu: true,
            capture_backend: GpuCaptureBackendKind::Auto,
            native_encoder_pipe: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct GpuPipelineStatus {
    pub zero_copy_active: bool,
    pub compositor_backend: String,
    pub capture_backend: String,
    pub adapter_name: String,
    pub driver_info: String,
    pub frame_copy_count: u32,
    pub active_textures: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DynamicBitrateSettings {
    pub enabled: bool,
    pub min_bitrate_kbps: u32,
    pub step_down_ratio: f32,
    pub step_up_kbps: u32,
    pub stability_window_secs: u32,
    pub use_persistent_rtmp: bool,
}

impl Default for DynamicBitrateSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            min_bitrate_kbps: 1500,
            step_down_ratio: 0.75,
            step_up_kbps: 250,
            stability_window_secs: 10,
            use_persistent_rtmp: true,
        }
    }
}

impl DynamicBitrateSettings {
    pub fn normalize(&mut self) {
        self.min_bitrate_kbps = self.min_bitrate_kbps.clamp(500, 10_000);
        self.step_down_ratio = self.step_down_ratio.clamp(0.4, 0.95);
        self.step_up_kbps = self.step_up_kbps.clamp(50, 2000);
        self.stability_window_secs = self.stability_window_secs.clamp(3, 60);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct AbrDestinationTelemetry {
    pub id: String,
    pub configured_bitrate_kbps: u32,
    pub current_bitrate_kbps: u32,
    pub observed_bitrate_kbps: u32,
    pub congestion_level: f32,
    pub write_latency_ms: f32,
    pub adjustments: u32,
    pub state: String, // "nominal" | "congested" | "recovering" | "floor"
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VirtualCameraSettings {
    pub enabled: bool,
    pub orientation: CanvasOrientation,
    pub fps: u32,
    pub device_name: String,
    pub linux_device_path: Option<String>,
}

impl Default for VirtualCameraSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            orientation: CanvasOrientation::Horizontal,
            fps: 30,
            device_name: "PrismCast Virtual Camera".to_string(),
            linux_device_path: None,
        }
    }
}

impl VirtualCameraSettings {
    pub fn normalize(&mut self) {
        self.fps = if self.fps <= 35 { 30 } else { 60 };
        if self.device_name.trim().is_empty() {
            self.device_name = "PrismCast Virtual Camera".to_string();
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct VirtualCameraDevice {
    pub id: String,
    pub name: String,
    pub backend: String,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct VirtualCameraStatus {
    pub active: bool,
    pub backend: String,
    pub device: String,
    pub orientation: CanvasOrientation,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames_sent: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExternalControlSettings {
    pub obs_ws_enabled: bool,
    pub obs_ws_port: u16,
    pub obs_ws_has_password: bool,
    pub obs_ws_allow_lan: bool,
    pub rpc_external_enabled: bool,
    pub allow_browser_origins: Vec<String>,
}

impl Default for ExternalControlSettings {
    fn default() -> Self {
        Self {
            obs_ws_enabled: false,
            obs_ws_port: OBS_WS_DEFAULT_PORT,
            obs_ws_has_password: false,
            obs_ws_allow_lan: false,
            rpc_external_enabled: false,
            allow_browser_origins: Vec::new(),
        }
    }
}

impl ExternalControlSettings {
    pub fn normalize(&mut self) {
        if self.obs_ws_port < 1024 {
            self.obs_ws_port = OBS_WS_DEFAULT_PORT;
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ExternalControlStatus {
    pub obs_ws_running: bool,
    pub obs_ws_port: u16,
    pub obs_ws_clients: usize,
    pub rpc_ws_port: u16,
    pub rpc_ws_clients: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct TelemetryStats {
    pub compositor_fps: f32,
    pub target_fps: u32,
    pub render_ms_p95: f32,
    pub dropped_frames: u64,
    pub encode_bitrate_kbps: u32,
    pub encoder: String,
    pub cpu_fallback: bool,
    pub mic_muted_speaking: bool,
    pub replay_buffered_seconds: f32,
    pub zero_copy_active: bool,
    pub compositor_backend: String,
    pub abr_active: bool,
    pub abr_target_bitrate_kbps: u32,
    pub abr_congestion_level: f32,
    pub virtual_cam_active: bool,
    pub external_clients: usize,
    pub audio_runtime_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct RecorderStatus {
    pub recording: bool,
    /// Gravação pausada (o arquivo atual está fechado até a retomada).
    #[serde(default)]
    pub paused: bool,
    pub recordingPath: Option<String>,
    pub recordingDurationSec: u64,
    pub replayBufferActive: bool,
    pub replayBufferedSeconds: f32,
    pub replaySavedPath: Option<String>,
}

/// Aviso do gravador emitido como `recorder:notice` (ex.: falha ao converter para o formato escolhido).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderNotice {
    pub message: String,
    pub is_error: bool,
    pub path: String,
}

// ------------------------------------------------------------------ Chat & Multichat (Twitch, YouTube, Kick)

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatSettings {
    pub channel: String,
    pub youtube: String,
    pub kick: String,
    pub font_size: u32,
    pub show_timestamps: bool,
    pub popout_on_top: bool,
    pub popout_bounds: Option<WindowBounds>,
}

impl Default for ChatSettings {
    fn default() -> Self {
        Self {
            channel: String::new(),
            youtube: String::new(),
            kick: String::new(),
            font_size: 14,
            show_timestamps: false,
            popout_on_top: true,
            popout_bounds: None,
        }
    }
}

impl ChatSettings {
    pub fn normalize(&mut self) {
        self.font_size = self.font_size.clamp(10, 28);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ChatPlatform {
    #[default]
    Twitch,
    Youtube,
    Kick,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum ChatFragment {
    Text {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Emote {
        url: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        src_set: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MultiChatMessageKind {
    #[default]
    Msg,
    Event,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct MultiChatMessage {
    pub id: String,
    pub platform: ChatPlatform,
    pub kind: MultiChatMessageKind,
    pub user: String,
    pub name: String,
    pub color: String,
    pub badges: Vec<String>,
    pub fragments: Vec<ChatFragment>,
    pub ts: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ChatSourceState {
    #[default]
    Off,
    Connecting,
    Connected,
    Waiting,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatSourceStatus {
    pub platform: ChatPlatform,
    pub state: ChatSourceState,
    pub channel: String,
    pub message: Option<String>,
}

pub type MultiChatStatus = ChatSourceStatus;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum MultiChatEvent {
    Messages { messages: Vec<MultiChatMessage> },
    Delete { platform: ChatPlatform, id: String },
    Status { status: Vec<ChatSourceStatus> },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct WidgetLiveState {
    pub title: String,
    pub game: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum WidgetEvent {
    Live { t: String, live: WidgetLiveState },
    Chat(MultiChatEvent),
}

// ------------------------------------------------------------------ Atualização Automática (GitHub Releases)

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdaterSettings {
    pub auto_check: bool,
    pub auto_download: bool,
    pub include_prereleases: bool,
    pub skipped_version: Option<String>,
}

impl Default for UpdaterSettings {
    fn default() -> Self {
        Self {
            auto_check: true,
            auto_download: false,
            include_prereleases: false,
            skipped_version: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Ready,
    Installing,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateAssetInfo {
    pub name: String,
    pub download_url: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UpdateStatus {
    pub state: UpdateState,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub release_name: Option<String>,
    pub release_notes: Option<String>,
    pub release_url: Option<String>,
    pub published_at: Option<String>,
    pub install_kind: String,
    pub asset: Option<UpdateAssetInfo>,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub progress_percent: f32,
    pub downloaded_path: Option<String>,
    pub verified_sha256: bool,
    pub last_checked_at: Option<u64>,
    pub error: Option<String>,
}

impl Default for UpdateStatus {
    fn default() -> Self {
        Self {
            state: UpdateState::Idle,
            current_version: env!("CARGO_PKG_VERSION").to_string(),
            latest_version: None,
            release_name: None,
            release_notes: None,
            release_url: None,
            published_at: None,
            install_kind: "unknown".to_string(),
            asset: None,
            downloaded_bytes: 0,
            total_bytes: 0,
            progress_percent: 0.0,
            downloaded_path: None,
            verified_sha256: false,
            last_checked_at: None,
            error: None,
        }
    }
}

// ------------------------------------------------------------------ Aparência & Tema (egui-prismglass)

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum UiThemePreset {
    /// Escuro: preto liso, neutros frios da fase 1 do redesign, branco como tinta do acento.
    #[default]
    Black,
    /// Claro: branco liso com a mesma escala de neutros invertida.
    White,
    /// Identidade PrismCast: linguagem Prism (`egui-prismglass` 0.3) com neutros carbono
    /// quentes, conteúdo sólido e vidro apenas nas camadas flutuantes. Legado: convertido
    /// para `Black`/`White` em `UiAppearanceSettings::normalize`.
    PrismCarbon,
    /// Prism Dark — conteúdo sólido, vidro só no que flutua (Layered).
    PrismDark,
    /// Prism Light — conteúdo sólido, vidro só no que flutua (Layered).
    PrismLight,
    /// Prism Glass Dark — todos os contêineres em vidro fosco (All glass).
    PrismGlassDark,
    /// Prism Glass Light — todos os contêineres em vidro fosco (All glass).
    PrismGlassLight,
    Onyx,
    Glacial,
    Frost,
    MinimalDark,
    MinimalLight,
}

impl UiThemePreset {
    pub const ALL: [Self; 12] = [
        Self::Black,
        Self::White,
        Self::PrismCarbon,
        Self::PrismDark,
        Self::PrismLight,
        Self::PrismGlassDark,
        Self::PrismGlassLight,
        Self::Onyx,
        Self::Glacial,
        Self::Frost,
        Self::MinimalDark,
        Self::MinimalLight,
    ];

    /// Presets da linguagem Prism (v0.3) exibidos em destaque nos Ajustes.
    pub const PRISM: [Self; 7] = [
        Self::Black,
        Self::White,
        Self::PrismCarbon,
        Self::PrismDark,
        Self::PrismLight,
        Self::PrismGlassDark,
        Self::PrismGlassLight,
    ];

    /// Presets clássicos (Liquid Glass 3D e Neumórfico) mantidos por compatibilidade.
    pub const CLASSIC: [Self; 5] = [
        Self::Onyx,
        Self::Glacial,
        Self::Frost,
        Self::MinimalDark,
        Self::MinimalLight,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Black => "Escuro",
            Self::White => "Claro",
            Self::PrismCarbon => "Prism Carbon",
            Self::PrismDark => "Prism Dark",
            Self::PrismLight => "Prism Light",
            Self::PrismGlassDark => "Prism Glass Dark",
            Self::PrismGlassLight => "Prism Glass Light",
            Self::Onyx => "Onyx Dark",
            Self::Glacial => "Glacial Glass",
            Self::Frost => "Frost Light",
            Self::MinimalDark => "Minimal Dark",
            Self::MinimalLight => "Minimal Light",
        }
    }

    /// Descrição curta exibida nos cartões de tema.
    pub fn caption(self) -> &'static str {
        match self {
            Self::Black => "Preto liso · espectro sutil",
            Self::White => "Branco liso · espectro sutil",
            Self::PrismCarbon => "Carbono quente · Layered",
            Self::PrismDark => "Neutro escuro · Layered",
            Self::PrismLight => "Neutro claro · Layered",
            Self::PrismGlassDark => "Tudo em vidro · escuro",
            Self::PrismGlassLight => "Tudo em vidro · claro",
            Self::Onyx => "Liquid Glass 3D",
            Self::Glacial => "Liquid Glass 3D",
            Self::Frost => "Liquid Glass 3D",
            Self::MinimalDark => "Neumórfico sólido",
            Self::MinimalLight => "Neumórfico sólido",
        }
    }

    pub fn is_dark(self) -> bool {
        !matches!(
            self,
            Self::White
                | Self::PrismLight
                | Self::PrismGlassLight
                | Self::Frost
                | Self::MinimalLight
        )
    }

    pub fn is_prism(self) -> bool {
        Self::PRISM.contains(&self)
    }

    /// Mesmo material com a polaridade oposta (atalho claro/escuro da barra lateral).
    pub fn toggled_polarity(self) -> Self {
        match self {
            Self::Black => Self::White,
            Self::White => Self::Black,
            Self::PrismCarbon | Self::PrismDark => Self::PrismLight,
            Self::PrismLight => Self::PrismCarbon,
            Self::PrismGlassDark => Self::PrismGlassLight,
            Self::PrismGlassLight => Self::PrismGlassDark,
            Self::Onyx | Self::Glacial => Self::Frost,
            Self::Frost => Self::Onyx,
            Self::MinimalDark => Self::MinimalLight,
            Self::MinimalLight => Self::MinimalDark,
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|p| *p == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }
}

/// Idioma da interface nativa.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum UiLanguage {
    #[default]
    PtBr,
    En,
}

/// Cor de destaque da interface (mapeada para `egui_prismglass::AccentPalette`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum UiAccent {
    /// Turquesa espectral da marca PrismCast.
    #[default]
    Signal,
    Cobalt,
    Violet,
    Emerald,
    Ruby,
    Amber,
    Cyan,
    Magenta,
    Graphite,
}

impl UiAccent {
    pub const ALL: [Self; 9] = [
        Self::Signal,
        Self::Cobalt,
        Self::Violet,
        Self::Emerald,
        Self::Ruby,
        Self::Amber,
        Self::Cyan,
        Self::Magenta,
        Self::Graphite,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Signal => "Sinal",
            Self::Cobalt => "Cobalto",
            Self::Violet => "Violeta",
            Self::Emerald => "Esmeralda",
            Self::Ruby => "Rubi",
            Self::Amber => "Âmbar",
            Self::Cyan => "Ciano",
            Self::Magenta => "Magenta",
            Self::Graphite => "Grafite",
        }
    }
}

/// Docks do workspace do Estúdio que podem ser reorganizados (estilo "Docks" do OBS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DockId {
    Scenes,
    Sources,
    Mixer,
    Properties,
    Chat,
}

/// Todos os docks, na ordem em que aparecem no menu "Painéis".
pub const ALL_DOCKS: [DockId; 5] = [
    DockId::Scenes,
    DockId::Sources,
    DockId::Mixer,
    DockId::Properties,
    DockId::Chat,
];

/// Layout dos docks: faixa inferior (horizontal), barra lateral direita (abas) e ocultos.
///
/// Cada dock aparece exatamente uma vez entre as três listas após [`DockLayout::normalize`].
/// `column_widths` são pesos relativos das colunas da faixa inferior, na ordem de `bottom`;
/// vazio significa "tamanho automático" (o padrão do app).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DockLayout {
    #[serde(deserialize_with = "de_dock_list")]
    pub bottom: Vec<DockId>,
    #[serde(deserialize_with = "de_dock_list")]
    pub right: Vec<DockId>,
    #[serde(deserialize_with = "de_dock_list")]
    pub hidden: Vec<DockId>,
    pub bottom_height: f32,
    pub right_width: f32,
    pub column_widths: Vec<f32>,
}

impl Default for DockLayout {
    fn default() -> Self {
        Self {
            bottom: vec![DockId::Scenes, DockId::Sources, DockId::Mixer],
            right: vec![DockId::Properties, DockId::Chat],
            hidden: Vec::new(),
            bottom_height: 262.0,
            right_width: 320.0,
            column_widths: Vec::new(),
        }
    }
}

/// Lê uma lista de docks ignorando ids desconhecidos (layouts de versões futuras não quebram).
fn de_dock_list<'de, D>(deserializer: D) -> Result<Vec<DockId>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Vec::<serde_json::Value>::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .filter_map(|v| serde_json::from_value::<DockId>(v).ok())
        .collect())
}

/// Área padrão de cada dock (usada ao restaurar ou ao mostrar um dock oculto).
pub fn default_dock_area_is_bottom(id: DockId) -> bool {
    matches!(id, DockId::Scenes | DockId::Sources | DockId::Mixer)
}

impl DockLayout {
    /// Garante a invariante do layout: docks únicos, todos presentes, tamanhos dentro dos limites.
    pub fn normalize(&mut self) {
        let mut seen: Vec<DockId> = Vec::new();
        let dedupe = |list: &mut Vec<DockId>, seen: &mut Vec<DockId>| {
            list.retain(|id| {
                if seen.contains(id) {
                    false
                } else {
                    seen.push(*id);
                    true
                }
            });
        };
        dedupe(&mut self.bottom, &mut seen);
        dedupe(&mut self.right, &mut seen);
        dedupe(&mut self.hidden, &mut seen);
        for id in ALL_DOCKS {
            if !seen.contains(&id) {
                if default_dock_area_is_bottom(id) {
                    self.bottom.push(id);
                } else {
                    self.right.push(id);
                }
            }
        }
        if !self.bottom_height.is_finite() {
            self.bottom_height = 262.0;
        }
        if !self.right_width.is_finite() {
            self.right_width = 320.0;
        }
        self.bottom_height = self.bottom_height.clamp(160.0, 560.0);
        self.right_width = self.right_width.clamp(200.0, 600.0);
        let weights_ok = self.column_widths.len() == self.bottom.len()
            && self.column_widths.iter().all(|w| w.is_finite() && *w > 0.0);
        if !weights_ok {
            self.column_widths.clear();
        }
    }
}

/// Intensidade do espectro na interface (linha de luz, borda do Encerrar, logotipo).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum SpectrumLevel {
    /// Sem espectro: sinais em cor sólida ou neutra.
    Off,
    /// Espectro só nos pontos de sinal (padrão).
    #[default]
    Subtle,
    /// Espectro também nas bordas e medidores.
    Full,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UiAppearanceSettings {
    pub preset: UiThemePreset,
    pub accent: UiAccent,
    pub language: UiLanguage,
    pub glass_opacity: f32,
    pub specular_intensity: f32,
    pub radius_scale: f32,
    pub backdrop_intensity: f32,
    pub animate_backdrop: bool,
    pub sidebar_collapsed: bool,
    /// Barra de status inferior com telemetria (FPS, render p95, bitrate, áudio).
    pub show_status_bar: bool,
    /// Desfoque real na GPU (Dual-Kawase do `egui-prismglass`) nas superfícies de vidro.
    pub real_blur: bool,
    /// Disposição dos docks do Estúdio (faixa inferior, barra lateral, ocultos).
    pub dock_layout: DockLayout,
    /// Escala da interface (zoom do egui): 0.9, 1.0, 1.1 ou 1.25. Configs antigas caem em 1.0.
    pub ui_scale: f32,
    /// Segue o tema do sistema operacional (Escuro/Claro) em vez do preset escolhido.
    pub follow_system: bool,
    /// Intensidade do espectro na interface.
    pub spectrum: SpectrumLevel,
    /// Linha de luz espectral na base da barra superior quando ao vivo.
    pub live_beam: bool,
    /// Medidores de áudio com gradiente espectral (desligado: cinza).
    pub spectral_meters: bool,
    /// Densidade compacta das listas (linhas de 28 px).
    pub compact_density: bool,
    /// Reduz animações (pulsos e linha de luz ficam estáticos).
    pub reduce_motion: bool,
    /// Não mostrar o pré-voo ao clicar em Transmitir.
    pub skip_preflight: bool,
}

impl Default for UiAppearanceSettings {
    fn default() -> Self {
        Self {
            preset: UiThemePreset::Black,
            accent: UiAccent::Signal,
            language: UiLanguage::PtBr,
            glass_opacity: 1.0,
            specular_intensity: 1.0,
            radius_scale: 1.0,
            backdrop_intensity: 1.0,
            animate_backdrop: true,
            sidebar_collapsed: false,
            show_status_bar: true,
            real_blur: true,
            dock_layout: DockLayout::default(),
            ui_scale: 1.0,
            follow_system: false,
            spectrum: SpectrumLevel::Subtle,
            live_beam: true,
            spectral_meters: true,
            compact_density: false,
            reduce_motion: false,
            skip_preflight: false,
        }
    }
}

impl UiAppearanceSettings {
    pub fn normalize(&mut self) {
        self.glass_opacity = self.glass_opacity.clamp(0.45, 1.55);
        self.specular_intensity = self.specular_intensity.clamp(0.0, 1.8);
        self.radius_scale = self.radius_scale.clamp(0.5, 1.4);
        self.backdrop_intensity = self.backdrop_intensity.clamp(0.0, 1.4);
        self.ui_scale = if self.ui_scale.is_finite() {
            self.ui_scale.clamp(0.8, 1.5)
        } else {
            1.0
        };
        // Presets antigos (Prism, Liquid Glass, Neumórfico) viram Escuro ou Claro.
        self.preset = match self.preset {
            UiThemePreset::Black | UiThemePreset::White => self.preset,
            UiThemePreset::PrismLight
            | UiThemePreset::PrismGlassLight
            | UiThemePreset::Frost
            | UiThemePreset::MinimalLight => UiThemePreset::White,
            _ => UiThemePreset::Black,
        };
        self.dock_layout.normalize();
    }
}

// ------------------------------------------------------------------ Gravação & Modo Ao Vivo

/// Contêiner final da gravação local (o motor grava WebM e remuxa com o FFmpeg empacotado).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RecordingFormat {
    #[default]
    Mp4,
    Mkv,
    Mov,
    Webm,
}

/// Encoder de vídeo escolhido pelo usuário (`Auto` = melhor disponível detectado no FFmpeg).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EncoderKind {
    #[default]
    Auto,
    X264,
    OpenH264,
    Nvenc,
    Qsv,
    Amf,
    Vaapi,
    VideoToolbox,
}

/// Codec de vídeo da saída.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EncoderCodec {
    #[default]
    H264,
    Hevc,
    Av1,
}

/// Controle de taxa: bitrate constante, variável (com pico) ou qualidade constante.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RateControl {
    #[default]
    Cbr,
    Vbr,
    Cqp,
}

/// Compromisso velocidade × qualidade, mapeado para o preset de cada encoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EncoderPreset {
    Quality,
    #[default]
    Balanced,
    Performance,
}

/// Perfil H.264/HEVC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EncoderProfile {
    Baseline,
    Main,
    #[default]
    High,
}

/// Ajuste fino do encoder para o tipo de conteúdo ou de entrega (`-tune`, `-usage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum EncoderTune {
    /// O PrismCast escolhe conforme o preset e o controle de taxa.
    #[default]
    Auto,
    Quality,
    LowLatency,
    UltraLowLatency,
    /// Filme e câmera (x264).
    Film,
    /// Desenho e jogos com áreas lisas (x264/x265).
    Animation,
}

/// Passagens por quadro do NVENC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Multipass {
    #[default]
    Off,
    /// Primeira passagem em 1/4 da resolução.
    Quarter,
    Full,
}

/// Prioridade do processo no Windows (Avançado → Geral do OBS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ProcessPriority {
    #[default]
    Normal,
    AboveNormal,
    High,
}

/// Tamanho máximo do texto de opções personalizadas do encoder.
const MAX_CUSTOM_OPTIONS_LEN: usize = 500;

/// Ajustes completos de um encoder (equivalente ao modo Avançado de Saída do OBS).
/// Na transmissão o bitrate efetivo vem do grupo/ABR; `bitrate_kbps` vale para a gravação.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct EncoderSettings {
    pub kind: EncoderKind,
    pub codec: EncoderCodec,
    pub rate_control: RateControl,
    pub bitrate_kbps: u32,
    /// Pico do VBR.
    pub max_bitrate_kbps: u32,
    /// Qualidade do CQP/CRF (menor = melhor).
    pub cq: u32,
    pub keyint_sec: u32,
    pub preset: EncoderPreset,
    pub profile: EncoderProfile,
    pub bframes: u32,
    pub audio_bitrate_kbps: u32,
    /// Faixa de áudio (1–6) enviada na transmissão. Padrão: faixa 1.
    #[serde(default = "default_stream_audio_track")]
    pub audio_track: u8,
    pub tune: EncoderTune,
    /// Buffer do controle de taxa (VBV), em kbps. 0 = automático (2× o pico).
    pub buffer_kbps: u32,
    /// Analisa quadros à frente para distribuir melhor o bitrate (custa latência e GPU).
    pub lookahead: bool,
    /// Quantização adaptativa ("ajuste psicovisual" do OBS).
    pub adaptive_quantization: bool,
    pub multipass: Multipass,
    /// Opções extras do encoder, no formato `chave=valor chave=valor`.
    pub custom_options: String,
}

pub fn default_stream_audio_track() -> u8 {
    1
}

impl Default for EncoderSettings {
    fn default() -> Self {
        Self {
            kind: EncoderKind::Auto,
            codec: EncoderCodec::H264,
            rate_control: RateControl::Cbr,
            bitrate_kbps: 6000,
            max_bitrate_kbps: 9000,
            cq: 20,
            keyint_sec: 2,
            preset: EncoderPreset::Balanced,
            profile: EncoderProfile::High,
            bframes: 2,
            audio_bitrate_kbps: 160,
            audio_track: 1,
            tune: EncoderTune::Auto,
            buffer_kbps: 0,
            lookahead: false,
            adaptive_quantization: false,
            multipass: Multipass::Off,
            custom_options: String::new(),
        }
    }
}

impl EncoderSettings {
    /// Padrão de gravação: qualidade constante, sem limite de bitrate de rede.
    pub fn recording_default() -> Self {
        Self {
            rate_control: RateControl::Cqp,
            cq: 20,
            bitrate_kbps: 40_000,
            max_bitrate_kbps: 60_000,
            preset: EncoderPreset::Quality,
            audio_bitrate_kbps: 192,
            ..Self::default()
        }
    }

    pub fn normalize(&mut self) {
        self.bitrate_kbps = self.bitrate_kbps.clamp(500, 150_000);
        self.max_bitrate_kbps = self.max_bitrate_kbps.clamp(self.bitrate_kbps, 200_000);
        self.cq = self.cq.clamp(0, 51);
        self.keyint_sec = self.keyint_sec.clamp(1, 10);
        self.bframes = self.bframes.min(4);
        self.audio_bitrate_kbps = self.audio_bitrate_kbps.clamp(64, 320);
        self.audio_track = self.audio_track.clamp(1, 6);
        if self.buffer_kbps > 0 {
            self.buffer_kbps = self.buffer_kbps.clamp(100, 400_000);
        }
        if self.custom_options.chars().count() > MAX_CUSTOM_OPTIONS_LEN {
            self.custom_options = self
                .custom_options
                .chars()
                .take(MAX_CUSTOM_OPTIONS_LEN)
                .collect();
        }
    }
}

/// Ajustes de gravação local (Fase 0/1 do plano de paridade com o OBS).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct RecordingSettings {
    pub format: RecordingFormat,
    /// `true` = grava com o mesmo encoder da transmissão (como o modo Simples do OBS).
    pub use_stream_encoder: bool,
    pub encoder: EncoderSettings,
    /// Padrão do nome do arquivo (strftime: `%Y`, `%m`, `%d`, `%H`, `%M`, `%S`), sem extensão.
    pub filename_pattern: String,
    /// Divide a gravação a cada N minutos (0 = não divide).
    pub split_minutes: u32,
    /// Divide a gravação a cada N MB (0 = não divide).
    pub split_mb: u32,
    /// Faixas de áudio gravadas no arquivo, como máscara de bits (bit 0 = faixa 1). Padrão: faixa 1.
    pub audio_tracks: u8,
    /// Começa a gravar sozinho quando a transmissão começa.
    pub auto_record_on_stream: bool,
    /// Continua gravando quando a transmissão termina (só para gravação iniciada junto com ela).
    pub keep_recording_after_stream: bool,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            format: RecordingFormat::Mp4,
            use_stream_encoder: false,
            encoder: EncoderSettings::recording_default(),
            filename_pattern: "PrismCast_%Y-%m-%d_%H-%M-%S".to_string(),
            split_minutes: 0,
            split_mb: 0,
            audio_tracks: default_audio_tracks(),
            auto_record_on_stream: false,
            keep_recording_after_stream: false,
        }
    }
}

/// Rede da transmissão: reconexão automática e atraso (equivalente a Avançado → Rede/Atraso do OBS).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NetworkSettings {
    pub reconnect_enabled: bool,
    /// Espera entre tentativas, em segundos.
    pub reconnect_delay_sec: u32,
    /// Máximo de tentativas antes de desistir (0 = sem limite).
    pub reconnect_max_retries: u32,
    /// Atraso proposital da transmissão, em segundos (0 = ao vivo de verdade).
    pub stream_delay_sec: u32,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            reconnect_enabled: true,
            reconnect_delay_sec: 10,
            reconnect_max_retries: 20,
            stream_delay_sec: 0,
        }
    }
}

impl NetworkSettings {
    pub fn normalize(&mut self) {
        self.reconnect_delay_sec = self.reconnect_delay_sec.clamp(1, 120);
        self.reconnect_max_retries = self.reconnect_max_retries.min(1000);
        self.stream_delay_sec = self.stream_delay_sec.min(1800);
    }
}

/// Filtro de redimensionamento da saída (canvas → resolução de saída).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ScaleFilter {
    Bilinear,
    Area,
    #[default]
    Bicubic,
    Lanczos,
}

/// Espaço de cor da saída.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ColorSpace {
    Rec601,
    #[default]
    Rec709,
    /// HDR PQ (Rec.2100).
    Rec2100Pq,
    /// HDR HLG (Rec.2100).
    Rec2100Hlg,
}

/// Faixa de cor: limitada (TV, padrão das plataformas) ou completa (PC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ColorRange {
    #[default]
    Limited,
    Full,
}

/// Vídeo (equivalente a Ajustes → Vídeo e Avançado → Vídeo do OBS).
/// `base_*` = canvas onde a cena é montada; `output_*` = resolução enviada/gravada.
/// FPS como fração (`fps_num / fps_den`): 30/1, 60/1, 30000/1001 (29,97), 60000/1001 (59,94).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct VideoSettings {
    pub base_width: u32,
    pub base_height: u32,
    pub output_width: u32,
    pub output_height: u32,
    pub scale_filter: ScaleFilter,
    pub fps_num: u32,
    pub fps_den: u32,
    pub color_space: ColorSpace,
    pub color_range: ColorRange,
}

impl Default for VideoSettings {
    fn default() -> Self {
        Self {
            base_width: 1920,
            base_height: 1080,
            output_width: 1920,
            output_height: 1080,
            scale_filter: ScaleFilter::Bicubic,
            fps_num: 30,
            fps_den: 1,
            color_space: ColorSpace::Rec709,
            color_range: ColorRange::Limited,
        }
    }
}

impl VideoSettings {
    pub fn normalize(&mut self) {
        self.base_width = self.base_width.clamp(320, 7680) & !1;
        self.base_height = self.base_height.clamp(240, 4320) & !1;
        self.output_width = self.output_width.clamp(320, 7680) & !1;
        self.output_height = self.output_height.clamp(240, 4320) & !1;
        self.fps_den = self.fps_den.clamp(1, 1001);
        self.fps_num = self.fps_num.clamp(self.fps_den, 240 * self.fps_den);
    }

    /// FPS como número real (29,97 para 30000/1001).
    pub fn fps(&self) -> f64 {
        f64::from(self.fps_num) / f64::from(self.fps_den.max(1))
    }
}

/// Layout de canais da saída de áudio (transmissão e gravação).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ChannelLayout {
    Mono,
    #[default]
    Stereo,
    #[serde(rename = "2.1")]
    TwoPointOne,
    #[serde(rename = "4.0")]
    Quad,
    #[serde(rename = "4.1")]
    FourPointOne,
    #[serde(rename = "5.1")]
    FivePointOne,
    #[serde(rename = "7.1")]
    SevenPointOne,
}

/// Velocidade de queda dos medidores de áudio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum MeterDecay {
    #[default]
    Fast,
    Medium,
    Slow,
}

/// Tipo de pico mostrado nos medidores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PeakMeter {
    #[default]
    Sample,
    /// Pico verdadeiro (inter-amostra, sobreamostragem 4×), como recomendado por EBU R128.
    TruePeak,
}

/// Áudio global (Ajustes → Áudio do OBS). O mixer interno continua em 48 kHz estéreo;
/// taxa e layout são aplicados na saída (transmissão e gravação).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AudioOutputSettings {
    /// 44100 ou 48000.
    pub sample_rate: u32,
    pub channel_layout: ChannelLayout,
    pub meter_decay: MeterDecay,
    pub peak_meter: PeakMeter,
}

impl Default for AudioOutputSettings {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channel_layout: ChannelLayout::Stereo,
            meter_decay: MeterDecay::Fast,
            peak_meter: PeakMeter::Sample,
        }
    }
}

impl AudioOutputSettings {
    pub fn normalize(&mut self) {
        if self.sample_rate != 44_100 {
            self.sample_rate = 48_000;
        }
    }
}

/// Plugin WASM instalado (pasta com `plugin.json` + `plugin.wasm`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginEntry {
    pub id: String,
    pub enabled: bool,
    /// Permissões concedidas pelo usuário (ex.: "frames", "audio", "commands", "network").
    pub granted: Vec<String>,
    /// Ajustes do plugin, no formato do esquema que ele declara.
    pub settings: serde_json::Value,
}

/// Plugins WASM (Fase 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PluginSettings {
    pub plugins: Vec<PluginEntry>,
}

/// Script de automação (Rhai).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ScriptEntry {
    pub id: String,
    pub path: String,
    pub enabled: bool,
}

/// Scripts de automação (Fase 5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ScriptSettings {
    pub scripts: Vec<ScriptEntry>,
}

/// NDI: saída do programa/prévia e caminho opcional do runtime instalado.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct NdiSettings {
    pub program_output_enabled: bool,
    pub program_output_name: String,
    pub preview_output_enabled: bool,
    pub preview_output_name: String,
    /// Caminho manual da biblioteca do NDI Runtime (vazio = procurar nos locais padrão).
    pub runtime_path: Option<String>,
}

impl Default for NdiSettings {
    fn default() -> Self {
        Self {
            program_output_enabled: false,
            program_output_name: "PrismCast Programa".to_string(),
            preview_output_enabled: false,
            preview_output_name: "PrismCast Prévia".to_string(),
            runtime_path: None,
        }
    }
}

/// Modo Ao Vivo: foco em troca de cena + chat enquanto a live está no ar.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LiveModeSettings {
    /// Oculta os painéis de ajuste enquanto alguma transmissão estiver no ar.
    pub hide_settings_when_live: bool,
}

impl Default for LiveModeSettings {
    fn default() -> Self {
        Self {
            hide_settings_when_live: true,
        }
    }
}

// ------------------------------------------------------------------ Preferências Globais (AppSettings Schema v3)

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppSettings {
    pub schema_version: u32,
    pub device_name: String,
    pub host_name: String,
    pub viewer_name: String,
    pub quality: QualitySettings,
    pub preset_id: PresetId,
    pub require_pin: bool,
    pub preferred_interface: Option<String>,
    pub firewall_prompt_dismissed: bool,
    pub audio_mixer: AudioMixerSettings,
    pub studio: StudioCompositorSettings,
    pub hotkeys: HotkeyBindings,
    pub destinations: Vec<Destination>,
    pub scenes: StudioScenesState,
    #[serde(rename = "live", alias = "liveInfo")]
    pub live_info: LiveInfo,
    pub chat: ChatSettings,
    pub kit_path: Option<String>,
    pub twitch_client_id: String,
    pub recording_dir: Option<String>,
    pub ffmpeg_path: Option<String>,
    pub chat_window_bounds: Option<WindowBounds>,
    pub gpu_pipeline: GpuPipelineSettings,
    pub dynamic_bitrate: DynamicBitrateSettings,
    pub virtual_camera: VirtualCameraSettings,
    pub external_control: ExternalControlSettings,
    pub updater: UpdaterSettings,
    pub ui_appearance: UiAppearanceSettings,
    /// Assistente de primeiro uso (tela → microfone → destino) já concluído ou pulado.
    pub onboarding_completed: bool,
    pub recording: RecordingSettings,
    pub live_mode: LiveModeSettings,
    /// Encoder da transmissão (codec, controle de taxa, preset, keyframe, perfil, B-frames).
    pub stream_encoder: EncoderSettings,
    pub network: NetworkSettings,
    pub video: VideoSettings,
    pub audio_output: AudioOutputSettings,
    pub plugins: PluginSettings,
    pub scripts: ScriptSettings,
    pub ndi: NdiSettings,
    pub process_priority: ProcessPriority,
}

impl Default for AppSettings {
    fn default() -> Self {
        let name = hostname::get()
            .ok()
            .and_then(|h| h.into_string().ok())
            .unwrap_or_else(|| "PrismCast PC".to_string());
        Self {
            schema_version: SCHEMA_VERSION,
            device_name: name.clone(),
            host_name: name.clone(),
            viewer_name: name,
            quality: QualitySettings::default(),
            preset_id: PresetId::Filme,
            require_pin: true,
            preferred_interface: None,
            firewall_prompt_dismissed: false,
            audio_mixer: AudioMixerSettings::default(),
            studio: StudioCompositorSettings::default(),
            hotkeys: HotkeyBindings::default(),
            destinations: Vec::new(),
            scenes: StudioScenesState::default(),
            live_info: LiveInfo::default(),
            chat: ChatSettings::default(),
            kit_path: None,
            twitch_client_id: String::new(),
            recording_dir: None,
            ffmpeg_path: None,
            chat_window_bounds: None,
            gpu_pipeline: GpuPipelineSettings::default(),
            dynamic_bitrate: DynamicBitrateSettings::default(),
            virtual_camera: VirtualCameraSettings::default(),
            external_control: ExternalControlSettings::default(),
            updater: UpdaterSettings::default(),
            ui_appearance: UiAppearanceSettings::default(),
            onboarding_completed: false,
            recording: RecordingSettings::default(),
            live_mode: LiveModeSettings::default(),
            stream_encoder: EncoderSettings::default(),
            network: NetworkSettings::default(),
            video: VideoSettings::default(),
            audio_output: AudioOutputSettings::default(),
            plugins: PluginSettings::default(),
            scripts: ScriptSettings::default(),
            ndi: NdiSettings::default(),
            process_priority: ProcessPriority::default(),
        }
    }
}

impl AppSettings {
    pub fn normalize(&mut self) {
        self.schema_version = SCHEMA_VERSION;
        if self.device_name.trim().is_empty() && !self.host_name.trim().is_empty() {
            self.device_name = self.host_name.clone();
        } else if self.host_name.trim().is_empty() && !self.device_name.trim().is_empty() {
            self.host_name = self.device_name.clone();
        }
        self.quality.normalize();
        self.audio_mixer.normalize();
        self.studio.normalize();
        self.scenes.normalize();
        self.chat.normalize();
        self.dynamic_bitrate.normalize();
        self.virtual_camera.normalize();
        self.external_control.normalize();
        self.ui_appearance.normalize();
        self.stream_encoder.normalize();
        self.recording.encoder.normalize();
        self.network.normalize();
        self.video.normalize();
        self.audio_output.normalize();
        for dest in &mut self.destinations {
            dest.normalize();
        }
    }
}

// ------------------------------------------------------------------ Chat LAN & Reações

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub senderId: String,
    pub senderName: String,
    pub role: String, // "host" | "viewer" | "system"
    pub text: String,
    pub timestamp: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct ReactionEvent {
    pub id: String,
    pub senderName: String,
    pub emoji: String,
    pub timestamp: u64,
}

// ------------------------------------------------------------------ Descoberta UDP

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum DiscoveryMessage {
    #[serde(rename_all = "camelCase")]
    Announce {
        v: u32,
        id: String,
        name: String,
        ip: String,
        port: u16,
        requires_pin: bool,
        source_name: String,
        source_kind: SourceKind,
        viewers: usize,
        max_viewers: usize,
        started_at: u64,
    },
    Query {
        v: u32,
    },
    Bye {
        v: u32,
        id: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredHost {
    pub id: String,
    pub name: String,
    pub ip: String,
    pub port: u16,
    pub requires_pin: bool,
    pub source_name: String,
    pub source_kind: SourceKind,
    pub viewers: usize,
    pub max_viewers: usize,
    pub started_at: u64,
    pub last_seen: u64,
}

// ------------------------------------------------------------------ Sinalização WebRTC + Chat LAN

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionDescriptionPayload {
    #[serde(rename = "type")]
    pub desc_type: String,
    pub sdp: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IceCandidatePayload {
    pub candidate: String,
    pub sdp_mid: Option<String>,
    pub sdp_m_line_index: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username_fragment: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RejectReason {
    PinInvalido,
    SalaCheia,
    VersaoIncompativel,
    Bloqueado,
    SemTransmissao,
}

impl RejectReason {
    pub fn message(&self) -> &'static str {
        match self {
            RejectReason::PinInvalido => "Código incorreto.",
            RejectReason::SalaCheia => "A transmissão já está com o número máximo de espectadores.",
            RejectReason::VersaoIncompativel => {
                "As duas máquinas estão com versões diferentes do app."
            }
            RejectReason::Bloqueado => {
                "Muitas tentativas erradas. Espere um minuto e tente de novo."
            }
            RejectReason::SemTransmissao => "Este computador não está transmitindo no momento.",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "kebab-case")]
pub enum ViewerToHost {
    Hello {
        v: u32,
        name: String,
        pin: Option<String>,
    },
    Answer {
        desc: SessionDescriptionPayload,
    },
    Ice {
        candidate: IceCandidatePayload,
    },
    Ping {
        #[serde(rename = "sentAt")]
        sent_at: u64,
    },
    Chat {
        text: String,
    },
    Reaction {
        emoji: String,
    },
    VoiceOffer {
        desc: SessionDescriptionPayload,
    },
    VoiceIce {
        candidate: IceCandidatePayload,
    },
    Bye,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "kebab-case")]
pub enum HostToViewer {
    #[serde(rename_all = "camelCase")]
    Welcome {
        viewer_id: String,
        host_name: String,
        source_name: String,
        source_kind: SourceKind,
    },
    #[serde(rename_all = "camelCase")]
    Rejected {
        reason: RejectReason,
        #[serde(skip_serializing_if = "Option::is_none")]
        retry_after_ms: Option<u64>,
    },
    Offer {
        desc: SessionDescriptionPayload,
    },
    Ice {
        candidate: IceCandidatePayload,
    },
    Pong {
        #[serde(rename = "sentAt")]
        sent_at: u64,
    },
    Chat {
        message: ChatMessage,
    },
    Reaction {
        reaction: ReactionEvent,
    },
    #[serde(rename_all = "camelCase")]
    SourceChanged {
        source_name: String,
        source_kind: SourceKind,
    },
    VoiceAnswer {
        desc: SessionDescriptionPayload,
    },
    VoiceIce {
        candidate: IceCandidatePayload,
    },
    Kicked,
    Ended,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectedViewer {
    pub id: String,
    pub name: String,
    pub address: String,
    pub joined_at: u64,
    pub ping_ms: Option<u64>,
}

// ------------------------------------------------------------------ Captura / Sistema

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct DesktopSource {
    pub id: String,
    pub name: String,
    pub kind: SourceKind,
    pub thumbnail: String,
    pub app_icon: Option<String>,
    pub display_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_app_settings_partial_json_and_normalize() {
        let json = r#"{
            "schemaVersion": 3,
            "hostName": "Meu PC",
            "live": { "title": "Ao Vivo", "categoryName": "Just Chatting" },
            "audioMixer": {
                "monitorDeviceId": "headset-1",
                "channels": [
                    {
                        "id": "party",
                        "kind": "party_voice",
                        "name": "Party Voice",
                        "volumeDb": 99.0,
                        "filters": {
                            "eqEnabled": true,
                            "eqLowDb": 30.0,
                            "duckingEnabled": true,
                            "duckingAmountDb": -90.0,
                            "compressor": { "ratio": 0.2 }
                        }
                    }
                ]
            },
            "scenes": {
                "transitionType": "fade-to-black",
                "scenes": [
                    {
                        "id": "s1",
                        "name": "Cena",
                        "items": [
                            {
                                "id": "i1",
                                "transform": { "flipX": true, "opacity": 5.0 }
                            }
                        ]
                    }
                ]
            }
        }"#;

        let mut settings: AppSettings = serde_json::from_str(json).expect("valid v3 json");
        settings.device_name.clear();
        settings.normalize();

        assert_eq!(settings.device_name, "Meu PC");
        assert_eq!(settings.live_info.title, "Ao Vivo");
        assert_eq!(
            settings.audio_mixer.monitor_device_id.as_deref(),
            Some("headset-1")
        );
        let ch = &settings.audio_mixer.channels[0];
        assert_eq!(ch.kind, AudioChannelKind::PartyVoice);
        assert_eq!(ch.volume_db, MAX_DB);
        assert_eq!(ch.filters.eq_low_db, 12.0);
        assert_eq!(ch.filters.ducking_amount_db, -40.0);
        assert_eq!(ch.filters.compressor.ratio, 1.0);
        assert_eq!(settings.scenes.transition_type, TransitionType::FadeToBlack);
        let t = &settings.scenes.scenes[0].items[0].transform;
        assert!(t.flip_x);
        assert_eq!(t.opacity, 1.0);
    }

    #[test]
    fn test_app_settings_serializes_live_field_and_accepts_legacy_live_info() {
        let mut settings = AppSettings::default();
        settings.live_info.title = "Minha Live".to_string();
        settings.live_info.category_name = "Just Chatting".to_string();

        let serialized = serde_json::to_value(&settings).expect("serialize AppSettings");
        assert_eq!(
            serialized
                .get("live")
                .and_then(|v| v.get("title"))
                .and_then(|v| v.as_str()),
            Some("Minha Live")
        );
        assert!(
            serialized.get("liveInfo").is_none(),
            "AppSettings deve serializar como 'live' para o frontend"
        );
        assert_eq!(
            serialized
                .get("updater")
                .and_then(|v| v.get("autoCheck"))
                .and_then(|v| v.as_bool()),
            Some(true)
        );

        let legacy: AppSettings = serde_json::from_str(
            r#"{ "liveInfo": { "title": "Legado", "categoryId": "1", "categoryName": "Games" } }"#,
        )
        .expect("deserialize legacy liveInfo");
        assert_eq!(legacy.live_info.title, "Legado");
        assert_eq!(legacy.ui_appearance.preset, UiThemePreset::Black);
        // Configs antigas, sem `uiScale`, voltam à escala padrão.
        assert_eq!(legacy.ui_appearance.ui_scale, 1.0);
    }

    #[test]
    fn test_ui_appearance_normalization_and_cycle() {
        let mut settings = AppSettings::default();
        settings.ui_appearance.glass_opacity = 99.0;
        settings.ui_appearance.specular_intensity = -5.0;
        settings.ui_appearance.radius_scale = 0.1;
        settings.ui_appearance.backdrop_intensity = 4.0;
        settings.ui_appearance.ui_scale = 9.0;
        settings.normalize();

        assert_eq!(settings.ui_appearance.glass_opacity, 1.55);
        assert_eq!(settings.ui_appearance.specular_intensity, 0.0);
        assert_eq!(settings.ui_appearance.radius_scale, 0.5);
        assert_eq!(settings.ui_appearance.backdrop_intensity, 1.4);
        assert_eq!(settings.ui_appearance.ui_scale, 1.5);

        let mut p = UiThemePreset::Black;
        for _ in 0..UiThemePreset::ALL.len() {
            p = p.next();
        }
        assert_eq!(p, UiThemePreset::Black);

        // Presets legados viram Escuro/Claro conforme a polaridade.
        for (old, new) in [
            (UiThemePreset::PrismCarbon, UiThemePreset::Black),
            (UiThemePreset::Onyx, UiThemePreset::Black),
            (UiThemePreset::PrismLight, UiThemePreset::White),
            (UiThemePreset::MinimalLight, UiThemePreset::White),
        ] {
            let mut s = AppSettings::default();
            s.ui_appearance.preset = old;
            s.normalize();
            assert_eq!(s.ui_appearance.preset, new, "{old:?}");
        }
        assert!(!UiThemePreset::White.is_dark());
        assert_eq!(
            UiThemePreset::Black.toggled_polarity(),
            UiThemePreset::White
        );
    }
}

#[cfg(test)]
mod audio_track_defaults_tests {
    use super::*;

    #[test]
    fn audio_channel_defaults_to_track_one_in_code_and_json() {
        assert_eq!(AudioChannel::default().tracks, 1);
        let ch: AudioChannel = serde_json::from_str(r#"{"id":"mic"}"#).unwrap();
        assert_eq!(ch.tracks, 1);
        assert_eq!(RecordingSettings::default().audio_tracks, 1);
        assert_eq!(EncoderSettings::default().audio_track, 1);
    }
}

#[cfg(test)]
mod video_filter_serde_tests {
    use super::*;

    #[test]
    fn video_filter_round_trips_with_tagged_kind() {
        let f = VideoFilter {
            id: "f1".into(),
            name: "Chroma".into(),
            enabled: true,
            kind: VideoFilterKind::ChromaKey {
                key_color: "#00ff00".into(),
                similarity: 0.4,
                smoothness: 0.08,
                spill: 0.1,
            },
        };
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(v["kind"]["type"], "chroma-key");
        assert_eq!(v["kind"]["keyColor"], "#00ff00");
        let back: VideoFilter = serde_json::from_value(v).unwrap();
        assert_eq!(back, f);
        // Itens antigos, sem filtros nem grupo, continuam carregando.
        let item: SceneItem = serde_json::from_str(r#"{"id":"a","type":"color_source"}"#).unwrap();
        assert!(item.video_filters.is_empty() && item.group_id.is_none());
    }
}

#[cfg(test)]
mod audio_output_serde_tests {
    use super::*;

    #[test]
    fn channel_layout_uses_obs_style_names() {
        assert_eq!(
            serde_json::to_value(ChannelLayout::FivePointOne).unwrap(),
            "5.1"
        );
        assert_eq!(
            serde_json::to_value(ChannelLayout::SevenPointOne).unwrap(),
            "7.1"
        );
        assert_eq!(
            serde_json::to_value(ChannelLayout::Stereo).unwrap(),
            "stereo"
        );
        let mut a = AudioOutputSettings {
            sample_rate: 32_000,
            ..Default::default()
        };
        a.normalize();
        assert_eq!(a.sample_rate, 48_000);
        assert_eq!(AudioChannel::default().balance, 0.0);
    }
}

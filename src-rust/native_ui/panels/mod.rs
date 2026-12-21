//! Telas e painéis do PrismCast Studio na linguagem Prism da `egui-prismglass` 0.3.
//!
//! - **Barra superior** sólida com contexto (aba / cena), Tally com cronômetro e grupos de
//!   ações com ícones vetoriais (modos de visualização · gravação · CTA ao vivo).
//! - **Trilho lateral** em vidro (a camada flutuante do material Layered) com marca, seções
//!   Produção / Sistema, badges vivos e alternador rápido claro/escuro.
//! - **Barra de status** com telemetria tabular (FPS, render p95, quadros perdidos, bitrate,
//!   encoder, backend GPU, áudio e clientes externos).
//! - **Estúdio**: palco 16:9 / 9:16 / Modo Estúdio, docks de Cenas, Fontes e Mixer com linhas
//!   de lista, estados vazios e inspetor com abas segmentadas (Propriedades · Chat).
//! - Telas de `Destinos`, `Widgets`, `Rede Local` e `Ajustes` (com galeria de temas e cores).
//!
//! Organização: `chrome` (moldura), `studio` (workspace), `docks`, `inspector` e `screens`.

mod audio_advanced;
mod autoconfig;
mod chrome;
mod docks;
mod inspector;
mod log_viewer;
mod obs_import;
mod onboarding;
mod preflight;
pub(crate) mod profiles_menu;
pub(crate) mod projectors;
mod screens;
mod settings_audio;
pub(crate) mod settings_hotkeys;
mod settings_ndi;
mod settings_network;
pub(crate) mod settings_output;
pub(crate) mod settings_plugins;
mod settings_scripts;
mod settings_video;
mod studio;

pub(crate) use audio_advanced::show_audio_advanced_window;
pub(crate) use autoconfig::{show_autoconfig_wizard, AutoconfigUi};
pub(crate) use chrome::{
    show_confirm_quit_modal, show_end_live_confirm, show_nav_rail, show_status_bar,
    show_toast_overlay, show_top_bar,
};
#[allow(unused_imports)]
use docks::*;
pub(crate) use inspector::show_chat_window;
#[allow(unused_imports)]
use inspector::*;
pub(crate) use log_viewer::{show_log_viewer, LogViewerState};
pub(crate) use obs_import::{show_obs_import_window, ObsImportState};
pub(crate) use onboarding::show_onboarding;
pub(crate) use preflight::{show_preflight, PreflightState};
pub(crate) use profiles_menu::show_profile_windows;
pub(crate) use projectors::show_projectors;
pub(crate) use screens::{
    open_settings_index, show_destinations_screen, show_lan_screen, show_settings_screen,
    show_widgets_screen,
};
pub(crate) use studio::show_studio_workspace;

#[allow(unused_imports)]
use crate::capture::CaptureStatus;
#[allow(unused_imports)]
use crate::compositor::capture_key_for_item;
#[allow(unused_imports)]
use crate::native_ui::i18n::{pick, tr};
#[allow(unused_imports)]
use crate::native_ui::icons::{paint_icon, Icon};
#[allow(unused_imports)]
use crate::native_ui::picker::PickerPurpose;
#[allow(unused_imports)]
use crate::native_ui::stage::{show_stage_viewport, StageAction, StageInteraction};
#[allow(unused_imports)]
use crate::native_ui::theme::pal;
#[allow(unused_imports)]
use crate::native_ui::theme::{self, Btn, BtnOpts, RichTextWeight};
#[allow(unused_imports)]
use crate::native_ui::{
    ensure_window_audio_channel, source_type_badge, transition_label, BgUiMsg, NavTab,
    PrismCastNativeApp, RightTab, ToastNotice,
};
#[allow(unused_imports)]
use crate::protocol::{
    AudioChannel, AudioChannelKind, AudioFilters, AudioMonitorMode, CanvasOrientation,
    ChatFragment, ChatPlatform, Destination, DiscoveredHost, PlatformId, Scene, SceneItem,
    SourceKind, SourceType, TransitionType, TwitchLoginState, UiAccent, UiAppearanceSettings,
    UiLanguage, UiThemePreset, UpdateState, PROGRAM_BUS_LEVEL_ID,
};
#[allow(unused_imports)]
use egui::{pos2, vec2, CornerRadius, Sense, Stroke};
#[allow(unused_imports)]
use egui::{
    Align, Align2, Color32, Context, Frame, Layout, Margin, RichText, Ui, Vec2, ViewportCommand,
};
#[allow(unused_imports)]
use egui_prismglass::{
    animate_spring, paint_glass_surface, BadgeVariant, FontWeight, GlassBadge, GlassButton,
    GlassCard, GlassElevation, GlassPanel, GlassSegmented, GlassSidebar, GlassSlider, GlassToggle,
    PrismContextExt, SpringConfig, SurfaceStyle, ThemeMode,
};
#[allow(unused_imports)]
use serde_json::{json, Value};
#[allow(unused_imports)]
use uuid::Uuid;

// ------------------------------------------------------------------ Helpers de layout

/// Margem externa padrão entre a janela e os painéis flutuantes.
pub(crate) const GUTTER: i8 = 8;

pub(crate) fn tab_title(tab: NavTab) -> &'static str {
    match tab {
        NavTab::Studio => tr("Estúdio"),
        NavTab::Widgets => tr("Widgets"),
        NavTab::Destinations => tr("Destinos"),
        NavTab::Lan => tr("Rede local"),
        NavTab::Settings => tr("Ajustes"),
    }
}

pub(crate) fn tab_icon(tab: NavTab) -> Icon {
    match tab {
        NavTab::Studio => Icon::Studio,
        NavTab::Widgets => Icon::Widgets,
        NavTab::Destinations => Icon::Broadcast,
        NavTab::Lan => Icon::Network,
        NavTab::Settings => Icon::Settings,
    }
}

/// Ícone vetorial para cada tipo de fonte.
pub(crate) fn source_icon(t: SourceType) -> Icon {
    match t {
        SourceType::ScreenCapture => Icon::Monitor,
        SourceType::WindowCapture => Icon::Window,
        SourceType::ImageSource => Icon::Image,
        SourceType::ColorSource => Icon::Swatch,
        SourceType::TextSource => Icon::Text,
        SourceType::BrowserSource => Icon::Globe,
        SourceType::CameraInput => Icon::Camera,
        SourceType::AudioInput => Icon::Mic,
        SourceType::AudioOutput => Icon::Volume,
        SourceType::MediaSource => Icon::Replay,
        SourceType::ImageSlideshow => Icon::Columns,
        SourceType::SceneSource => Icon::Layers,
        SourceType::NdiSource => Icon::Network,
        SourceType::PluginSource => Icon::Bolt,
    }
}

pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        format!(
            "{}…",
            s.chars().take(max.saturating_sub(1)).collect::<String>()
        )
    } else {
        s.to_owned()
    }
}

/// Tempo no ar: maior uptime entre os destinos ativos.
pub(crate) fn live_uptime(app: &PrismCastNativeApp) -> Option<u64> {
    if app.multistream.active {
        Some(
            app.multistream
                .destinations
                .iter()
                .map(|d| d.uptime_sec)
                .max()
                .unwrap_or(0),
        )
    } else if app.recorder.recording {
        Some(app.recorder.recordingDurationSec)
    } else {
        None
    }
}

/// Coluna central de uma página (SPEC §3.5): `max_w` centralizada, com rolagem vertical.
/// Padding 40 em cima e nas laterais (24 na largura `S`). Nunca passa da largura disponível.
pub(crate) fn page(ui: &mut Ui, max_w: f32, add: impl FnOnce(&mut Ui)) {
    let narrow = crate::native_ui::layout::LayoutMetrics::from_ctx(ui.ctx()).wclass
        == crate::native_ui::layout::WidthClass::S;
    let pad = if narrow { 24.0 } else { 40.0 };
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let avail = ui.available_width();
            let col = max_w.min(avail - 2.0 * pad).max(120.0);
            let side = ((avail - col) * 0.5).max(pad);
            ui.add_space(pad);
            ui.horizontal_top(|ui| {
                ui.add_space(side);
                ui.vertical(|ui| {
                    ui.set_width(col);
                    add(ui);
                });
            });
            ui.add_space(pad);
        });
}

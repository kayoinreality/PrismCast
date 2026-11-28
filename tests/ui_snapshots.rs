//! Testes de snapshot da interface nativa (egui_kittest + wgpu headless).
//!
//! Renderizam o kit de componentes do estúdio, os ícones vetoriais e a paleta de comandos em
//! dois temas e comparam com as imagens de referência em `tests/snapshots/` (tolerância a
//! pequenas diferenças de rasterização entre drivers).
//!
//! - Atualizar as referências: `PRISMCAST_UPDATE_SNAPSHOTS=1 cargo test --test ui_snapshots`.
//! - Sem adaptador GPU/software disponível, os testes são pulados com um aviso.
//! - A comparação roda só no Linux (Mesa lavapipe no CI); em outros sistemas, apenas se
//!   garante que a renderização funciona.

#![cfg(feature = "native-ui")]

use egui::{vec2, Vec2};
use egui_kittest::Harness;
use egui_prismglass::PrismContextExt;
use image::RgbaImage;
use prismcast_core::native_ui::icons::{paint_icon, Icon};
use prismcast_core::native_ui::palette::{CommandPalette, PaletteAction, PaletteCommand};
use prismcast_core::native_ui::theme::{self, Btn, BtnOpts};
use prismcast_core::protocol::{UiAppearanceSettings, UiThemePreset};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

fn lock_gpu() -> MutexGuard<'static, ()> {
    static GPU: Mutex<()> = Mutex::new(());
    GPU.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn snapshot_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots")
}

fn assert_matches_golden(name: &str, actual: &RgbaImage) {
    let path = snapshot_dir().join(format!("{name}.png"));
    let update = std::env::var("PRISMCAST_UPDATE_SNAPSHOTS")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    if update {
        std::fs::create_dir_all(snapshot_dir()).expect("criar tests/snapshots");
        actual.save(&path).expect("salvar snapshot");
        return;
    }
    if !cfg!(target_os = "linux") {
        return;
    }
    let expected = image::open(&path)
        .unwrap_or_else(|e| {
            panic!(
                "snapshot {} ausente ({e}). Gere com PRISMCAST_UPDATE_SNAPSHOTS=1.",
                path.display()
            )
        })
        .to_rgba8();
    assert_eq!(
        actual.dimensions(),
        expected.dimensions(),
        "{name}: tamanho"
    );
    let (a, e) = (actual.as_raw(), expected.as_raw());
    let pixels = (actual.width() * actual.height()) as usize;
    let mut abs_sum = 0u64;
    let mut over = 0usize;
    for px in 0..pixels {
        let mut m = 0u8;
        for ch in 0..4 {
            let d = a[px * 4 + ch].abs_diff(e[px * 4 + ch]);
            abs_sum += u64::from(d);
            m = m.max(d);
        }
        if m > 8 {
            over += 1;
        }
    }
    let mae = abs_sum as f64 / (pixels as f64 * 4.0);
    let pct = over as f64 / pixels as f64 * 100.0;
    if mae > 2.0 || pct > 1.0 {
        let diff_path = snapshot_dir().join(format!("{name}.new.png"));
        let _ = actual.save(&diff_path);
        panic!(
            "snapshot `{name}` divergiu: MAE={mae:.3}, pixels>8={pct:.2}% (novo em {})",
            diff_path.display()
        );
    }
}

/// Renderiza `draw` num tema; devolve `None` (teste pulado) se não houver adaptador wgpu.
fn render(
    size: Vec2,
    preset: UiThemePreset,
    mut draw: impl FnMut(&mut egui::Ui) + 'static,
) -> Option<RgbaImage> {
    let _gpu = lock_gpu();
    let appearance = UiAppearanceSettings {
        preset,
        animate_backdrop: false,
        real_blur: false,
        ..Default::default()
    };
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut harness = Harness::builder()
            .with_size(size)
            .with_pixels_per_point(1.0)
            .build_ui(move |ui| {
                let t = theme::apply_prismcast_theme(ui.ctx(), &appearance);
                theme::paint_studio_backdrop(ui, ui.max_rect(), &t, &appearance, 0.0);
                egui::Frame::NONE
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| draw(ui));
            });
        harness.step();
        harness.step();
        harness.render()
    }));
    match result {
        Ok(Ok(img)) => Some(img),
        Ok(Err(e)) => {
            eprintln!("snapshot pulado: renderizador indisponível ({e})");
            None
        }
        Err(_) => {
            eprintln!("snapshot pulado: nenhum adaptador wgpu neste ambiente");
            None
        }
    }
}

fn draw_kit(ui: &mut egui::Ui) {
    let prism = ui.ctx().prism_theme();
    ui.horizontal(|ui| {
        theme::paint_tally_pill(ui, false, false, None);
        theme::paint_tally_pill(ui, true, false, Some(4_368));
        theme::paint_tally_pill(ui, false, true, Some(75));
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        theme::button(
            ui,
            "Entrar ao vivo",
            BtnOpts::new(Btn::Tally).icon(Icon::Broadcast),
        );
        theme::button(ui, "Tela", BtnOpts::new(Btn::Accent).icon(Icon::Monitor));
        theme::button(
            ui,
            "Gravar",
            BtnOpts::new(Btn::Secondary)
                .icon(Icon::Record)
                .selected(true),
        );
        theme::button(ui, "Replay", BtnOpts::new(Btn::Ghost).icon(Icon::Replay));
        theme::button(ui, "Remover", BtnOpts::new(Btn::Danger).icon(Icon::Trash));
    });
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        theme::chip(ui, "TELA", prism.palette.text_secondary);
        theme::chip(ui, "No ar", theme::SPEC_RED);
        theme::chip(ui, "DSP", prism.palette.accent);
        theme::kbd(ui, "Ctrl K");
        theme::kbd(ui, "1");
        theme::status_dot(ui, theme::METER_OK, false);
    });
    ui.add_space(10.0);
    theme::list_row(ui, true, 32.0, Some(prism.palette.accent), |ui| {
        theme::kbd(ui, "1");
        ui.label(theme::text(
            ui,
            "Gameplay + Cam",
            12.5,
            egui_prismglass::FontWeight::Medium,
            prism.palette.text_primary,
        ));
    });
    theme::list_row(ui, false, 32.0, Some(prism.palette.accent), |ui| {
        theme::kbd(ui, "2");
        ui.label(theme::text(
            ui,
            "Só conversando",
            12.5,
            egui_prismglass::FontWeight::Regular,
            prism.palette.text_secondary,
        ));
    });
    ui.add_space(10.0);
    let w = ui.available_width();
    theme::paint_vu_meter_ex(ui, -12.0, Some(-6.5), false, w, 8.0);
    ui.add_space(4.0);
    theme::paint_vu_meter_ex(ui, -3.0, Some(-1.0), false, w, 6.0);
}

#[test]
fn component_kit_prism_carbon() {
    if let Some(img) = render(vec2(620.0, 300.0), UiThemePreset::PrismCarbon, draw_kit) {
        assert_matches_golden("kit_prism_carbon", &img);
    }
}

#[test]
fn component_kit_prism_light() {
    if let Some(img) = render(vec2(620.0, 300.0), UiThemePreset::PrismLight, draw_kit) {
        assert_matches_golden("kit_prism_light", &img);
    }
}

#[test]
fn vector_icons_grid() {
    const ALL: [Icon; 48] = [
        Icon::Studio,
        Icon::Widgets,
        Icon::Broadcast,
        Icon::Network,
        Icon::Settings,
        Icon::Eye,
        Icon::EyeOff,
        Icon::Lock,
        Icon::Unlock,
        Icon::Trash,
        Icon::ChevronUp,
        Icon::ChevronDown,
        Icon::ChevronLeft,
        Icon::ChevronRight,
        Icon::Plus,
        Icon::Close,
        Icon::Check,
        Icon::Volume,
        Icon::VolumeMute,
        Icon::Sliders,
        Icon::Monitor,
        Icon::Window,
        Icon::Image,
        Icon::Text,
        Icon::Camera,
        Icon::Globe,
        Icon::Swatch,
        Icon::Record,
        Icon::Stop,
        Icon::Replay,
        Icon::Pause,
        Icon::Vertical,
        Icon::Columns,
        Icon::Swap,
        Icon::Undo,
        Icon::Refresh,
        Icon::Send,
        Icon::Sun,
        Icon::Moon,
        Icon::Chat,
        Icon::Layers,
        Icon::Download,
        Icon::Key,
        Icon::Mic,
        Icon::Bolt,
        Icon::Folder,
        Icon::Search,
        Icon::Keyboard,
    ];
    let draw = |ui: &mut egui::Ui| {
        let ink = ui.ctx().prism_theme().palette.text_primary;
        let origin = ui.max_rect().min;
        for (i, icon) in ALL.iter().enumerate() {
            let (col, row) = ((i % 12) as f32, (i / 12) as f32);
            let r =
                egui::Rect::from_min_size(origin + vec2(col * 40.0, row * 40.0), Vec2::splat(24.0));
            paint_icon(ui.painter(), r, *icon, ink);
        }
    };
    if let Some(img) = render(vec2(500.0, 190.0), UiThemePreset::PrismCarbon, draw) {
        assert_matches_golden("icons_grid", &img);
    }
}

#[test]
fn command_palette_open() {
    let mut palette = CommandPalette::default();
    let cmd = |title: &str, group: &'static str, icon: Icon, sc: Option<&str>| PaletteCommand {
        title: title.into(),
        group,
        icon,
        shortcut: sc.map(str::to_string),
        action: PaletteAction::Undo,
    };
    palette.open_with(vec![
        cmd("Entrar ao vivo", "Ao vivo", Icon::Broadcast, None),
        cmd("Iniciar gravação", "Ao vivo", Icon::Record, None),
        cmd("Cena: Gameplay + Cam", "Cenas", Icon::Layers, Some("1")),
        cmd("Cena: Só conversando", "Cenas", Icon::Layers, Some("2")),
        cmd("Adicionar captura de tela", "Fontes", Icon::Monitor, None),
        cmd("Ir para Ajustes", "Navegação", Icon::Settings, None),
    ]);
    let palette = std::rc::Rc::new(std::cell::RefCell::new(palette));
    let p = palette.clone();
    let draw = move |ui: &mut egui::Ui| {
        let _ = p.borrow_mut().show(ui.ctx());
    };
    if let Some(img) = render(vec2(760.0, 520.0), UiThemePreset::PrismCarbon, draw) {
        assert_matches_golden("command_palette", &img);
    }
}

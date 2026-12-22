//! Sistema visual do PrismCast Studio sobre `egui-prismglass` 0.3.
//!
//! A versão 0.3 da biblioteca introduz a **linguagem Prism**: tipografia Inter (com algarismos
//! tabulares), rampa neutra de 12 passos, uma única cor de destaque, bordas hairline e dois
//! materiais — **Layered** (conteúdo sólido, vidro apenas no que flutua) e **All glass**
//! (todos os contêineres em vidro fosco). Este módulo:
//!
//! - Constrói os 10 temas do estúdio (5 Prism + 5 clássicos) e aplica a cor de destaque escolhida.
//! - Recria a identidade **Prism Carbon** (neutros carbono quentes + feixes espectrais) na nova
//!   linguagem, mantendo-a como tema padrão.
//! - Expõe o kit de componentes broadcast usado pelos painéis: botões com ícone vetorial,
//!   linhas de lista, Tally, medidores VU, cabeçalhos de seção/página e estados vazios.

use crate::native_ui::i18n::tr;
use crate::native_ui::icons::{paint_icon, Icon};
use crate::protocol::{UiAccent, UiAppearanceSettings, UiThemePreset};
use egui::text::LayoutJob;
use egui::{
    pos2, vec2, Color32, Context, CornerRadius, FontData, FontFamily, FontId, FontInsert,
    FontPriority, Id, InsertFontFamily, Mesh, Painter, Pos2, Rect, Response, Sense, Shadow, Shape,
    Stroke, StrokeKind, TextFormat, Ui, Vec2,
};
use egui_prismglass::{
    animate_hover, animate_pulse, paint_glass_surface, paint_prism_backdrop, prism_font,
    prism_numeric_font, AccentPalette, FontWeight, GlassElevation, GlassSurfaceTokens,
    PrismContextExt, PrismNeutrals, PrismTheme, SurfaceStyle, ThemeMode,
};

// ------------------------------------------------------------------ Tokens (redesign v5)

/// Neutros do redesign (SPEC §1.1 e §1.3). A interface é neutra; a cor aparece só como sinal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Fundo da janela, palco, trilho e barras (preto no escuro, branco no claro).
    pub black: Color32,
    /// Painéis e cards, grupos de lista, campo de busca.
    pub ink_1: Color32,
    /// Hover, campos numéricos, trilho de medidor.
    pub ink_2: Color32,
    /// Item ativo de lista e nav, campos.
    pub ink_3: Color32,
    /// Segmento ativo, trilho de slider e toggle desligado.
    pub ink_4: Color32,
    /// Hairline de 1 px em toda borda.
    pub line: Color32,
    /// Borda de botão secundário, popup e seleção de linha.
    pub line_2: Color32,
    /// Texto principal, botão primário (fundo), alças de seleção.
    pub fg: Color32,
    /// Texto secundário.
    pub fg_2: Color32,
    /// Rótulos, ícones inativos, telemetria.
    pub fg_3: Color32,
    /// Desabilitado, itens ocultos, dicas de atalho.
    pub fg_4: Color32,
}

/// Tema Escuro (padrão): preto liso com neutros frios.
pub const DARK: Palette = Palette {
    black: Color32::from_rgb(0x00, 0x00, 0x00),
    ink_1: Color32::from_rgb(0x0A, 0x0A, 0x0B),
    ink_2: Color32::from_rgb(0x12, 0x12, 0x14),
    ink_3: Color32::from_rgb(0x1A, 0x1A, 0x1D),
    ink_4: Color32::from_rgb(0x26, 0x26, 0x2A),
    line: rgba(255, 255, 255, 19),
    line_2: rgba(255, 255, 255, 33),
    fg: Color32::from_rgb(0xF5, 0xF5, 0xF7),
    fg_2: Color32::from_rgb(0xA1, 0xA1, 0xA6),
    fg_3: Color32::from_rgb(0x6E, 0x6E, 0x73),
    fg_4: Color32::from_rgb(0x45, 0x45, 0x4A),
};

/// Tema Claro: inversão simples da escala do escuro.
pub const LIGHT: Palette = Palette {
    black: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    ink_1: Color32::from_rgb(0xF5, 0xF5, 0xF7),
    ink_2: Color32::from_rgb(0xED, 0xED, 0xF0),
    ink_3: Color32::from_rgb(0xE4, 0xE4, 0xE8),
    ink_4: Color32::from_rgb(0xD4, 0xD4, 0xD9),
    line: rgba(0, 0, 0, 20),
    line_2: rgba(0, 0, 0, 36),
    fg: Color32::from_rgb(0x0A, 0x0A, 0x0B),
    fg_2: Color32::from_rgb(0x4A, 0x4A, 0x50),
    fg_3: Color32::from_rgb(0x7A, 0x7A, 0x80),
    fg_4: Color32::from_rgb(0xB0, 0xB0, 0xB6),
};

/// Paleta do modo escolhido (`true` = Escuro).
pub fn palette_for(dark: bool) -> Palette {
    if dark {
        DARK
    } else {
        LIGHT
    }
}

/// Paleta do contexto, pela polaridade ativa do egui.
pub fn palette(ctx: &Context) -> Palette {
    palette_for(ctx.global_style().visuals.dark_mode)
}

/// Paleta da interface em `ui`.
pub fn pal(ui: &Ui) -> Palette {
    palette(ui.ctx())
}

/// Paleta a partir do tema do PrismCast (fonte de verdade dos componentes).
fn pal_of(theme: &PrismTheme) -> Palette {
    palette_for(theme.mode == ThemeMode::Dark)
}

// ------------------------------------------------------------------ Espectro

pub const SPEC_RED: Color32 = Color32::from_rgb(0xE5, 0x44, 0x3B);
pub const SPEC_ORANGE: Color32 = Color32::from_rgb(0xF0, 0x8A, 0x24);
pub const SPEC_YELLOW: Color32 = Color32::from_rgb(0xF5, 0xCF, 0x3A);
pub const SPEC_GREEN: Color32 = Color32::from_rgb(0x39, 0xB8, 0x6A);
pub const SPEC_BLUE: Color32 = Color32::from_rgb(0x2E, 0x8B, 0xDB);
pub const SPEC_VIOLET: Color32 = Color32::from_rgb(0x7A, 0x4F, 0xD0);

/// Alias de compatibilidade: o âmbar virou o amarelo de atenção.
pub const SPEC_AMBER: Color32 = SPEC_YELLOW;
/// Alias de compatibilidade: o teal virou o verde de OK/conectado.
pub const SPEC_TEAL: Color32 = SPEC_GREEN;

/// As seis cores do espectro, na ordem da esquerda para a direita.
pub const SPECTRUM: [Color32; 6] = [
    SPEC_RED,
    SPEC_ORANGE,
    SPEC_YELLOW,
    SPEC_GREEN,
    SPEC_BLUE,
    SPEC_VIOLET,
];

/// Tally = vermelho "no ar" / gravando / destrutivo (derivado de `SPEC_RED`).
pub const TALLY: Color32 = SPEC_RED;
pub const TALLY_HOVER: Color32 = Color32::from_rgb(0xEE, 0x5A, 0x50);
pub const TALLY_DARK: Color32 = Color32::from_rgb(0xB8, 0x35, 0x2E);

pub const METER_OK: Color32 = SPEC_GREEN;
pub const METER_WARN: Color32 = SPEC_YELLOW;
pub const METER_CLIP: Color32 = SPEC_RED;

/// Cores de plataforma usadas em chips do Multichat e destinos.
pub const TWITCH: Color32 = Color32::from_rgb(0xA9, 0x70, 0xFF);
pub const YOUTUBE: Color32 = Color32::from_rgb(0xFF, 0x4E, 0x45);
pub const KICK: Color32 = Color32::from_rgb(0x53, 0xFC, 0x18);
pub const TIKTOK: Color32 = Color32::from_rgb(0x25, 0xF4, 0xEE);

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied_const(r, g, b, a)
}

fn with_alpha(c: Color32, a: u8) -> Color32 {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_srgba_unmultiplied();
    let [br, bg, bb, ba] = b.to_srgba_unmultiplied();
    let l = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(ar, br), l(ag, bg), l(ab, bb), l(aa, ba))
}

/// Cor do espectro na posição cíclica `t` (0..1): interpola as seis cores em ordem.
fn spectrum_cyclic(t: f32) -> Color32 {
    let x = t.rem_euclid(1.0) * SPECTRUM.len() as f32;
    let i = (x.floor() as usize).min(SPECTRUM.len() - 1);
    let f = x - i as f32;
    mix(SPECTRUM[i], SPECTRUM[(i + 1) % SPECTRUM.len()], f)
}

/// Gradiente de medidor por nível (SPEC §1.2): verde até 62%, amarelo em 80%, laranja em 90%,
/// vermelho em 100%.
fn meter_color(frac: f32) -> Color32 {
    if frac <= 0.62 {
        SPEC_GREEN
    } else if frac <= 0.80 {
        mix(SPEC_GREEN, SPEC_YELLOW, (frac - 0.62) / 0.18)
    } else if frac <= 0.90 {
        mix(SPEC_YELLOW, SPEC_ORANGE, (frac - 0.80) / 0.10)
    } else {
        mix(SPEC_ORANGE, SPEC_RED, (frac - 0.90) / 0.10)
    }
}

/// Pinta o gradiente espectral horizontal de `rect` (seis cores da esquerda para a direita),
/// deslocado ciclicamente por `phase` (0..1). Usado na linha de luz e na borda do Encerrar.
pub fn paint_spectrum_rect(painter: &Painter, rect: Rect, phase: f32) {
    const STEPS: usize = 48;
    let mut mesh = Mesh::default();
    // Cinco intervalos entre as seis cores: a última cor cai exatamente na borda direita.
    let span = (SPECTRUM.len() - 1) as f32 / SPECTRUM.len() as f32;
    for i in 0..=STEPS {
        let f = i as f32 / STEPS as f32;
        let x = rect.left() + rect.width() * f;
        let col = spectrum_cyclic(f * span + phase);
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(pos2(x, rect.top()), col);
        mesh.colored_vertex(pos2(x, rect.bottom()), col);
        if i > 0 {
            mesh.add_triangle(base - 2, base - 1, base);
            mesh.add_triangle(base - 1, base + 1, base);
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// Borda de 1 px com o espectro cíclico ao longo do contorno de `rect` (cantos de raio
/// `radius`). `phase` desloca o espectro (0..1).
pub fn paint_spectrum_stroke(painter: &Painter, rect: Rect, radius: f32, phase: f32) {
    const ARC: usize = 6;
    let r = radius.clamp(0.0, rect.width().min(rect.height()) * 0.5);
    // Centros dos quatro cantos e ângulo inicial de cada arco (y para baixo).
    let corners = [
        (rect.right() - r, rect.top() + r, -90.0_f32),
        (rect.right() - r, rect.bottom() - r, 0.0),
        (rect.left() + r, rect.bottom() - r, 90.0),
        (rect.left() + r, rect.top() + r, 180.0),
    ];
    let mut pts = Vec::with_capacity(corners.len() * (ARC + 1));
    for (cx, cy, start) in corners {
        for k in 0..=ARC {
            let a = (start + 90.0 * k as f32 / ARC as f32).to_radians();
            pts.push(pos2(cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    let n = pts.len();
    let lengths: Vec<f32> = (0..n).map(|i| pts[i].distance(pts[(i + 1) % n])).collect();
    let total = lengths.iter().sum::<f32>().max(1.0);
    let mut acc = 0.0;
    for i in 0..n {
        let mid = acc + lengths[i] * 0.5;
        acc += lengths[i];
        let col = spectrum_cyclic(mid / total + phase);
        painter.line_segment([pts[i], pts[(i + 1) % n]], Stroke::new(1.0, col));
    }
}

// ------------------------------------------------------------------ Construção de Temas

/// Opacidade das camadas flutuantes (popups, menus, paleta, modais, toasts): sempre sólidas.
pub const FLOATING_ALPHA: u8 = 255;

/// Superfície sólida (conteúdo do material Layered): preenchimento chapado + hairline.
fn solid_surface(fill: Color32, border: Color32, radius: f32) -> GlassSurfaceTokens {
    GlassSurfaceTokens {
        tint: fill,
        gradient_top: fill,
        gradient_bottom: fill,
        border,
        specular_top: Color32::TRANSPARENT,
        specular_accent: Color32::TRANSPARENT,
        inner_glow: Color32::TRANSPARENT,
        shadow: Shadow::NONE,
        contact_shadow: Shadow::NONE,
        corner_radius: radius,
        blur_radius: 0.0,
        border_width: 1.0,
        prism_intensity: 0.0,
        vibrancy: 1.0,
        refraction_strength: 0.0,
        chromatic_dispersion: 0.0,
        grain_intensity: 0.0,
        blur_tint_alpha: 1.0,
    }
}

/// Camada flutuante (popups, menus, modais, toasts): superfície sólida + sombra longa.
///
/// É opaca de propósito: o desfoque do `blur-wgpu` só borra o fundo sintético da biblioteca, não o
/// palco ao vivo, então qualquer translucidez deixava o vídeo nítido atrás do texto.
fn floating_surface(dark: bool) -> GlassSurfaceTokens {
    let (tint, border, shadow) = if dark {
        (
            rgba(14, 14, 16, FLOATING_ALPHA),
            rgba(255, 255, 255, 33),
            Color32::from_black_alpha(179),
        )
    } else {
        (
            rgba(250, 250, 251, FLOATING_ALPHA),
            rgba(0, 0, 0, 36),
            Color32::from_black_alpha(46),
        )
    };
    let mut t = solid_surface(tint, border, 16.0);
    t.gradient_top = tint;
    t.gradient_bottom = tint;
    t.shadow = Shadow {
        offset: [0, 30],
        blur: 80,
        spread: 0,
        color: shadow,
    };
    t
}

/// Neutros carbono quentes do PrismCarbon (substituem a rampa fria do Prism Dark).
pub const CARBON_NEUTRALS: PrismNeutrals = PrismNeutrals {
    surface: Color32::from_rgb(20, 19, 17),
    raised: Color32::from_rgb(27, 26, 23),
    sunken: Color32::from_rgb(38, 36, 32),
    control_on: Color32::from_rgb(48, 46, 41),
    border: Color32::from_rgba_premultiplied(19, 18, 17, 19),
    border_strong: Color32::from_rgba_premultiplied(32, 31, 29, 32),
    hover: Color32::from_rgba_premultiplied(10, 10, 9, 10),
    selected: Color32::from_rgba_premultiplied(21, 20, 18, 21),
    muted: Color32::from_rgb(98, 94, 86),
};

/// **PrismCarbon** (legado): a identidade anterior reconstruída na linguagem Prism (Layered) —
/// chassi carbono fosco quente, tipografia marfim, Aurora espectral visível apenas nas frestas e
/// no vidro da barra lateral.
pub fn prism_carbon_theme() -> PrismTheme {
    let mut theme = PrismTheme::prism(ThemeMode::Dark, SurfaceStyle::Layered);
    theme.name = "Prism Carbon".to_owned();

    let p = &mut theme.palette;
    p.canvas = Color32::from_rgb(10, 10, 9);
    p.canvas_secondary = Color32::from_rgb(150, 36, 48);
    p.orb_primary = Color32::from_rgb(168, 100, 30);
    p.orb_secondary = Color32::from_rgb(14, 132, 112);
    p.orb_accent = Color32::from_rgb(30, 86, 170);
    p.text_primary = Color32::from_rgb(241, 237, 228);
    p.text_secondary = Color32::from_rgb(176, 169, 156);
    p.text_muted = Color32::from_rgb(132, 126, 115);
    p.success = Color32::from_rgb(72, 205, 130);
    p.warning = Color32::from_rgb(245, 178, 66);
    p.danger = Color32::from_rgb(244, 92, 76);

    let n = CARBON_NEUTRALS;
    theme.neutrals = n;
    let r = theme.radius;
    theme.surface_subtle = solid_surface(n.raised, n.border, r.lg);
    theme.surface_card = solid_surface(n.raised, n.border, r.lg);
    theme.surface_panel = solid_surface(n.surface, n.border, r.lg);

    // Camadas flutuantes em vidro fumê quente.
    theme.surface_sidebar.tint = rgba(24, 23, 20, 204);
    theme.surface_sidebar.gradient_top = rgba(24, 23, 20, 198);
    theme.surface_sidebar.gradient_bottom = rgba(24, 23, 20, 210);
    theme.surface_floating.tint = rgba(33, 32, 28, 232);
    theme.surface_floating.gradient_top = rgba(33, 32, 28, 226);
    theme.surface_floating.gradient_bottom = rgba(33, 32, 28, 238);
    theme
}

/// Tema monocromático do redesign (Escuro ou Claro): superfícies sólidas, hairlines, acento =
/// tinta (`fg`) e espectro só como sinal. Sem auroras, sem especular e com vidro apenas flutuante.
fn mono_theme(dark: bool) -> PrismTheme {
    let p = palette_for(dark);
    let mode = if dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    let mut theme = PrismTheme::prism(mode, SurfaceStyle::Layered);
    theme.name = if dark { "Escuro" } else { "Claro" }.to_owned();

    let pp = &mut theme.palette;
    pp.canvas = p.black;
    pp.canvas_secondary = p.black;
    pp.orb_primary = p.black;
    pp.orb_secondary = p.black;
    pp.orb_accent = p.black;
    pp.text_primary = p.fg;
    pp.text_secondary = p.fg_2;
    pp.text_muted = p.fg_3;
    pp.accent = p.fg;
    pp.accent_warm = p.fg;
    pp.success = SPEC_GREEN;
    pp.warning = SPEC_YELLOW;
    pp.danger = SPEC_RED;

    theme.neutrals = PrismNeutrals {
        surface: p.ink_1,
        raised: p.ink_2,
        sunken: p.ink_4,
        control_on: p.ink_4,
        border: p.line,
        border_strong: p.line_2,
        hover: p.ink_2,
        selected: p.ink_3,
        muted: p.fg_4,
    };
    // Raios do SPEC §1.4: controles 8, cards 12, popups 16.
    theme.radius.sm = 6.0;
    theme.radius.md = 8.0;
    theme.radius.lg = 12.0;
    theme.radius.xl = 16.0;

    theme.surface_subtle = solid_surface(p.ink_1, p.line, 12.0);
    theme.surface_card = solid_surface(p.ink_1, p.line, 12.0);
    theme.surface_panel = solid_surface(p.black, p.line, 12.0);
    theme.surface_sidebar = solid_surface(p.black, p.line, 0.0);
    theme.surface_floating = floating_surface(dark);
    theme
}

/// `true` para os presets do redesign (Escuro/Claro): acento monocromático e fundo liso.
pub fn is_monochrome(preset: UiThemePreset) -> bool {
    matches!(preset, UiThemePreset::Black | UiThemePreset::White)
}

/// Aplica a cor de destaque escolhida pelo usuário.
///
/// `Signal` é o turquesa espectral da marca: vivo no escuro (texto escuro sobre o botão, via
/// `PrismTheme::on_accent`) e mais profundo no claro para manter contraste ≥ 4.5:1 com branco.
pub fn apply_accent(theme: &mut PrismTheme, accent: UiAccent) {
    let palette = match accent {
        UiAccent::Signal => None,
        UiAccent::Cobalt => Some(AccentPalette::Cobalt),
        UiAccent::Violet => Some(AccentPalette::Violet),
        UiAccent::Emerald => Some(AccentPalette::Emerald),
        UiAccent::Ruby => Some(AccentPalette::Ruby),
        UiAccent::Amber => Some(AccentPalette::Amber),
        UiAccent::Cyan => Some(AccentPalette::Cyan),
        UiAccent::Magenta => Some(AccentPalette::Magenta),
        UiAccent::Graphite => Some(AccentPalette::Graphite),
    };
    if let Some(palette) = palette {
        theme.set_accent_palette(palette);
        return;
    }
    // Signal: parte do Emerald (classificação de contraste mais próxima) e troca o tom.
    theme.set_accent_palette(AccentPalette::Emerald);
    let dark = theme.mode == ThemeMode::Dark;
    theme.palette.accent = if dark {
        SPEC_TEAL
    } else {
        Color32::from_rgb(10, 122, 108)
    };
    theme.palette.accent_warm = if dark {
        Color32::from_rgb(120, 236, 212)
    } else {
        Color32::from_rgb(20, 170, 150)
    };
}

/// Retorna a cor swatch exibida no seletor de destaque.
pub fn accent_swatch(accent: UiAccent) -> Color32 {
    match accent {
        UiAccent::Signal => SPEC_TEAL,
        UiAccent::Cobalt => AccentPalette::Cobalt.swatch(),
        UiAccent::Violet => AccentPalette::Violet.swatch(),
        UiAccent::Emerald => AccentPalette::Emerald.swatch(),
        UiAccent::Ruby => AccentPalette::Ruby.swatch(),
        UiAccent::Amber => AccentPalette::Amber.swatch(),
        UiAccent::Cyan => AccentPalette::Cyan.swatch(),
        UiAccent::Magenta => AccentPalette::Magenta.swatch(),
        UiAccent::Graphite => AccentPalette::Graphite.swatch(),
    }
}

/// Distância angular máxima (em graus de matiz) entre o destaque e o vermelho TALLY para que o
/// destaque seja considerado "parecido com o tally".
const TALLY_HUE_WINDOW_DEG: f32 = 25.0;
/// Saturação HSV mínima para o destaque contar como "vivo" (cinzas/grafites nunca são tally-like).
const TALLY_MIN_SATURATION: f32 = 0.5;

/// Matiz (0..360) e saturação HSV (0..1) de uma cor.
fn hue_sat(c: Color32) -> (f32, f32) {
    let hsva = egui::ecolor::Hsva::from(c);
    (hsva.h * 360.0, hsva.s)
}

/// `true` quando o destaque do tema é um vermelho vivo, a menos de ~25° de matiz do vermelho
/// TALLY (`#D63626`) — caso do Ruby e do Amber dos presets Prism (`#C2410C`, laranja-avermelhado
/// a ~12° do tally, que no palco também se confunde com "no ar").
///
/// Nesses casos o destaque não pode colorir seleções: o operador leria "no ar".
pub fn accent_is_tally_like(accent: Color32) -> bool {
    let (h, s) = hue_sat(accent);
    if s < TALLY_MIN_SATURATION {
        return false;
    }
    let (th, _) = hue_sat(TALLY);
    let diff = (h - th).abs();
    let dist = diff.min(360.0 - diff);
    dist < TALLY_HUE_WINDOW_DEG
}

/// Cor para marcar **seleção** (contorno, alças e etiqueta no palco): o `fg` do tema. A seleção
/// é neutra e nunca colorida, para não ser lida como sinal de "no ar".
pub fn selection_color(theme: &PrismTheme) -> Color32 {
    pal_of(theme).fg
}

/// Instancia o tema base de um preset (sem ajustes do usuário).
pub fn base_theme(preset: UiThemePreset) -> PrismTheme {
    match preset {
        UiThemePreset::Black => mono_theme(true),
        UiThemePreset::White => mono_theme(false),
        UiThemePreset::PrismCarbon => prism_carbon_theme(),
        UiThemePreset::PrismDark => PrismTheme::prism_dark(),
        UiThemePreset::PrismLight => PrismTheme::prism_light(),
        UiThemePreset::PrismGlassDark => PrismTheme::prism_glass_dark(),
        UiThemePreset::PrismGlassLight => PrismTheme::prism_glass_light(),
        UiThemePreset::Onyx => PrismTheme::onyx(),
        UiThemePreset::Glacial => PrismTheme::glacial(),
        UiThemePreset::Frost => PrismTheme::frost(),
        UiThemePreset::MinimalDark => PrismTheme::minimal_dark(),
        UiThemePreset::MinimalLight => PrismTheme::minimal_light(),
    }
}

/// Constrói o `PrismTheme` completo a partir das preferências persistidas do usuário.
pub fn build_prism_theme(appearance: &UiAppearanceSettings) -> PrismTheme {
    let mut theme = base_theme(appearance.preset);
    // Os presets do redesign têm acento monocromático: a cor de destaque não se aplica.
    if !is_monochrome(appearance.preset) {
        apply_accent(&mut theme, appearance.accent);
    }
    theme.glass_opacity_scale = appearance.glass_opacity.clamp(0.45, 1.55);
    theme.specular_scale = appearance.specular_intensity.clamp(0.0, 1.8);
    theme.radius_scale = appearance.radius_scale.clamp(0.5, 1.4);
    theme.real_blur_enabled = appearance.real_blur;
    theme
}

/// Id do dado de contexto que guarda a preferência de medidores espectrais.
fn spectral_meters_id() -> Id {
    Id::NULL.with("prismcast_spectral_meters")
}

/// Medidores espectrais ligados? (padrão `true` antes de qualquer aplicação de tema.)
fn spectral_meters_on(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(spectral_meters_id()))
        .unwrap_or(true)
}

/// Registra Geist (texto e números) uma única vez por contexto. Inter fica como fallback.
fn register_geist_fonts(ctx: &Context) {
    let key = Id::NULL.with("prismcast_geist_fonts");
    if ctx.data(|d| d.get_temp::<bool>(key)).unwrap_or(false) {
        return;
    }
    let family = |name: &'static str, priority: FontPriority| InsertFontFamily {
        family: FontFamily::Name(name.into()),
        priority,
    };
    ctx.add_font(FontInsert::new(
        "geist-regular",
        FontData::from_static(include_bytes!("../../assets/fonts/Geist-Regular.ttf")),
        vec![
            family("prism-400", FontPriority::Highest),
            InsertFontFamily {
                family: FontFamily::Proportional,
                priority: FontPriority::Highest,
            },
        ],
    ));
    ctx.add_font(FontInsert::new(
        "geist-medium",
        FontData::from_static(include_bytes!("../../assets/fonts/Geist-Medium.ttf")),
        vec![family("prism-500", FontPriority::Highest)],
    ));
    ctx.add_font(FontInsert::new(
        "geist-semibold",
        FontData::from_static(include_bytes!("../../assets/fonts/Geist-SemiBold.ttf")),
        vec![family("prism-600", FontPriority::Highest)],
    ));
    ctx.add_font(FontInsert::new(
        "geist-mono-regular",
        FontData::from_static(include_bytes!("../../assets/fonts/GeistMono-Regular.ttf")),
        vec![
            family("prism-num-400", FontPriority::Highest),
            InsertFontFamily {
                family: FontFamily::Monospace,
                priority: FontPriority::Highest,
            },
        ],
    ));
    ctx.add_font(FontInsert::new(
        "geist-mono-medium",
        FontData::from_static(include_bytes!("../../assets/fonts/GeistMono-Medium.ttf")),
        vec![
            family("prism-num-500", FontPriority::Highest),
            family("prism-num-600", FontPriority::Highest),
        ],
    ));
    ctx.data_mut(|d| d.insert_temp(key, true));
}

/// Aplica o tema ao contexto `egui` (fontes Geist, visuals e espaçamentos do estúdio).
pub fn apply_prismcast_theme(ctx: &Context, appearance: &UiAppearanceSettings) -> PrismTheme {
    // Idempotentes: Inter (fallback) e Geist são registrados apenas na primeira chamada.
    egui_prismglass::install_fonts(ctx);
    register_geist_fonts(ctx);
    crate::native_ui::i18n::set_language(appearance.language);
    ctx.data_mut(|d| d.insert_temp(spectral_meters_id(), appearance.spectral_meters));

    // "Seguir o sistema" escolhe Escuro ou Claro pelo tema do sistema operacional.
    let mut effective = appearance.clone();
    if appearance.follow_system {
        effective.preset = match ctx.system_theme() {
            Some(egui::Theme::Light) => UiThemePreset::White,
            _ => UiThemePreset::Black,
        };
    }
    let theme = build_prism_theme(&effective);
    ctx.set_prism_theme(theme.clone());
    apply_prismcast_style(ctx, &theme);

    theme
}

/// Estilo global do estúdio por cima do `set_prism_theme` (visuals, espaçamentos e vidro dos
/// popups). Reaplique depois de qualquer `ctx.set_prism_theme(..)`, que reescreve os visuals.
pub fn apply_prismcast_style(ctx: &Context, theme: &PrismTheme) {
    let p = pal_of(theme);
    let float = glass_tokens(theme, GlassKind::Popup);
    let modal = glass_tokens(theme, GlassKind::Modal);
    let control = CornerRadius::same(8);
    ctx.all_styles_mut(|style| {
        // Os painéis pintam a própria superfície; o fundo da janela é o backdrop.
        style.visuals.panel_fill = Color32::TRANSPARENT;
        style.spacing.scroll.bar_width = 6.0;
        style.spacing.scroll.floating = true;
        style.interaction.tooltip_delay = 0.25;
        style.interaction.selectable_labels = false;
        style.spacing.item_spacing = vec2(8.0, 6.0);
        // Rede de segurança: popups/janelas que ainda usam o frame padrão do egui saem com a mesma
        // superfície sólida das camadas flutuantes (tinta + hairline + sombra).
        style.visuals.window_fill = float.tint;
        style.visuals.window_stroke = Stroke::new(1.0, p.line_2);
        style.visuals.window_shadow = modal.shadow;
        style.visuals.popup_shadow = float.shadow;
        style.visuals.extreme_bg_color = p.ink_2;
        style.visuals.text_edit_bg_color = Some(p.ink_2);
        style.visuals.selection.bg_fill = with_alpha(p.fg, 46);
        style.visuals.selection.stroke = Stroke::new(1.0, p.fg);
        style.visuals.menu_corner_radius = corner_u8(12.0);
        style.visuals.window_corner_radius = corner_u8(modal.corner_radius);
        let w = &mut style.visuals.widgets;
        w.noninteractive.bg_fill = p.black;
        w.noninteractive.weak_bg_fill = p.black;
        w.noninteractive.bg_stroke = Stroke::new(1.0, p.line);
        w.noninteractive.fg_stroke = Stroke::new(1.0, p.fg_2);
        w.noninteractive.corner_radius = control;
        for (vis, fill) in [
            (&mut w.inactive, p.ink_2),
            (&mut w.hovered, p.ink_3),
            (&mut w.active, p.ink_4),
            (&mut w.open, p.ink_3),
        ] {
            vis.bg_fill = fill;
            vis.weak_bg_fill = fill;
            vis.bg_stroke = Stroke::new(1.0, Color32::TRANSPARENT);
            vis.fg_stroke = Stroke::new(1.0, p.fg);
            vis.corner_radius = control;
        }
        // Caixas de seleção e botões de opção desligados precisam aparecer sobre qualquer fundo.
        w.inactive.bg_fill = p.ink_4;
        w.hovered.bg_fill = p.ink_4;
    });
}

// ------------------------------------------------------------------ Backdrop

/// Pinta o fundo do estúdio. Escuro/Claro: fundo liso (`black`), sem auroras nem gradientes.
/// Presets legados mantêm o backdrop com auroras e a assinatura espectral de 2 px no topo.
pub fn paint_studio_backdrop(
    ui: &Ui,
    rect: Rect,
    theme: &PrismTheme,
    appearance: &UiAppearanceSettings,
    time_sec: f64,
) {
    if is_monochrome(appearance.preset) || appearance.follow_system {
        ui.painter().rect_filled(rect, 0.0, pal_of(theme).black);
        return;
    }
    let anim_t = if appearance.animate_backdrop {
        time_sec as f32
    } else {
        0.0
    };
    let mut intensity = appearance.backdrop_intensity.clamp(0.0, 1.4);
    // No material Layered o backdrop só aparece nas frestas e no vidro: luz mais contida.
    if theme.surface_style == SurfaceStyle::Layered {
        intensity *= 0.62;
    }
    // Com o provedor `blur-wgpu` instalado, o backdrop é renderizado na GPU e serve de fonte
    // para o desfoque real das superfícies de vidro; sem ele, cai no caminho puro-egui.
    egui_prismglass::paint_prism_backdrop_ui(ui, rect, theme, anim_t, intensity);
    let painter = ui.painter();

    let bar_alpha = match theme.surface_style {
        SurfaceStyle::Minimal => 110,
        SurfaceStyle::Layered => 150,
        _ => 185,
    };
    let segments = [
        (0.0, 0.25, SPEC_RED),
        (0.25, 0.50, SPEC_AMBER),
        (0.50, 0.75, SPEC_TEAL),
        (0.75, 1.0, SPEC_BLUE),
    ];
    for (a, b, col) in segments {
        let seg_rect = Rect::from_min_max(
            pos2(rect.left() + rect.width() * a, rect.top()),
            pos2(rect.left() + rect.width() * b, rect.top() + 2.0),
        );
        painter.rect_filled(seg_rect, 0.0, with_alpha(col, bar_alpha));
    }
}

// ------------------------------------------------------------------ Tipografia

/// Inter no peso pedido (cai para a fonte proporcional se Inter não estiver instalada).
pub fn font(ui: &Ui, size: f32, weight: FontWeight) -> FontId {
    prism_font(ui.ctx(), size, weight)
}

/// Inter com algarismos tabulares — para FPS, dB, timers e contadores que não podem "dançar".
pub fn num_font(ui: &Ui, size: f32, weight: FontWeight) -> FontId {
    prism_numeric_font(ui.ctx(), size, weight)
}

/// Texto rico em Inter.
pub fn text(
    ui: &Ui,
    s: impl Into<String>,
    size: f32,
    weight: FontWeight,
    color: Color32,
) -> egui::RichText {
    egui::RichText::new(s)
        .font(font(ui, size, weight))
        .color(color)
}

/// Texto rico com algarismos tabulares.
pub fn num_text(
    ui: &Ui,
    s: impl Into<String>,
    size: f32,
    weight: FontWeight,
    color: Color32,
) -> egui::RichText {
    egui::RichText::new(s)
        .font(num_font(ui, size, weight))
        .color(color)
}

/// Rótulo de cabeçalho de seção ou dock: caixa normal, 11.5 px, peso 500 (SPEC §1.5).
pub fn eyebrow_job(ui: &Ui, title: &str, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.append(
        title,
        0.0,
        TextFormat {
            font_id: font(ui, 11.5, FontWeight::Medium),
            color,
            ..Default::default()
        },
    );
    job
}

/// Cabeçalho de seção discreto (caixa-alta, Inter Semibold, tracking +0.7).
pub fn section_heading(ui: &mut Ui, title: &str, theme: &PrismTheme) {
    let job = eyebrow_job(ui, title, theme.palette.text_muted);
    ui.label(job);
}

/// Cabeçalho de página: título 20 pt + subtítulo, com área de ações à direita.
pub fn page_header(
    ui: &mut Ui,
    title: &str,
    subtitle: &str,
    theme: &PrismTheme,
    actions: impl FnOnce(&mut Ui),
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(text(
                ui,
                title,
                21.0,
                FontWeight::Semibold,
                theme.palette.text_primary,
            ));
            ui.label(text(
                ui,
                subtitle,
                12.5,
                FontWeight::Regular,
                theme.palette.text_secondary,
            ));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
    });
    ui.add_space(14.0);
}

/// Pesos Inter para `RichText` (o `.strong()` do egui só muda a cor, não o peso).
pub trait RichTextWeight {
    /// Inter Semibold (600).
    fn semibold(self) -> Self;
    /// Inter Medium (500).
    fn medium(self) -> Self;
}

impl RichTextWeight for egui::RichText {
    fn semibold(self) -> Self {
        self.family(egui::FontFamily::Name("prism-600".into()))
    }
    fn medium(self) -> Self {
        self.family(egui::FontFamily::Name("prism-500".into()))
    }
}

// ------------------------------------------------------------------ Superfícies & Helpers de Cor

/// Fundo de linha ou cartão selecionado (SPEC §2: `INK_2`, com contorno `LINE_2`).
pub fn selected_card_tint(theme: &PrismTheme) -> Color32 {
    pal_of(theme).ink_2
}

/// Fundo para superfícies de mídia (palco e miniaturas).
pub fn media_well_fill(theme: &PrismTheme) -> Color32 {
    match theme.mode {
        ThemeMode::Dark => Color32::from_rgb(0x08, 0x08, 0x08),
        ThemeMode::Light => Color32::from_rgb(0x16, 0x17, 0x1B),
    }
}

/// Pinta um container do tema via `egui-prismglass::paint_glass_surface`.
pub fn paint_elevated_surface(
    painter: &Painter,
    rect: Rect,
    theme: &PrismTheme,
    elev: GlassElevation,
) {
    let tokens = theme.surface(elev);
    paint_glass_surface(painter, rect, &tokens);
}

/// Cor de hover para botões-ícone, chips e fundos sutis (`INK_2`).
pub fn hover_fill(theme: &PrismTheme) -> Color32 {
    pal_of(theme).ink_2
}

/// Cor de linha/divisor hairline do tema (`LINE`).
pub fn hairline_color(theme: &PrismTheme) -> Color32 {
    pal_of(theme).line
}

/// Divisor horizontal hairline de largura total.
pub fn hairline(ui: &mut Ui, theme: &PrismTheme) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, hairline_color(theme)),
    );
}

/// Divisor vertical hairline (para clusters de botões na barra superior).
pub fn vsep(ui: &mut Ui, theme: &PrismTheme, height: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(9.0, height), Sense::hover());
    ui.painter().vline(
        rect.center().x,
        rect.y_range(),
        Stroke::new(1.0, hairline_color(theme)),
    );
}

// ------------------------------------------------------------------ Logotipo Óptico

/// Marca do PrismCast (símbolo `mark` do redesign): triângulo em contorno `fg`, feixe entrando
/// pela esquerda e três traços saindo pela direita (vermelho, amarelo e azul). Sem azulejo.
pub fn paint_prism_logo(painter: &Painter, rect: Rect, theme: &PrismTheme) {
    let p = pal_of(theme);
    // O símbolo é desenhado numa grade de 24 unidades, centralizada no rect.
    let k = rect.width().min(rect.height()) / 24.0;
    let origin = rect.center() - vec2(12.0, 12.0) * k;
    let at = |x: f32, y: f32| origin + vec2(x, y) * k;
    let w = |units: f32| (units * k).max(1.0);

    let triangle = vec![at(12.0, 3.5), at(21.0, 19.5), at(3.0, 19.5)];
    painter.add(Shape::closed_line(triangle, Stroke::new(w(1.6), p.fg)));
    painter.line_segment([at(1.0, 14.2), at(8.2, 11.6)], Stroke::new(w(1.4), p.fg));
    painter.line_segment(
        [at(15.4, 10.6), at(23.0, 13.0)],
        Stroke::new(w(1.1), SPEC_RED),
    );
    painter.line_segment(
        [at(15.7, 11.2), at(23.0, 14.6)],
        Stroke::new(w(1.1), SPEC_YELLOW),
    );
    painter.line_segment(
        [at(16.0, 11.8), at(23.0, 16.2)],
        Stroke::new(w(1.1), SPEC_BLUE),
    );
}

// ------------------------------------------------------------------ Botões

/// Estilo visual dos botões do estúdio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    /// Preenchimento sólido na cor de destaque.
    Accent,
    /// Vermelho Tally de broadcast (Entrar ao vivo, Transição, Encerrar).
    Tally,
    /// Controle elevado neutro.
    Secondary,
    /// Sem fundo até o hover.
    Ghost,
    /// Ação destrutiva (contorno vermelho, preenche no hover).
    Danger,
}

/// Opções de um botão do estúdio.
#[derive(Debug, Clone, Copy)]
pub struct BtnOpts {
    pub style: Btn,
    pub icon: Option<Icon>,
    pub selected: bool,
    pub enabled: bool,
    pub height: f32,
    pub min_width: f32,
    pub pill: bool,
    pub font_size: f32,
}

impl BtnOpts {
    pub fn new(style: Btn) -> Self {
        Self {
            style,
            icon: None,
            selected: false,
            enabled: true,
            height: 30.0,
            min_width: 0.0,
            pill: false,
            font_size: 12.5,
        }
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }
    pub fn min_width(mut self, w: f32) -> Self {
        self.min_width = w;
        self
    }
    pub fn pill(mut self, pill: bool) -> Self {
        self.pill = pill;
        self
    }
    pub fn small(mut self) -> Self {
        self.height = 26.0;
        self.font_size = 12.0;
        self
    }
}

/// Resolve (preenchimento, borda, cor do texto) para um estilo/estado (SPEC §2).
///
/// Primário = fundo `fg`, texto preto (Accent e Tally). Secundário = borda `LINE_2`. Fantasma
/// sem borda. Perigo = vermelho 12% com borda 35%.
fn button_colors(
    theme: &PrismTheme,
    o: &BtnOpts,
    hovered: bool,
    pressed: bool,
) -> (Color32, Color32, Color32) {
    let p = pal_of(theme);
    match o.style {
        Btn::Accent | Btn::Tally => {
            let fill = if pressed {
                mix(p.fg, p.fg_2, 0.25)
            } else if hovered {
                mix(p.fg, p.fg_2, 0.12)
            } else {
                p.fg
            };
            (fill, Color32::TRANSPARENT, p.black)
        }
        Btn::Danger => {
            let fill = if hovered || pressed {
                with_alpha(SPEC_RED, if pressed { 80 } else { 56 })
            } else {
                with_alpha(SPEC_RED, 31)
            };
            (fill, with_alpha(SPEC_RED, 89), SPEC_RED)
        }
        Btn::Ghost => {
            let txt = if hovered || pressed { p.fg } else { p.fg_2 };
            (Color32::TRANSPARENT, Color32::TRANSPARENT, txt)
        }
        Btn::Secondary => {
            if o.selected {
                return (p.ink_3, p.line_2, p.fg);
            }
            let fill = if pressed {
                p.ink_3
            } else if hovered {
                p.ink_2
            } else {
                Color32::TRANSPARENT
            };
            (fill, p.line_2, p.fg)
        }
    }
}

/// Botão do estúdio com ícone vetorial opcional e estados hover/pressed/selected (SPEC §2).
/// Primários usam peso 600; os demais, 500.
pub fn button(ui: &mut Ui, label: &str, o: BtnOpts) -> Response {
    let theme = ui.ctx().prism_theme();
    let primary = matches!(o.style, Btn::Accent | Btn::Tally);
    let weight = if primary {
        FontWeight::Semibold
    } else {
        FontWeight::Medium
    };
    let font_id = font(ui, o.font_size, weight);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font_id, theme.palette.text_primary);
    let icon_sz = (o.height * 0.5).clamp(12.0, 16.0);
    let has_text = !label.is_empty();
    let pad_x = if has_text { 12.0 } else { 0.0 };
    let gap = if o.icon.is_some() && has_text {
        7.0
    } else {
        0.0
    };
    let content_w = galley.size().x + o.icon.map_or(0.0, |_| icon_sz) + gap;
    let w = if has_text {
        (content_w + pad_x * 2.0).max(o.min_width)
    } else {
        o.height.max(o.min_width)
    };
    let sense = if o.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(w, o.height), sense);
    if o.enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let hovered = o.enabled && response.hovered();
    let pressed = o.enabled && response.is_pointer_button_down_on();
    let (fill, border, txt) = button_colors(&theme, &o, hovered, pressed);
    let alpha = if o.enabled { 1.0 } else { 0.4 };
    let radius = if o.pill {
        o.height * 0.5
    } else {
        (theme.radius.md * theme.radius_scale.clamp(0.4, 1.6)).min(o.height * 0.5)
    };
    let cr = CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8);
    let painter = ui.painter();
    if fill.a() > 0 {
        painter.rect_filled(rect, cr, fill.gamma_multiply(alpha));
    }
    if border.a() > 0 {
        painter.rect_stroke(
            rect,
            cr,
            Stroke::new(1.0, border.gamma_multiply(alpha)),
            StrokeKind::Inside,
        );
    }
    let txt = txt.gamma_multiply(alpha);
    let dy = if pressed { 0.5 } else { 0.0 };
    let start_x = if has_text {
        rect.center().x - content_w * 0.5
    } else {
        rect.center().x - icon_sz * 0.5
    };
    if let Some(icon) = o.icon {
        let ir = Rect::from_min_size(
            pos2(start_x, rect.center().y - icon_sz * 0.5 + dy),
            Vec2::splat(icon_sz),
        );
        paint_icon(painter, ir, icon, txt);
    }
    if has_text {
        let tx = start_x + o.icon.map_or(0.0, |_| icon_sz + gap);
        painter.galley_with_override_text_color(
            pos2(tx, rect.center().y - galley.size().y * 0.5 + dy),
            galley,
            txt,
        );
    }
    response
}

/// Botão quadrado só com ícone (ações de linha: olho, cadeado, lixeira, setas…).
pub fn icon_button(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    icon_button_ex(ui, icon, tooltip, false, 24.0)
}

/// Botão de ícone com estado ativo e tamanho customizado. Inativo `FG_3`, hover e ativo `FG`.
pub fn icon_button_ex(ui: &mut Ui, icon: Icon, tooltip: &str, active: bool, size: f32) -> Response {
    let theme = ui.ctx().prism_theme();
    let p = pal_of(&theme);
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let t = animate_hover(ui.ctx(), resp.id, resp.hovered());
        let cr = CornerRadius::same((theme.radius.md * theme.radius_scale).clamp(4.0, 10.0) as u8);
        if active {
            ui.painter().rect_filled(rect, cr, p.ink_3);
        } else if t > 0.01 {
            ui.painter()
                .rect_filled(rect, cr, p.ink_2.gamma_multiply(t.clamp(0.0, 1.0)));
        }
        let col = if active { p.fg } else { mix(p.fg_3, p.fg, t) };
        let inner = (size * 0.56).round();
        paint_icon(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(inner)),
            icon,
            col,
        );
    }
    if tooltip.is_empty() {
        resp
    } else {
        resp.on_hover_text(tooltip)
    }
}

/// Botão primário Tally (compatibilidade com chamadas existentes).
pub fn tally_button(ui: &mut Ui, label: &str) -> Response {
    button(ui, label, BtnOpts::new(Btn::Tally))
}

/// Botão Tally configurável.
pub fn tally_button_ex(ui: &mut Ui, label: &str, pill: bool, enabled: bool) -> Response {
    button(
        ui,
        label,
        BtnOpts::new(Btn::Tally).pill(pill).enabled(enabled),
    )
}

/// Botão Tally compacto para cabeçalhos densos.
pub fn tally_button_compact(ui: &mut Ui, label: &str) -> Response {
    button(ui, label, BtnOpts::new(Btn::Tally).small())
}

/// Botão de alternância compacto (estado selecionado em destaque).
pub fn glass_toggle_button(ui: &mut Ui, label: &str, active: bool) -> Response {
    button(
        ui,
        label,
        BtnOpts::new(Btn::Secondary).selected(active).small(),
    )
}

// ------------------------------------------------------------------ Linhas de lista & chips

/// Linha de lista clicável de largura total (cenas, fontes, canais). Altura típica 32, raio 8.
///
/// Hover `INK_1`; selecionada/ativa `INK_3`. Sem marcador colorido à esquerda: o parâmetro
/// `_marker` é mantido só por compatibilidade com as chamadas existentes e é ignorado.
/// Widgets adicionados dentro de `add_contents` ficam por cima e mantêm a própria interação.
pub fn list_row(
    ui: &mut Ui,
    selected: bool,
    height: f32,
    _marker: Option<Color32>,
    add_contents: impl FnOnce(&mut Ui),
) -> Response {
    let theme = ui.ctx().prism_theme();
    let p = pal_of(&theme);
    // click_and_drag: as linhas também servem de alça para arrastar e reordenar.
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    if ui.is_rect_visible(rect) {
        let cr = CornerRadius::same(8);
        if selected {
            ui.painter().rect_filled(rect, cr, p.ink_3);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, cr, p.ink_1);
        }
    }
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(10.0, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    add_contents(&mut child);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Arrasto em andamento numa lista reordenável (`list` identifica a lista).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReorderDrag {
    pub list: &'static str,
    pub from: usize,
}

/// Coleta as linhas de uma lista reordenável durante o desenho.
#[derive(Debug, Default)]
pub struct ReorderList {
    rects: Vec<Rect>,
    started: Option<usize>,
}

impl ReorderList {
    /// Registra a linha `idx` (chame para cada `list_row`, na ordem exibida).
    pub fn track(&mut self, idx: usize, resp: &Response) {
        self.rects.push(resp.rect);
        if resp.drag_started_by(egui::PointerButton::Primary) {
            self.started = Some(idx);
        }
    }

    /// Desenha a linha de inserção e, ao soltar, devolve `(de, para)` já ajustado.
    pub fn finish(
        self,
        ui: &Ui,
        drag: &mut Option<ReorderDrag>,
        list: &'static str,
    ) -> Option<(usize, usize)> {
        if let Some(from) = self.started {
            *drag = Some(ReorderDrag { list, from });
        }
        let active = (*drag).filter(|d| d.list == list)?;
        let theme = ui.ctx().prism_theme();
        let pointer_y = ui.input(|i| i.pointer.interact_pos().map(|p| p.y));
        let released = ui.input(|i| i.pointer.primary_released() || !i.pointer.primary_down());
        let target = pointer_y.map(|y| self.rects.iter().filter(|r| r.center().y < y).count());
        if let (Some(t), Some(first)) = (target, self.rects.first()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if t != active.from && t != active.from + 1 {
                let y = if t == 0 {
                    first.top() - 1.0
                } else {
                    self.rects[t - 1].bottom() + 1.0
                };
                let x = first.x_range();
                let p = ui.painter();
                p.hline(x, y, Stroke::new(2.0, theme.palette.accent));
                p.circle_filled(pos2(first.left() + 2.0, y), 3.5, theme.palette.accent);
            }
        }
        if !released {
            return None;
        }
        *drag = None;
        let t = target?;
        let from = active.from;
        if t == from || t == from + 1 || from >= self.rects.len() {
            return None;
        }
        Some((from, if t > from { t - 1 } else { t }))
    }
}

/// Move o elemento `from` para a posição `to` (índices após a remoção).
pub fn move_item<T>(v: &mut Vec<T>, from: usize, to: usize) {
    if from < v.len() {
        let item = v.remove(from);
        let to = to.min(v.len());
        v.insert(to, item);
    }
}

/// Pílula de 24 px com contorno `LINE_2`. O texto usa `color` (neutro `FG_2` ou um sinal).
pub fn chip(ui: &mut Ui, label: &str, color: Color32) -> Response {
    let theme = ui.ctx().prism_theme();
    let f = font(ui, 11.5, FontWeight::Medium);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), f, color);
    let size = vec2(galley.size().x + 20.0, 24.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = pal_of(&theme);
        let painter = ui.painter();
        painter.rect_stroke(
            rect,
            CornerRadius::same(12),
            Stroke::new(1.0, p.line_2),
            StrokeKind::Inside,
        );
        painter.galley(rect.center() - galley.size() * 0.5, galley, color);
    }
    resp
}

/// Ponto de status de 6 px. Com `pulse`, um anel expande e some (ciclo de ~1,8 s).
pub fn status_dot(ui: &mut Ui, color: Color32, pulse: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    let c = rect.center();
    if pulse {
        let t = animate_pulse(ui.ctx(), 0.55);
        ui.painter().circle_stroke(
            c,
            3.0 + 3.5 * t,
            Stroke::new(1.0, with_alpha(color, (150.0 * (1.0 - t)) as u8)),
        );
    }
    ui.painter().circle_filled(c, 3.0, color);
}

/// Ícone avulso alinhado ao texto.
pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint_icon(ui.painter(), rect, icon, color);
    resp
}

/// Tecla de atalho (`Ctrl`, `Z`, `Del`): mono 10.5, fundo `INK_1`, contorno `LINE_2`, base de 2 px.
pub fn kbd(ui: &mut Ui, key: &str) {
    let theme = ui.ctx().prism_theme();
    let p = pal_of(&theme);
    let f = num_font(ui, 10.5, FontWeight::Medium);
    let galley = ui.painter().layout_no_wrap(key.to_owned(), f, p.fg_2);
    let (rect, _) = ui.allocate_exact_size(
        vec2((galley.size().x + 10.0).max(18.0), 18.0),
        Sense::hover(),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, 5.0, p.ink_1);
    painter.rect_stroke(rect, 5.0, Stroke::new(1.0, p.line_2), StrokeKind::Inside);
    let base = Rect::from_min_max(
        pos2(rect.left() + 2.0, rect.bottom() - 3.0),
        pos2(rect.right() - 2.0, rect.bottom() - 1.0),
    );
    painter.rect_filled(base, 1.0, p.line_2);
    painter.galley(rect.center() - galley.size() * 0.5, galley, p.fg_2);
}

/// Estado vazio centralizado: ícone em círculo, título e descrição.
pub fn empty_state(ui: &mut Ui, ic: Icon, title: &str, body: &str) {
    let theme = ui.ctx().prism_theme();
    ui.vertical_centered(|ui| {
        ui.add_space(10.0);
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(38.0), Sense::hover());
        ui.painter()
            .circle_filled(rect.center(), 19.0, hover_fill(&theme).gamma_multiply(2.2));
        paint_icon(
            ui.painter(),
            Rect::from_center_size(rect.center(), Vec2::splat(18.0)),
            ic,
            theme.palette.text_muted,
        );
        ui.add_space(8.0);
        ui.label(text(
            ui,
            title,
            13.0,
            FontWeight::Semibold,
            theme.palette.text_primary,
        ));
        ui.add_space(2.0);
        ui.label(text(
            ui,
            body,
            11.5,
            FontWeight::Regular,
            theme.palette.text_muted,
        ));
        ui.add_space(8.0);
    });
}

// ------------------------------------------------------------------ Ritmo de espaçamento

/// Escala de espaçamento em px lógicos (múltiplos de 4). Use estas constantes em vez de números
/// soltos para manter o ritmo vertical/horizontal consistente entre painéis.
/// Espaço mínimo: respiro entre ícones de ação, entre linhas coladas.
pub const SP_1: f32 = 4.0;
/// Espaço pequeno: título → contador, ícone → rótulo, intervalo entre itens de lista.
#[allow(dead_code)]
pub const SP_2: f32 = 8.0;
/// Espaço médio: padding interno de linhas e cartões compactos.
#[allow(dead_code)]
pub const SP_3: f32 = 12.0;
/// Espaço padrão entre grupos de controles.
#[allow(dead_code)]
pub const SP_4: f32 = 16.0;
/// Espaço grande: separação entre seções de um painel.
#[allow(dead_code)]
pub const SP_6: f32 = 24.0;
/// Padding interno padrão de um dock (borda do painel → conteúdo).
#[allow(dead_code)]
pub const DOCK_PADDING: f32 = 10.0;

/// Altura fixa do cabeçalho de dock (título + ações), independente do conteúdo.
pub const DOCK_HEADER_H: f32 = 32.0;
/// Lado mínimo do alvo de clique das ações do cabeçalho de dock.
pub const DOCK_ACTION_MIN: f32 = 24.0;
/// Margem entre o título do dock e a contagem.
const DOCK_COUNT_GAP: f32 = 6.0;

/// Cabeçalho de dock: título em caixa normal (`FG_3`, 11.5/500), contagem opcional em mono
/// `FG_4`, ações alinhadas à direita.
///
/// Altura fixa de [`DOCK_HEADER_H`]. As ações têm prioridade de espaço (alvos de ≥ 24 px,
/// espaçamento [`SP_1`]); o título encolhe com reticências quando a largura não basta.
pub fn dock_header(
    ui: &mut Ui,
    title: &str,
    count: Option<usize>,
    theme: &PrismTheme,
    actions: impl FnOnce(&mut Ui),
) {
    let p = pal_of(theme);
    let full_w = ui.available_width();
    ui.allocate_ui_with_layout(
        vec2(full_w, DOCK_HEADER_H),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.set_height(DOCK_HEADER_H);
            ui.spacing_mut().item_spacing.x = SP_1;
            ui.spacing_mut().interact_size.y = DOCK_ACTION_MIN;
            // 1) Ações primeiro (da direita para a esquerda): ficam com a largura de que precisam.
            actions(ui);

            // 2) O título ocupa o que sobrou, com um respiro das ações.
            let rem = (ui.available_width() - SP_1 * 2.0).max(0.0);
            if rem <= 0.0 {
                return;
            }
            let count_galley = count.map(|c| {
                ui.painter().layout_no_wrap(
                    c.to_string(),
                    num_font(ui, 11.0, FontWeight::Regular),
                    p.fg_4,
                )
            });
            let gap = if count_galley.is_some() {
                DOCK_COUNT_GAP
            } else {
                0.0
            };
            let count_w = count_galley.as_ref().map_or(0.0, |g| g.size().x + gap);
            let title_max = (rem - count_w).max(0.0);

            let mut job = eyebrow_job(ui, title, p.fg_3);
            job.wrap = egui::text::TextWrapping {
                max_width: title_max,
                max_rows: 1,
                break_anywhere: true,
                overflow_character: Some('…'),
            };
            let galley = ui.painter().layout_job(job);

            let (rect, resp) = ui.allocate_exact_size(vec2(rem, DOCK_HEADER_H), Sense::hover());
            let cy = rect.center().y;
            ui.painter().galley(
                pos2(rect.left(), cy - galley.size().y * 0.5),
                galley.clone(),
                p.fg_3,
            );
            if galley.elided {
                resp.on_hover_text(title);
            }
            if let Some(cg) = count_galley {
                ui.painter().galley(
                    pos2(rect.left() + galley.size().x + gap, cy - cg.size().y * 0.5),
                    cg,
                    p.fg_4,
                );
            }
        },
    );
    ui.add_space(SP_1);
}

// ------------------------------------------------------------------ Componentes Broadcast

/// Pílula de estado (`AO VIVO 01:23:45`, `GRAVANDO`, `FORA DO AR`): 28 px, pílula, fundo `INK_1`,
/// contorno `LINE_2`. O ponto vermelho pulsa quando no ar ou gravando.
pub fn paint_tally_pill(ui: &mut Ui, live: bool, recording: bool, elapsed_sec: Option<u64>) {
    let theme = ui.ctx().prism_theme();
    let p = pal_of(&theme);
    let label = if live && recording {
        tr("AO VIVO · REC")
    } else if live {
        tr("AO VIVO")
    } else if recording {
        tr("GRAVANDO")
    } else {
        tr("FORA DO AR")
    };
    let on_air = live || recording;
    let timer = elapsed_sec.filter(|_| on_air).map(format_hms);

    let label_font = font(ui, 11.0, FontWeight::Semibold);
    let timer_font = num_font(ui, 11.0, FontWeight::Medium);
    let txt = if on_air { p.fg } else { p.fg_3 };
    let lg = ui
        .painter()
        .layout_no_wrap(label.to_owned(), label_font, txt);
    let tg = timer
        .as_ref()
        .map(|t| ui.painter().layout_no_wrap(t.clone(), timer_font, p.fg_2));
    let w = 30.0 + lg.size().x + tg.as_ref().map_or(0.0, |g| g.size().x + 10.0) + 12.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w.max(96.0), 28.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let pulse = if on_air {
        animate_pulse(ui.ctx(), 0.55)
    } else {
        0.0
    };
    let painter = ui.painter();
    let cr = CornerRadius::same(14);
    painter.rect_filled(rect, cr, p.ink_1);
    painter.rect_stroke(rect, cr, Stroke::new(1.0, p.line_2), StrokeKind::Inside);
    let dc = pos2(rect.left() + 14.0, rect.center().y);
    let dot = if on_air { SPEC_RED } else { p.fg_4 };
    if on_air {
        painter.circle_stroke(
            dc,
            4.0 + 5.0 * pulse,
            Stroke::new(1.0, with_alpha(SPEC_RED, (160.0 * (1.0 - pulse)) as u8)),
        );
    }
    painter.circle_filled(dc, 4.0, dot);
    let x = rect.left() + 25.0;
    let lw = lg.size().x;
    painter.galley(pos2(x, rect.center().y - lg.size().y * 0.5), lg, txt);
    if let Some(g) = tg {
        let tx = x + lw + 10.0;
        painter.vline(
            tx - 5.0,
            (rect.top() + 8.0)..=(rect.bottom() - 8.0),
            Stroke::new(1.0, p.line_2),
        );
        painter.galley(pos2(tx, rect.center().y - g.size().y * 0.5), g, p.fg_2);
    }
}

/// Formata segundos como `HH:MM:SS` (ou `MM:SS` abaixo de 1 h).
pub fn format_hms(total: u64) -> String {
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Converte dBFS (−60..0) em fração 0..1 para medidores.
pub fn db_to_frac(db: f32) -> f32 {
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// Medidor VU broadcast segmentado (verde → âmbar → vermelho) com marcas de −18 e −6 dBFS.
pub fn paint_vu_meter(ui: &mut Ui, peak_db: f32, muted: bool, width: f32) {
    paint_vu_meter_ex(ui, peak_db, None, muted, width, 6.0);
}

/// Medidor horizontal segmentado com gradiente por nível (SPEC §1.2) sobre trilho `INK_2`.
/// Pico retido = traço branco de 2 px. Canal mudo: `INK_4`. Medidores espectrais desligados:
/// `FG_3`. Marcas de −18 e −6 dBFS ficam discretas.
pub fn paint_vu_meter_ex(
    ui: &mut Ui,
    peak_db: f32,
    hold_db: Option<f32>,
    muted: bool,
    width: f32,
    height: f32,
) {
    let theme = ui.ctx().prism_theme();
    let p = pal_of(&theme);
    let spectral = spectral_meters_on(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(width.max(48.0), height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 3.0, p.ink_2);
    let norm = db_to_frac(peak_db);
    let segments = 40usize;
    let gap = 1.0;
    let seg_w = (rect.width() - gap * (segments as f32 - 1.0)) / segments as f32;
    let lit = (norm * segments as f32).round() as usize;
    for i in 0..lit.min(segments) {
        let x = rect.left() + i as f32 * (seg_w + gap);
        let r = Rect::from_min_size(pos2(x, rect.top()), vec2(seg_w.max(1.0), rect.height()));
        let frac = i as f32 / segments as f32;
        let base = if muted {
            p.ink_4
        } else if !spectral {
            p.fg_3
        } else {
            meter_color(frac)
        };
        painter.rect_filled(r, 1.0, base);
    }
    // Pico retido: traço branco de 2 px.
    if let Some(h) = hold_db.filter(|h| *h > -59.0 && !muted) {
        let x = rect.left() + rect.width() * db_to_frac(h);
        painter.rect_filled(
            Rect::from_min_size(pos2(x - 1.0, rect.top()), vec2(2.0, rect.height())),
            1.0,
            p.fg,
        );
    }
    // Marcas de referência −18 dBFS (nível de diálogo) e −6 dBFS (headroom).
    for db in [-18.0, -6.0] {
        let x = rect.left() + rect.width() * db_to_frac(db);
        painter.vline(
            x,
            (rect.top() - 2.0)..=(rect.bottom() + 2.0),
            Stroke::new(1.0, with_alpha(p.fg_3, 90)),
        );
    }
}

/// Estado de pico retido de um medidor (segura 1,5 s e depois cai 20 dB/s) e da barra
/// com a ballística de `Ajustes → Áudio` (ver [`update_meter`]).
#[derive(Debug, Clone, Copy)]
pub struct PeakHold {
    pub db: f32,
    pub at: std::time::Instant,
    /// Nível atual da barra, que cai à taxa do medidor (`MeterDecay`).
    pub bar_db: f32,
    pub bar_at: std::time::Instant,
}

/// Barra e marca retida de um medidor: a barra sobe com o pico e cai à taxa `decay_db_per_s`
/// (ballística do OBS); a marca segura o pico por 1,5 s (ver [`update_peak_hold`]).
/// Devolve `(barra, marca)` em dBFS.
pub fn update_meter(
    holds: &mut std::collections::HashMap<String, PeakHold>,
    id: &str,
    current_db: f32,
    decay_db_per_s: f32,
) -> (f32, f32) {
    let hold = update_peak_hold(holds, id, current_db);
    let Some(entry) = holds.get_mut(id) else {
        return (current_db, hold);
    };
    let now = std::time::Instant::now();
    // Limita o passo: um repintura atrasada não deve derrubar a barra de uma vez.
    let dt = now.duration_since(entry.bar_at).as_secs_f32().min(0.25);
    entry.bar_db = (entry.bar_db - decay_db_per_s * dt)
        .max(current_db)
        .max(-60.0);
    entry.bar_at = now;
    (entry.bar_db, hold)
}

/// Atualiza o pico retido de `id` com a leitura atual e devolve o valor a desenhar.
pub fn update_peak_hold(
    holds: &mut std::collections::HashMap<String, PeakHold>,
    id: &str,
    current_db: f32,
) -> f32 {
    let now = std::time::Instant::now();
    let entry = holds.entry(id.to_owned()).or_insert(PeakHold {
        db: current_db,
        at: now,
        bar_db: current_db,
        bar_at: now,
    });
    let held_for = now.duration_since(entry.at).as_secs_f32();
    let decayed = if held_for > 1.5 {
        entry.db - (held_for - 1.5) * 20.0
    } else {
        entry.db
    };
    if current_db >= decayed {
        entry.db = current_db;
        entry.at = now;
        current_db
    } else {
        decayed.max(-60.0)
    }
}

/// Formata LUFS com um decimal (ou "—" sem leitura).
pub fn format_lufs(v: Option<f32>) -> String {
    match v {
        Some(x) if x > -69.5 => format!("{x:.1}"),
        _ => "—".to_string(),
    }
}

/// Item de telemetria da barra de status: rótulo discreto + valor tabular.
pub fn stat(ui: &mut Ui, label: &str, value: &str, value_color: Color32) {
    let theme = ui.ctx().prism_theme();
    ui.label(text(
        ui,
        label,
        11.0,
        FontWeight::Regular,
        theme.palette.text_muted,
    ));
    ui.label(num_text(ui, value, 11.0, FontWeight::Medium, value_color));
}

/// Pinta o rótulo flutuante de um viewport (`PROGRAMA`, `PRÉVIA`, `9:16`).
pub fn paint_viewport_tag(
    painter: &Painter,
    ui: &Ui,
    anchor: Pos2,
    label: &str,
    accent: Color32,
) -> Rect {
    let f = font(ui, 10.0, FontWeight::Semibold);
    let galley = painter.layout_no_wrap(label.to_owned(), f, Color32::WHITE);
    let rect = Rect::from_min_size(anchor, vec2(galley.size().x + 24.0, 20.0));
    painter.rect_filled(rect, 10.0, Color32::from_black_alpha(150));
    painter.rect_stroke(
        rect,
        10.0,
        Stroke::new(1.0, Color32::from_white_alpha(22)),
        StrokeKind::Inside,
    );
    painter.circle_filled(pos2(rect.left() + 10.0, rect.center().y), 3.0, accent);
    painter.galley(
        pos2(rect.left() + 17.0, rect.center().y - galley.size().y * 0.5),
        galley,
        Color32::WHITE,
    );
    rect
}

/// Preenche `rect` com a pré-visualização de um tema (usado nos cartões de Aparência).
pub fn paint_theme_preview(painter: &Painter, rect: Rect, theme: &PrismTheme) {
    painter.rect_filled(rect, 8.0, theme.palette.canvas);
    let clip = painter.with_clip_rect(rect);
    paint_prism_backdrop(&clip, rect, theme, 0.0, 0.7);
    let n = theme.neutrals;
    let side = Rect::from_min_size(
        rect.min + vec2(5.0, 5.0),
        vec2(rect.width() * 0.22, rect.height() - 10.0),
    );
    paint_glass_surface(
        &clip,
        side,
        &theme.sidebar_surface().with_corner_radius(5.0),
    );
    let main = Rect::from_min_max(
        pos2(side.right() + 5.0, rect.top() + 5.0),
        rect.max - vec2(5.0, 5.0),
    );
    paint_glass_surface(&clip, main, &theme.panel_surface().with_corner_radius(5.0));
    let bar = Rect::from_min_size(main.min + vec2(7.0, 7.0), vec2(main.width() * 0.45, 5.0));
    clip.rect_filled(bar, 2.0, theme.palette.text_primary.gamma_multiply(0.7));
    let bar2 = Rect::from_min_size(
        bar.left_bottom() + vec2(0.0, 5.0),
        vec2(main.width() * 0.3, 4.0),
    );
    clip.rect_filled(bar2, 2.0, theme.palette.text_muted.gamma_multiply(0.7));
    let btn = Rect::from_min_size(
        pos2(main.right() - 30.0, main.bottom() - 16.0),
        vec2(23.0, 9.0),
    );
    clip.rect_filled(btn, 4.5, theme.palette.accent);
    let card = Rect::from_min_size(
        pos2(main.left() + 7.0, bar2.bottom() + 7.0),
        vec2(
            main.width() * 0.5,
            (main.bottom() - bar2.bottom() - 14.0).max(6.0),
        ),
    );
    let fill = if theme.surface_style.is_prism() {
        n.raised
    } else {
        theme.surface_subtle.tint
    };
    clip.rect_filled(card, 4.0, fill);
    for i in 0..3 {
        let y = side.top() + 10.0 + i as f32 * 9.0;
        let r = Rect::from_min_size(pos2(side.left() + 5.0, y), vec2(side.width() - 10.0, 4.0));
        clip.rect_filled(
            r,
            2.0,
            theme
                .palette
                .text_muted
                .gamma_multiply(if i == 0 { 0.9 } else { 0.45 }),
        );
    }
}

// ------------------------------------------------------------------ Popups, menus, combos e modais
//
// Toda camada flutuante usa uma única superfície sólida (`floating_tokens`): tinta do tema a 100%,
// hairline e sombra longa. Nenhuma passa pelo desfoque de GPU, que só conhece o fundo sintético da
// biblioteca e deixava o palco ao vivo aparecer nítido atrás do texto. O estilo global de
// `apply_prismcast_style` cobre o que usa o frame padrão do egui (submenus, tooltips).

/// Tipo de superfície flutuante.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassKind {
    /// Popovers, combos e paleta sobre conteúdo vivo (raio 16, fade de entrada).
    Popup,
    /// Menus e menus de contexto (raio 12, fade de entrada).
    Menu,
    /// Janelas modais (raio 16, sem fade: o scrim já anima).
    Modal,
}

/// Raio das camadas flutuantes (SPEC §1.4): popups, modais e toasts.
pub const GLASS_RADIUS: f32 = 16.0;
/// Raio dos menus e menus de contexto (SPEC §3.6).
pub const MENU_RADIUS: f32 = 12.0;

fn corner_u8(radius: f32) -> CornerRadius {
    CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8)
}

/// Superfície sólida das camadas flutuantes, em qualquer tema. A preferência de opacidade do vidro
/// vale só para o conteúdo: aqui a tinta é composta sobre o fundo do tema até ficar opaca.
pub fn floating_tokens(theme: &PrismTheme, radius: f32) -> GlassSurfaceTokens {
    let base = theme.palette.canvas.to_opaque();
    let mut t = theme
        .surface(GlassElevation::Floating)
        .with_corner_radius(radius);
    t.tint = base.blend(t.tint);
    t.gradient_top = t.tint;
    t.gradient_bottom = t.tint;
    t.blur_radius = 0.0;
    t
}

fn glass_tokens(theme: &PrismTheme, kind: GlassKind) -> GlassSurfaceTokens {
    match kind {
        GlassKind::Popup | GlassKind::Modal => floating_tokens(theme, GLASS_RADIUS),
        GlassKind::Menu => floating_tokens(theme, MENU_RADIUS),
    }
}

/// Progresso 0..1 (ease-out) de um popup que acabou de abrir. O `animate_bool` do egui não anima
/// na primeira aparição, então o início é marcado aqui: se o `id` não foi visto no quadro
/// anterior, a animação recomeça. Pede repaint enquanto anima.
fn glass_open_progress(ctx: &Context, id: egui::Id, secs: f32) -> f32 {
    if crate::native_ui::motion::reduce_motion(ctx) {
        return 1.0;
    }
    let now = ctx.input(|i| i.time);
    let frame = ctx.cumulative_frame_nr();
    let (start, last) = ctx
        .data(|d| d.get_temp::<(f64, u64)>(id))
        .unwrap_or((now, frame));
    let start = if frame > last + 1 { now } else { start };
    ctx.data_mut(|d| d.insert_temp(id, (start, frame)));
    let t = ((now - start) as f32 / secs.max(0.01)).clamp(0.0, 1.0);
    if t < 1.0 {
        ctx.request_repaint();
    }
    crate::native_ui::motion::ease_out_cubic(t)
}

/// Shapes da superfície flutuante em `rect`. Pinte em um slot reservado com
/// `ui.painter().add(Shape::Noop)` antes do conteúdo.
pub fn floating_shapes(ui: &Ui, rect: Rect, tokens: &GlassSurfaceTokens) -> Vec<Shape> {
    egui_prismglass::glass_surface_shapes_with_ctx(ui.ctx(), rect, tokens)
}

/// Desenha `add` dentro de uma moldura de vidro flutuante (fundo pintado atrás do conteúdo).
/// Popups e menus abrem com escala 98→100% e opacidade (SPEC §3.6): a camada inteira é escalada
/// em torno do centro do quadro, e o movimento some com "Reduzir movimento".
pub fn glass_frame_show<R>(
    ui: &mut Ui,
    kind: GlassKind,
    margin: egui::Margin,
    add: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    let theme = ui.ctx().prism_theme();
    let tokens = glass_tokens(&theme, kind);
    let fade = match kind {
        GlassKind::Popup | GlassKind::Menu => glass_open_progress(
            ui.ctx(),
            ui.scope_id().with("prismcast_glass_fade"),
            crate::native_ui::motion::POPUP_FADE_SECS,
        ),
        GlassKind::Modal => 1.0,
    };
    if fade < 1.0 {
        ui.set_opacity(fade);
    }
    let layer = ui.layer_id();
    let bg = ui.painter().add(Shape::Noop);
    let inner = egui::Frame::NONE.inner_margin(margin).show(ui, add);
    let rect = inner.response.rect;
    let shapes = floating_shapes(ui, rect, &tokens);
    ui.painter().set(bg, Shape::Vec(shapes));
    if kind != GlassKind::Modal {
        // Escala em torno do centro: p' = s·p + c·(1 − s). A transformação vale para a camada
        // inteira no momento de pintar, então pode ser definida depois de desenhar o conteúdo.
        let s = 0.98 + 0.02 * fade;
        let c = rect.center().to_vec2();
        let t = egui::emath::TSTransform::new(c * (1.0 - s), s);
        ui.ctx().set_transform_layer(layer, t);
    }
    inner
}

/// Estilo dos itens dentro de um menu de vidro: padding 8×6 e espaçamento; os estados de hover
/// usam `ink_3` (ver `menu_item`), então aqui só zera o contorno padrão do egui.
fn glass_menu_item_style(ui: &mut Ui) {
    let spacing = ui.spacing_mut();
    spacing.button_padding = vec2(8.0, 6.0);
    spacing.item_spacing = vec2(8.0, 2.0);
    let w = &mut ui.visuals_mut().widgets;
    for state in [&mut w.hovered, &mut w.active, &mut w.open] {
        state.bg_stroke = Stroke::NONE;
    }
}

/// Conteúdo de um popup de vidro: estilo dos itens + moldura de vidro do tipo `kind`.
fn glass_popup_body<R>(ui: &mut Ui, kind: GlassKind, add: impl FnOnce(&mut Ui) -> R) -> R {
    glass_menu_item_style(ui);
    let margin = ui.style().spacing.menu_margin;
    glass_frame_show(ui, kind, margin, add).inner
}

/// Mostra um `egui::Popup` já configurado (âncora, alinhamento, `close_behavior`…) em vidro.
pub fn glass_popup_show<R>(
    popup: egui::Popup<'_>,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<egui::InnerResponse<R>> {
    popup
        .frame(egui::Frame::NONE)
        .show(|ui| glass_popup_body(ui, GlassKind::Popup, add))
}

/// Mostra um menu (raio 12) de `egui::Popup` já configurado, em vidro.
pub fn glass_menu_popup_show<R>(
    popup: egui::Popup<'_>,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<egui::InnerResponse<R>> {
    popup
        .frame(egui::Frame::NONE)
        .show(|ui| glass_popup_body(ui, GlassKind::Menu, add))
}

/// Equivalente em vidro de `egui::Popup::menu(&anchor).show(..)`: abre ao clicar em `anchor`.
pub fn show_glass_popup<R>(
    anchor: &Response,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<egui::InnerResponse<R>> {
    glass_menu_popup_show(egui::Popup::menu(anchor), add)
}

/// Equivalente em vidro de `Response::context_menu`: abre no clique secundário (raio 12).
pub fn glass_context_menu<R>(
    anchor: &Response,
    add: impl FnOnce(&mut Ui) -> R,
) -> Option<egui::InnerResponse<R>> {
    glass_menu_popup_show(egui::Popup::context_menu(anchor), add)
}

/// Equivalente em vidro de `ui.menu_button(label, ..)`, com ícone opcional no gatilho. Dentro de
/// outro menu vira submenu do egui (cujo frame fica com o estilo global translúcido).
pub fn glass_menu_button<R>(
    ui: &mut Ui,
    label: &str,
    icon: Option<Icon>,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    use egui::containers::menu::{is_in_menu, MenuConfig};
    if is_in_menu(ui) {
        return ui.menu_button(label, add_contents);
    }
    let response = match icon {
        Some(ic) => button(ui, label, BtnOpts::new(Btn::Ghost).icon(ic)),
        None => ui.add(egui::Button::new(label)),
    };
    let found = MenuConfig::find(ui);
    let config = MenuConfig::new()
        .close_behavior(found.close_behavior)
        .style(found.style.clone())
        .submenu_gap(found.submenu_gap);
    let popup = egui::Popup::menu(&response)
        .close_behavior(config.close_behavior)
        .style(config.style.clone())
        .info(
            egui::UiStackInfo::new(egui::UiKind::Menu)
                .with_tag_value(MenuConfig::MENU_CONFIG_TAG, config),
        );
    let inner = glass_menu_popup_show(popup, add_contents).map(|r| r.inner);
    egui::InnerResponse::new(inner, response)
}

// ------------------------------------------------------------------ Itens de menu

/// Item de menu/popup: ícone, rótulo, atalho alinhado à direita e indicador (check ou interruptor).
#[derive(Debug, Clone, Copy)]
pub struct MenuItem<'a> {
    label: &'a str,
    icon: Option<Icon>,
    shortcut: Option<&'a str>,
    check: Option<bool>,
    switch: Option<bool>,
    enabled: bool,
    danger: bool,
}

impl<'a> MenuItem<'a> {
    pub fn new(label: &'a str) -> Self {
        Self {
            label,
            icon: None,
            shortcut: None,
            check: None,
            switch: None,
            enabled: true,
            danger: false,
        }
    }
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }
    /// Atalho de teclado mostrado à direita (`"Ctrl Z"`).
    pub fn shortcut(mut self, shortcut: &'a str) -> Self {
        self.shortcut = Some(shortcut);
        self
    }
    /// Marca de seleção (check vetorial) à direita quando `on`; reserva o espaço quando desligado.
    pub fn check(mut self, on: bool) -> Self {
        self.check = Some(on);
        self
    }
    /// Interruptor ligado/desligado à direita.
    pub fn switch(mut self, on: bool) -> Self {
        self.switch = Some(on);
        self
    }
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
    /// Ação destrutiva (texto vermelho).
    pub fn danger(mut self) -> Self {
        self.danger = true;
        self
    }
}

/// Altura de um item de menu (SPEC §3.6).
pub const MENU_ITEM_H: f32 = 30.0;

/// Desenha um item de menu: altura 30, raio 7, ícone 14, atalho em mono `fg_4` à direita. Hover e
/// foco usam `ink_3`; o item destrutivo fica em `SPEC_RED`. Devolve a `Response` (`.clicked()`).
pub fn menu_item(ui: &mut Ui, item: MenuItem<'_>) -> Response {
    let p = pal(ui);
    let enabled = item.enabled && ui.is_enabled();
    let label_f = font(ui, 13.0, FontWeight::Regular);
    let label_g = ui
        .painter()
        .layout_no_wrap(item.label.to_owned(), label_f, p.fg);
    let shortcut_g = item.shortcut.map(|s| {
        ui.painter().layout_no_wrap(
            s.to_owned(),
            num_font(ui, 11.0, FontWeight::Regular),
            p.fg_4,
        )
    });
    let pad = vec2(10.0, 0.0);
    let icon_sz = 14.0;
    let gap = 10.0;
    let switch_size = vec2(26.0, 14.0);
    let trailing_w = match (item.switch, item.check) {
        (Some(_), _) => switch_size.x,
        (None, Some(_)) => icon_sz,
        _ => 0.0,
    };
    let mut w = pad.x * 2.0 + label_g.size().x;
    if item.icon.is_some() {
        w += icon_sz + gap;
    }
    if let Some(g) = &shortcut_g {
        w += 24.0 + g.size().x;
    }
    if trailing_w > 0.0 {
        w += gap + trailing_w;
    }
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(w.max(120.0), MENU_ITEM_H), sense);
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, item.label.to_owned())
    });
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let focused = enabled && resp.has_focus() && !resp.hovered();
    let lit = enabled && (resp.hovered() || resp.is_pointer_button_down_on() || focused);
    let radius = CornerRadius::same(7);
    let alpha_mul = if enabled { 1.0 } else { 0.4 };
    let cy = rect.center().y;
    let switch_t = item.switch.map(|on| {
        ui.ctx()
            .animate_bool_with_time(resp.id.with("menu_switch"), on, 0.12)
    });
    let (ink, ic_color) = if item.danger {
        (SPEC_RED, SPEC_RED)
    } else if lit {
        (p.fg, p.fg)
    } else {
        (p.fg_2, p.fg_3)
    };
    let painter = ui.painter();
    if lit {
        painter.rect_filled(rect, radius, p.ink_3);
    }
    let mut x = rect.left() + pad.x;
    if let Some(ic) = item.icon {
        let ir = Rect::from_center_size(pos2(x + icon_sz * 0.5, cy), Vec2::splat(icon_sz));
        paint_icon(painter, ir, ic, ic_color.gamma_multiply(alpha_mul));
        x += icon_sz + gap;
    }
    let label_h = label_g.size().y;
    painter.galley_with_override_text_color(
        pos2(x, cy - label_h * 0.5),
        label_g,
        ink.gamma_multiply(alpha_mul),
    );
    let mut right = rect.right() - pad.x;
    if let Some(t) = switch_t {
        let track = Rect::from_min_size(
            pos2(right - switch_size.x, cy - switch_size.y * 0.5),
            switch_size,
        );
        let col = mix(p.ink_4, p.fg, t).gamma_multiply(alpha_mul);
        painter.rect_filled(track, switch_size.y * 0.5, col);
        let knob_r = switch_size.y * 0.5 - 2.0;
        let kx = track.left() + switch_size.y * 0.5 + t * (switch_size.x - switch_size.y);
        painter.circle_filled(pos2(kx, cy), knob_r, p.black.gamma_multiply(alpha_mul));
        right = track.left() - gap;
    } else if let Some(on) = item.check {
        if on {
            let cr = Rect::from_center_size(pos2(right - icon_sz * 0.5, cy), Vec2::splat(icon_sz));
            paint_icon(painter, cr, Icon::Check, p.fg.gamma_multiply(alpha_mul));
        }
        right -= icon_sz + gap;
    }
    if let Some(g) = shortcut_g {
        painter.galley_with_override_text_color(
            pos2(right - g.size().x, cy - g.size().y * 0.5),
            g,
            p.fg_4.gamma_multiply(alpha_mul),
        );
    }
    resp
}

/// Divisor entre grupos de itens de um menu: hairline com margem 5 px acima e 4 px abaixo.
pub fn menu_separator(ui: &mut Ui) {
    let theme = ui.ctx().prism_theme();
    let w = if ui.is_sizing_pass() {
        0.0
    } else {
        ui.available_width()
    };
    let (rect, _) = ui.allocate_exact_size(vec2(w, 10.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 5.0,
        Stroke::new(1.0, hairline_color(&theme)),
    );
}

// ------------------------------------------------------------------ Combo em vidro

/// `egui::ComboBox` com popup em vidro. Mesma API usada pelo estúdio
/// (`from_id_salt`, `selected_text`, `width`, `show_ui`).
pub struct GlassCombo {
    id_salt: egui::Id,
    selected_text: egui::WidgetText,
    width: Option<f32>,
    height: Option<f32>,
}

impl GlassCombo {
    pub fn from_id_salt(id_salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        Self {
            id_salt: egui::Id::NULL.with(id_salt),
            selected_text: egui::WidgetText::default(),
            width: None,
            height: None,
        }
    }
    pub fn selected_text(mut self, text: impl Into<egui::WidgetText>) -> Self {
        self.selected_text = text.into();
        self
    }
    /// Largura mínima do botão e do menu.
    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }
    /// Altura máxima da lista antes de rolar.
    pub fn height(mut self, height: f32) -> Self {
        self.height = Some(height);
        self
    }

    pub fn show_ui<R>(
        self,
        ui: &mut Ui,
        add_contents: impl FnOnce(&mut Ui) -> R,
    ) -> egui::InnerResponse<Option<R>> {
        let theme = ui.ctx().prism_theme();
        let id = ui.make_persistent_id(self.id_salt);
        let popup_id = id.with("popup");
        let open = egui::Popup::is_id_open(ui.ctx(), popup_id);

        let galley = self.selected_text.into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Button,
        );
        let pad = ui.spacing().button_padding;
        let arrow = ui.spacing().icon_width.max(14.0);
        let content_w = pad.x * 2.0 + galley.size().x + 6.0 + arrow;
        let w = self
            .width
            .unwrap_or(ui.spacing().combo_width)
            .max(content_w);
        let h = (galley.size().y + pad.y * 2.0).max(ui.spacing().interact_size.y);
        let (_, rect) = ui.allocate_space(vec2(w, h));
        let resp = ui.interact(rect, id, Sense::click());
        resp.widget_info(|| egui::WidgetInfo::new(egui::Role::ComboBox));
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if ui.is_rect_visible(rect) {
            let v = if open {
                ui.visuals().widgets.open
            } else {
                *ui.style().interact(&resp)
            };
            let painter = ui.painter();
            painter.rect_filled(rect, v.corner_radius, v.weak_bg_fill);
            painter.rect_stroke(rect, v.corner_radius, v.bg_stroke, StrokeKind::Inside);
            painter.galley(
                pos2(rect.left() + pad.x, rect.center().y - galley.size().y * 0.5),
                galley,
                theme.palette.text_primary,
            );
            let ar = Rect::from_center_size(
                pos2(rect.right() - pad.x - arrow * 0.5, rect.center().y),
                Vec2::splat(arrow),
            );
            paint_icon(painter, ar, Icon::ChevronDown, theme.palette.text_secondary);
            if resp.has_focus() && !resp.hovered() {
                painter.rect_stroke(
                    rect,
                    v.corner_radius,
                    Stroke::new(1.5, theme.palette.accent),
                    StrokeKind::Outside,
                );
            }
        }

        let max_h = self.height.unwrap_or(ui.spacing().combo_height);
        let inner = glass_popup_show(
            egui::Popup::menu(&resp)
                .id(popup_id)
                .width(rect.width())
                .close_behavior(egui::PopupCloseBehavior::CloseOnClick),
            |ui| {
                ui.set_min_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .max_height(max_h)
                    .show(ui, |ui| {
                        // Evita quebra de linha precoce em botões estreitos: o menu cresce.
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        add_contents(ui)
                    })
                    .inner
            },
        )
        .map(|r| r.inner);
        egui::InnerResponse::new(inner, resp)
    }
}

// ------------------------------------------------------------------ Modais em vidro

/// Canto superior esquerdo que centraliza uma janela de tamanho `size` (sem sair da tela).
pub fn centered_pos(ctx: &Context, size: Vec2) -> egui::Pos2 {
    let area = ctx.content_rect();
    (area.center() - size * 0.5).max(area.min + vec2(16.0, 16.0))
}

/// Título de `egui::Window` no tamanho dos títulos de diálogo (o padrão do egui é bem maior).
pub fn window_title(ctx: &Context, title: &str) -> egui::RichText {
    egui::RichText::new(title)
        .font(prism_font(ctx, 15.0, FontWeight::Semibold))
        .color(ctx.prism_theme().palette.text_primary)
}

/// Moldura sólida para `egui::Window`: fundo, borda e sombra das camadas flutuantes.
///
/// O fundo é o da própria moldura. Pintá-lo depois, na primeira shape da camada, não funciona: o
/// egui usa essa posição para o cabeçalho e a janela ficava transparente.
pub fn glass_modal_frame(ctx: &Context) -> egui::Frame {
    let t = floating_tokens(&ctx.prism_theme(), GLASS_RADIUS);
    egui::Frame::NONE
        .fill(t.tint)
        .stroke(Stroke::new(t.border_width.max(1.0), t.border))
        .corner_radius(corner_u8(t.corner_radius))
        .shadow(t.shadow)
        .inner_margin(egui::Margin::symmetric(16, 12))
}

/// Scrim escurecido atrás de um modal (fade de entrada). Fica abaixo das janelas
/// (`Order::Background`) e bloqueia cliques no estúdio. Devolve `true` se o scrim foi clicado.
/// Chame todo quadro em que o modal estiver aberto, antes de `Window::show`.
pub fn glass_modal_scrim(ctx: &Context, salt: &str) -> bool {
    let theme = ctx.prism_theme();
    let id = egui::Id::NULL.with(("prismcast_modal_scrim", salt));
    let fade = glass_open_progress(
        ctx,
        id.with("fade"),
        crate::native_ui::motion::POPUP_FADE_SECS,
    );
    let screen = ctx.content_rect();
    let mut clicked = false;
    egui::Area::new(id)
        .fixed_pos(screen.min)
        .order(egui::Order::Background)
        .show(ctx, |ui| {
            let (_, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, scrim_color(&theme).gamma_multiply(fade));
            clicked = resp.clicked();
        });
    clicked
}

/// Cor do escurecimento atrás de um modal.
fn scrim_color(theme: &PrismTheme) -> Color32 {
    match theme.mode {
        ThemeMode::Dark => Color32::from_black_alpha(150),
        ThemeMode::Light => Color32::from_rgba_unmultiplied(15, 18, 26, 90),
    }
}

/// Margem interna de um diálogo (SPEC §3.6).
const DIALOG_MARGIN: f32 = 22.0;

/// Altura máxima do miolo rolável de um diálogo, para caber na janela mínima (960×600).
pub fn dialog_body_max_height(ctx: &Context) -> f32 {
    (ctx.content_rect().height() - 220.0).clamp(160.0, 620.0)
}

/// Diálogo modal: escurece e bloqueia o estúdio inteiro e mostra um cartão sólido centralizado, de
/// largura `width` (limitada à tela). Devolve `true` se o usuário pediu para dispensar (Esc ou
/// clique fora do cartão). Chame todo quadro em que o diálogo estiver aberto.
pub fn dialog(ctx: &Context, salt: &str, width: f32, add: impl FnOnce(&mut Ui)) -> bool {
    let theme = ctx.prism_theme();
    let id = egui::Id::NULL.with(("prismcast_dialog", salt));
    let fade = glass_open_progress(
        ctx,
        id.with("fade"),
        crate::native_ui::motion::POPUP_FADE_SECS,
    );
    let screen = ctx.content_rect();
    let width = width.min(screen.width() - 32.0);
    // Esc com um menu ou combo aberto fecha só o menu, não o diálogo inteiro.
    let popup_open = egui::Popup::is_any_open(ctx);
    let height_id = id.with("height");
    let height = ctx.data(|d| d.get_temp::<f32>(height_id));
    let mut outside = false;
    egui::Area::new(id)
        .fixed_pos(screen.min)
        .order(egui::Order::Foreground)
        .constrain(false)
        .show(ctx, |ui| {
            let scrim = ui.allocate_rect(screen, Sense::click());
            ui.painter()
                .rect_filled(screen, 0.0, scrim_color(&theme).gamma_multiply(fade));
            // A altura do cartão só é conhecida depois de medi-lo: o primeiro quadro é invisível.
            match height {
                Some(_) => ui.set_opacity(fade),
                None => {
                    ui.set_invisible();
                    ctx.request_discard("medir diálogo");
                }
            }
            let top = screen.center().y - height.unwrap_or(0.0) * 0.5;
            let card = Rect::from_min_size(
                pos2(
                    (screen.center().x - width * 0.5).round(),
                    top.max(screen.top() + 12.0).round(),
                ),
                vec2(width, screen.height()),
            );
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(card)
                    .layout(Layout::top_down(Align::Min)),
            );
            let bg = child.painter().add(Shape::Noop);
            let inner = Frame::NONE
                .inner_margin(Margin::same(DIALOG_MARGIN as i8))
                .show(&mut child, |ui| {
                    ui.set_width(width - DIALOG_MARGIN * 2.0);
                    add(ui);
                });
            let rect = Rect::from_min_size(card.min, vec2(width, inner.response.rect.height()));
            let tokens = floating_tokens(&theme, GLASS_RADIUS);
            child
                .painter()
                .set(bg, Shape::Vec(floating_shapes(&child, rect, &tokens)));
            if height.is_none_or(|h| (h - rect.height()).abs() > 0.5) {
                ctx.data_mut(|d| d.insert_temp(height_id, rect.height()));
                ctx.request_repaint();
            }
            outside = scrim.clicked()
                && scrim
                    .interact_pointer_pos()
                    .is_some_and(|pos| !rect.contains(pos));
        });
    let esc =
        !popup_open && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    esc || (outside && !popup_open)
}

/// Título de um diálogo (16/600) com uma linha de apoio opcional (13, `fg_2`).
pub fn dialog_title(ui: &mut Ui, title: &str, body: Option<&str>) {
    let p = pal(ui);
    ui.label(text(ui, title, 16.0, FontWeight::Semibold, p.fg));
    if let Some(body) = body {
        ui.add_space(8.0);
        ui.label(text(ui, body, 13.0, FontWeight::Regular, p.fg_2));
    }
}

/// Rodapé de um diálogo: botões alinhados à direita. Declare da direita para a esquerda, com a ação
/// principal primeiro.
pub fn dialog_actions(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.add_space(18.0);
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), 30.0),
        Layout::right_to_left(Align::Center),
        add,
    );
}

/// Diálogo de confirmação padrão: título, texto, cancelar e a ação. Enter não confirma. Devolve
/// `Some(true)` para confirmar, `Some(false)` para cancelar e `None` enquanto espera.
pub fn confirm_dialog(
    ctx: &Context,
    salt: &str,
    title: &str,
    body: &str,
    cancel: &str,
    confirm: &str,
    kind: Btn,
) -> Option<bool> {
    let mut decision = None;
    let dismissed = dialog(ctx, salt, 420.0, |ui| {
        dialog_title(ui, title, Some(body));
        dialog_actions(ui, |ui| {
            if button(ui, confirm, BtnOpts::new(kind).small()).clicked() {
                decision = Some(true);
            }
            if button(ui, cancel, BtnOpts::new(Btn::Secondary).small()).clicked() {
                decision = Some(false);
            }
        });
    });
    decision.or(dismissed.then_some(false))
}

// ---- Fase 2b

/// Linha de fonte (SPEC §2): como `list_row`, mas a selecionada usa fundo `INK_2` com contorno
/// interno de 1 px `LINE_2`, em vez do `INK_3` da linha ativa.
pub fn list_row_selected_box(
    ui: &mut Ui,
    selected: bool,
    height: f32,
    add_contents: impl FnOnce(&mut Ui),
) -> Response {
    let p = pal(ui);
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
    if ui.is_rect_visible(rect) {
        let cr = CornerRadius::same(8);
        if selected {
            ui.painter().rect_filled(rect, cr, p.ink_2);
            ui.painter()
                .rect_stroke(rect, cr, Stroke::new(1.0, p.line_2), StrokeKind::Inside);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, cr, p.ink_1);
        }
    }
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(10.0, 0.0)))
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    add_contents(&mut child);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

/// Medidor vertical de 4 px (SPEC §3.3) pintado em `rect`: trilho `INK_2`, preenchimento de baixo
/// para cima com o gradiente do §1.2 (verde até 62%, amarelo 80%, laranja 90%, vermelho 100%)
/// e pico retido em traço branco de 2 px. Canal mudo: `INK_4`. Medidores espectrais
/// desligados: `FG_3`.
pub fn paint_vertical_meter(ui: &Ui, rect: Rect, peak_db: f32, hold_db: Option<f32>, muted: bool) {
    if !ui.is_rect_visible(rect) {
        return;
    }
    let p = pal(ui);
    let spectral = spectral_meters_on(ui.ctx());
    let painter = ui.painter();
    painter.rect_filled(rect, 2.0, p.ink_2);
    let frac = db_to_frac(peak_db);
    if frac > 0.0 {
        if muted {
            paint_fill_flat(painter, rect, frac, p.ink_4);
        } else if !spectral {
            paint_fill_flat(painter, rect, frac, p.fg_3);
        } else {
            paint_fill_gradient(painter, rect, frac);
        }
    }
    if let Some(h) = hold_db.filter(|h| *h > -59.0 && !muted) {
        let y = rect.bottom() - rect.height() * db_to_frac(h);
        painter.rect_filled(
            Rect::from_min_max(pos2(rect.left(), y - 1.0), pos2(rect.right(), y + 1.0)),
            0.0,
            Color32::WHITE,
        );
    }
}

/// Preenchimento de cor única de um medidor vertical, de baixo até `frac` da altura.
fn paint_fill_flat(painter: &Painter, rect: Rect, frac: f32, color: Color32) {
    let top = rect.bottom() - rect.height() * frac;
    painter.rect_filled(
        Rect::from_min_max(pos2(rect.left(), top), rect.right_bottom()),
        0.0,
        color,
    );
}

/// Preenchimento com o gradiente por nível (SPEC §1.2) em malha de vértices: um quad por
/// trecho entre as paradas do gradiente, cada um com as cores das bordas.
fn paint_fill_gradient(painter: &Painter, rect: Rect, frac: f32) {
    const STOPS: [f32; 3] = [0.62, 0.80, 0.90];
    let mut levels = vec![0.0_f32];
    levels.extend(STOPS.iter().copied().filter(|s| *s < frac));
    levels.push(frac);
    let mut mesh = Mesh::default();
    for pair in levels.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b <= a {
            continue;
        }
        let ya = rect.bottom() - rect.height() * a;
        let yb = rect.bottom() - rect.height() * b;
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(pos2(rect.left(), yb), meter_color(b));
        mesh.colored_vertex(pos2(rect.right(), yb), meter_color(b));
        mesh.colored_vertex(pos2(rect.right(), ya), meter_color(a));
        mesh.colored_vertex(pos2(rect.left(), ya), meter_color(a));
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    painter.add(Shape::mesh(mesh));
}

/// Fader vertical (SPEC §3.3) em `rect`: trilho de 2 px `INK_4`, botão branco 20×9 de raio 3 com
/// risco preto central. Arrastar ou clicar posiciona o valor pelo ponteiro, na mesma faixa linear
/// do slider horizontal. `dim` esmaece o botão (canal mudo).
pub fn vertical_fader(
    ui: &mut Ui,
    rect: Rect,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    dim: bool,
) -> Response {
    let p = pal(ui);
    let (min, max) = (*range.start(), *range.end());
    let span = (max - min).max(f32::EPSILON);
    let mut resp = ui.allocate_rect(rect, Sense::click_and_drag());
    let cap = vec2(20.0, 9.0);
    // O centro do botão percorre a altura sem sair do retângulo.
    let top = rect.top() + cap.y * 0.5;
    let bottom = rect.bottom() - cap.y * 0.5;
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    if resp.dragged() || resp.clicked() {
        if let Some(pointer) = resp.interact_pointer_pos() {
            let norm = ((bottom - pointer.y) / (bottom - top).max(1.0)).clamp(0.0, 1.0);
            let next = min + norm * span;
            if (*value - next).abs() > f32::EPSILON {
                *value = next;
                resp.mark_changed();
            }
        }
    }
    let norm = ((*value - min) / span).clamp(0.0, 1.0);
    let cy = bottom - (bottom - top) * norm;
    let cx = rect.center().x;
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let track = Rect::from_center_size(pos2(cx, rect.center().y), vec2(2.0, rect.height()));
        painter.rect_filled(track, 1.0, p.ink_4);
        let alpha = if dim { 115 } else { 255 };
        let knob = Rect::from_center_size(pos2(cx, cy), cap);
        painter.rect_filled(
            knob.translate(vec2(0.0, 1.0)),
            CornerRadius::same(3),
            Color32::from_black_alpha(if dim { 60 } else { 150 }),
        );
        painter.rect_filled(
            knob,
            CornerRadius::same(3),
            with_alpha(Color32::WHITE, alpha),
        );
        let stripe = Rect::from_center_size(knob.center(), vec2(cap.x - 8.0, 1.0));
        painter.rect_filled(stripe, 0.0, with_alpha(Color32::BLACK, 128));
    }
    resp
}

// ---- Fase 2a

/// Campo numérico com rótulo interno (SPEC §2, estilo Figma): 28 px, fundo `INK_2`, rótulo curto
/// em `FG_3` à esquerda e valor em mono. `add_value` desenha o `DragValue` (sem moldura própria)
/// na parte direita. Devolve a resposta do valor (para `.changed()`).
pub fn labeled_field(
    ui: &mut Ui,
    label: &str,
    width: f32,
    add_value: impl FnOnce(&mut Ui) -> Response,
) -> Response {
    let p = palette(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return add_value(ui);
    }
    let cr = CornerRadius::same(7);
    let hovered = ui.rect_contains_pointer(rect);
    let painter = ui.painter().clone();
    painter.rect_filled(rect, cr, p.ink_2);
    if hovered {
        painter.rect_stroke(rect, cr, Stroke::new(1.0, p.line_2), StrokeKind::Inside);
    }
    let lg = painter.layout_no_wrap(
        label.to_owned(),
        font(ui, 11.0, FontWeight::Regular),
        p.fg_3,
    );
    let label_w = lg.size().x;
    let label_x = rect.left() + 9.0;
    painter.galley(
        pos2(label_x, rect.center().y - lg.size().y * 0.5),
        lg,
        p.fg_3,
    );
    let value_rect = Rect::from_min_max(
        pos2(label_x + label_w + 6.0, rect.top()),
        pos2(rect.right() - 6.0, rect.bottom()),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(value_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    // O valor herda o fundo do campo: widgets transparentes e fonte mono.
    {
        let w = &mut child.visuals_mut().widgets;
        for vis in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            vis.bg_fill = Color32::TRANSPARENT;
            vis.weak_bg_fill = Color32::TRANSPARENT;
            vis.bg_stroke = Stroke::NONE;
            vis.fg_stroke = Stroke::new(1.0, p.fg);
        }
    }
    child.style_mut().override_font_id = Some(num_font(&child, 12.0, FontWeight::Medium));
    add_value(&mut child)
}

/// Segmentado (SPEC §2): fundo `INK_1`, borda `LINE`, segmento ativo `INK_4` com texto `FG`,
/// inativos `FG_3`. Com `fill_width`, ocupa a largura disponível. Devolve o índice clicado
/// (apenas quando é um segmento inativo).
pub fn segmented(
    ui: &mut Ui,
    items: &[(Option<Icon>, &str)],
    selected: usize,
    fill_width: bool,
    height: f32,
) -> Option<usize> {
    let p = palette(ui.ctx());
    let f = font(ui, 12.0, FontWeight::Medium);
    let icon_w = 14.0 + 6.0;
    let natural: Vec<f32> = items
        .iter()
        .map(|(icon, label)| {
            let g = ui
                .painter()
                .layout_no_wrap((*label).to_owned(), f.clone(), p.fg);
            g.size().x + 20.0 + icon.map_or(0.0, |_| icon_w)
        })
        .collect();
    let natural_total: f32 = natural.iter().sum::<f32>() + 4.0;
    let total_w = if fill_width {
        ui.available_width().max(natural_total)
    } else {
        natural_total
    };
    let (rect, _) = ui.allocate_exact_size(vec2(total_w, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 8.0, p.ink_1);
    painter.rect_stroke(rect, 8.0, Stroke::new(1.0, p.line), StrokeKind::Inside);
    let inner = rect.shrink(2.0);
    let n = items.len().max(1) as f32;
    let mut clicked = None;
    let mut x = inner.left();
    for (i, (icon, label)) in items.iter().enumerate() {
        let w = if fill_width {
            inner.width() / n
        } else {
            natural[i]
        };
        let seg = Rect::from_min_size(pos2(x, inner.top()), vec2(w, inner.height()));
        x += w;
        let resp = ui.interact(seg, ui.scope_id().with(("seg", i)), Sense::click());
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let active = i == selected;
        if active {
            painter.rect_filled(seg, 6.0, p.ink_4);
        }
        let color = if active {
            p.fg
        } else if resp.hovered() {
            p.fg_2
        } else {
            p.fg_3
        };
        // Rótulo longo demais para o segmento: corta com reticências em vez de sobrepor.
        let room = (w - 12.0 - icon.map_or(0.0, |_| icon_w)).max(0.0);
        let g = fit_galley(&painter, label, f.clone(), room, color);
        let content_w = g.size().x + icon.map_or(0.0, |_| icon_w);
        let mut cx = seg.center().x - content_w * 0.5;
        if let Some(ic) = icon {
            let ir = Rect::from_center_size(pos2(cx + 7.0, seg.center().y), Vec2::splat(14.0));
            paint_icon(&painter, ir, *ic, color);
            cx += icon_w;
        }
        painter.galley(pos2(cx, seg.center().y - g.size().y * 0.5), g, color);
        if resp.clicked() && !active {
            clicked = Some(i);
        }
    }
    clicked
}

/// Chip de saúde de um destino (SPEC §2): pílula com borda `LINE`, ponto de 6 px, nome e valor mono.
/// Fundo das capturas perdidas: listras de `#0a0a0b` e `#0d0d0f` (SPEC §3.6).
pub const LOST_BASE: Color32 = Color32::from_rgb(0x0A, 0x0A, 0x0B);
pub const LOST_STRIPE: Color32 = Color32::from_rgb(0x0D, 0x0D, 0x0F);

/// Largura de um chip de saúde (nome + valor mono), para decidir quantos cabem na barra.
pub fn health_chip_width(ui: &Ui, name: &str, value: &str) -> f32 {
    let p = palette(ui.ctx());
    let nw = ui
        .painter()
        .layout_no_wrap(name.to_owned(), font(ui, 11.5, FontWeight::Medium), p.fg_2)
        .size()
        .x;
    let vw = ui
        .painter()
        .layout_no_wrap(
            value.to_owned(),
            num_font(ui, 11.0, FontWeight::Regular),
            p.fg_2,
        )
        .size()
        .x;
    10.0 + 6.0 + 6.0 + nw + 6.0 + vw + 10.0
}

pub fn health_chip(ui: &mut Ui, name: &str, value: &str, dot: Color32) {
    let p = palette(ui.ctx());
    let ng =
        ui.painter()
            .layout_no_wrap(name.to_owned(), font(ui, 11.5, FontWeight::Medium), p.fg_2);
    let vg = ui.painter().layout_no_wrap(
        value.to_owned(),
        num_font(ui, 11.0, FontWeight::Regular),
        p.fg_2,
    );
    let w = 10.0 + 6.0 + 6.0 + ng.size().x + 6.0 + vg.size().x + 10.0;
    let (rect, _) = ui.allocate_exact_size(vec2(w, 24.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.rect_stroke(
        rect,
        CornerRadius::same(12),
        Stroke::new(1.0, p.line),
        StrokeKind::Inside,
    );
    let cy = rect.center().y;
    painter.circle_filled(pos2(rect.left() + 13.0, cy), 3.0, dot);
    let mut x = rect.left() + 22.0;
    let nh = ng.size().y;
    let nw = ng.size().x;
    painter.galley(pos2(x, cy - nh * 0.5), ng, p.fg_2);
    x += nw + 6.0;
    let vh = vg.size().y;
    painter.galley(pos2(x, cy - vh * 0.5), vg, p.fg_2);
}

/// Selo de letra de 16 px com a cor da plataforma (SPEC §3.3).
pub fn letter_badge(ui: &mut Ui, letter: &str, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    painter.rect_filled(rect, 4.0, color);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        letter,
        font(ui, 8.5, FontWeight::Semibold),
        Color32::BLACK,
    );
}

/// Botão Gravar (SPEC §2): secundário com círculo vazado antes do texto; gravando, o círculo
/// vira vermelho cheio e o texto (cronômetro) fica em mono.
pub fn record_button(ui: &mut Ui, label: &str, recording: bool, height: f32) -> Response {
    let p = palette(ui.ctx());
    let f = if recording {
        num_font(ui, 12.5, FontWeight::Medium)
    } else {
        font(ui, 12.5, FontWeight::Medium)
    };
    let g = ui.painter().layout_no_wrap(label.to_owned(), f, p.fg);
    let w = 12.0 + 9.0 + 7.0 + g.size().x + 12.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let painter = ui.painter();
    let cr = CornerRadius::same(8);
    if resp.hovered() {
        painter.rect_filled(rect, cr, p.ink_2);
    }
    painter.rect_stroke(rect, cr, Stroke::new(1.0, p.line_2), StrokeKind::Inside);
    let c = pos2(rect.left() + 12.0 + 4.5, rect.center().y);
    if recording {
        painter.circle_filled(c, 4.5, SPEC_RED);
    } else {
        painter.circle_stroke(c, 4.0, Stroke::new(1.5, p.fg));
    }
    let tx = rect.left() + 12.0 + 9.0 + 7.0;
    let gh = g.size().y;
    painter.galley(pos2(tx, rect.center().y - gh * 0.5), g, p.fg);
    resp
}

/// Pílula ao vivo (SPEC §3.1): ponto vermelho pulsando, estado ("AO VIVO"), cronômetro mono e, se houver,
/// a contagem de espectadores. Sem anel animado quando `reduce_motion`.
pub fn live_pill(
    ui: &mut Ui,
    label: &str,
    elapsed_sec: Option<u64>,
    viewers: Option<u32>,
    reduce_motion: bool,
) {
    let p = palette(ui.ctx());
    let lg =
        ui.painter()
            .layout_no_wrap(label.to_owned(), font(ui, 11.0, FontWeight::Semibold), p.fg);
    let tg = elapsed_sec.map(|s| {
        ui.painter().layout_no_wrap(
            format_hms(s),
            num_font(ui, 11.0, FontWeight::Medium),
            p.fg_2,
        )
    });
    let vg = viewers.map(|n| {
        ui.painter().layout_no_wrap(
            format!("{n} {}", tr("assistindo")),
            font(ui, 11.0, FontWeight::Regular),
            p.fg_3,
        )
    });
    let mut w = 26.0 + lg.size().x + 12.0;
    if let Some(g) = &tg {
        w += g.size().x + 8.0;
    }
    if let Some(g) = &vg {
        w += 12.0 + g.size().x;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(w, 28.0), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let cr = CornerRadius::same(14);
    let pulse = if reduce_motion {
        None
    } else {
        Some(animate_pulse(ui.ctx(), 1.8))
    };
    let painter = ui.painter();
    painter.rect_filled(rect, cr, p.ink_1);
    painter.rect_stroke(rect, cr, Stroke::new(1.0, p.line_2), StrokeKind::Inside);
    let dc = pos2(rect.left() + 16.0, rect.center().y);
    if let Some(t) = pulse {
        painter.circle_stroke(
            dc,
            4.0 + 4.0 * t,
            Stroke::new(1.0, with_alpha(SPEC_RED, (160.0 * (1.0 - t)) as u8)),
        );
    }
    painter.circle_filled(dc, 4.0, SPEC_RED);
    let mut x = rect.left() + 26.0;
    let lh = lg.size().y;
    let lw = lg.size().x;
    painter.galley(pos2(x, rect.center().y - lh * 0.5), lg, p.fg);
    x += lw + 8.0;
    if let Some(g) = tg {
        let h = g.size().y;
        let gw = g.size().x;
        painter.galley(pos2(x, rect.center().y - h * 0.5), g, p.fg_2);
        x += gw + 8.0;
    }
    if let Some(g) = vg {
        painter.text(
            pos2(x, rect.center().y),
            egui::Align2::LEFT_CENTER,
            "·",
            font(ui, 11.0, FontWeight::Regular),
            p.fg_4,
        );
        x += 12.0;
        let h = g.size().y;
        painter.galley(pos2(x, rect.center().y - h * 0.5), g, p.fg_3);
    }
}

/// Botão "Encerrar" ao vivo (SPEC §2): fundo preto, texto `FG` e borda de 1 px com o espectro
/// que desliza (ciclo de 4 s). Com `animate` falso, a borda fica estática.
pub fn spectrum_button(ui: &mut Ui, label: &str, height: f32, animate: bool) -> Response {
    let p = palette(ui.ctx());
    let g = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font(ui, 12.5, FontWeight::Medium), p.fg);
    let w = (g.size().x + 28.0).max(height * 2.6);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let time = ui.input(|i| i.time) as f32;
    let phase = if animate { (time / 4.0).fract() } else { 0.0 };
    let fill = if resp.hovered() { p.ink_1 } else { p.black };
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 8.0, fill);
    paint_spectrum_stroke(&painter, rect.shrink(0.5), 8.0, phase);
    let gw = g.size().x;
    let gh = g.size().y;
    painter.galley(
        pos2(rect.center().x - gw * 0.5, rect.center().y - gh * 0.5),
        g,
        p.fg,
    );
    if animate {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
    resp
}

/// Linha de luz ao vivo (SPEC §3.1): faixa espectral de 2 px sob a barra, ciclo de 6 s.
pub fn paint_live_beam(ui: &Ui, rect: Rect, animate: bool) {
    let time = ui.input(|i| i.time) as f32;
    let phase = if animate { (time / 6.0).fract() } else { 0.0 };
    paint_spectrum_rect(ui.painter(), rect, phase);
    if animate {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));
    }
}

/// Rótulo de seção do inspetor (SPEC §3.3): caixa normal, `FG_3` 11.5/500.
pub fn panel_label(ui: &mut Ui, title: &str) {
    let p = palette(ui.ctx());
    ui.label(text(ui, title, 11.5, FontWeight::Medium, p.fg_3));
}

/// Rótulo do viewport acima do palco (SPEC §3.3): texto discreto em `FG_3`. No ar, a palavra
/// "NO AR" sai em vermelho 600 e o restante (nome e resolução) em mono `FG_3`.
pub fn paint_stage_label(
    painter: &Painter,
    ui: &Ui,
    anchor: Pos2,
    label: &str,
    on_air: bool,
    alpha: f32,
) {
    let p = palette(ui.ctx());
    let a = alpha.clamp(0.0, 1.0);
    let on_air_word = tr("NO AR");
    let mut x = anchor.x;
    let mut rest = label.to_owned();
    if on_air && rest.contains(on_air_word) {
        let g = painter.layout_no_wrap(
            on_air_word.to_owned(),
            font(ui, 10.0, FontWeight::Semibold),
            SPEC_RED.gamma_multiply(a),
        );
        let h = g.size().y;
        let w = g.size().x;
        painter.galley(pos2(x, anchor.y - h * 0.5), g, SPEC_RED);
        x += w + 8.0;
        rest = rest
            .replacen(on_air_word, "", 1)
            .trim()
            .trim_start_matches('·')
            .trim()
            .to_owned();
    }
    if !rest.is_empty() {
        let g = painter.layout_no_wrap(
            rest,
            num_font(ui, 10.5, FontWeight::Regular),
            p.fg_3.gamma_multiply(a),
        );
        let h = g.size().y;
        painter.galley(pos2(x, anchor.y - h * 0.5), g, p.fg_3);
    }
}

/// Layout de uma linha que cabe em `max_w`: se o texto é mais largo, corta com reticências.
fn fit_galley(
    painter: &Painter,
    s: &str,
    font: FontId,
    max_w: f32,
    color: Color32,
) -> std::sync::Arc<egui::Galley> {
    let g = painter.layout_no_wrap(s.to_owned(), font.clone(), color);
    if g.size().x <= max_w {
        return g;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut best = painter.layout_no_wrap("…".to_owned(), font.clone(), color);
    for n in (1..chars.len()).rev() {
        let cand: String = chars[..n].iter().collect::<String>() + "…";
        let cg = painter.layout_no_wrap(cand, font.clone(), color);
        if cg.size().x <= max_w {
            best = cg;
            break;
        }
    }
    best
}

// ---- Fase 3

/// Número com separador de milhar (6.000 em pt-BR, 6,000 em inglês), para valores de bitrate.
pub fn format_thousands(n: u32) -> String {
    let sep = if crate::native_ui::i18n::is_en() {
        ','
    } else {
        '.'
    };
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(sep);
        }
        out.push(ch);
    }
    out
}

/// Tom de um aviso fixo: erro (vermelho) ou atenção (amarelo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BannerTone {
    Error,
    Warn,
}

/// Aviso fixo no topo do palco (SPEC §3.6): raio 12, borda 35% (erro) ou 30% (atenção) sobre um
/// fundo 8% ou 6% da mesma cor; ícone, "**Título.** detalhe" e até duas ações à direita. Devolve o
/// índice da ação clicada.
pub fn banner(
    ui: &mut Ui,
    tone: BannerTone,
    title: &str,
    detail: &str,
    actions: &[&str],
) -> Option<usize> {
    let p = pal(ui);
    let (color, border_a, fill_a, icon) = match tone {
        BannerTone::Error => (SPEC_RED, 89, 20, Icon::Warn),
        BannerTone::Warn => (SPEC_YELLOW, 77, 15, Icon::Warn),
    };
    let mut clicked = None;
    egui::Frame::NONE
        .fill(with_alpha(color, fill_a))
        .stroke(Stroke::new(1.0, with_alpha(color, border_a)))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin {
            left: 14,
            right: 12,
            top: 10,
            bottom: 10,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                // Texto até ~70% da largura; as ações quebram para a linha de baixo se faltar espaço.
                let text_w = (ui.available_width() * 0.7 - 26.0).max(120.0);
                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                paint_icon(ui.painter(), r, icon, color);
                ui.add_space(10.0);
                ui.scope(|ui| {
                    ui.set_max_width(text_w);
                    let mut job = LayoutJob::default();
                    job.append(
                        title,
                        0.0,
                        TextFormat {
                            font_id: font(ui, 13.0, FontWeight::Semibold),
                            color: p.fg,
                            ..Default::default()
                        },
                    );
                    if !detail.is_empty() {
                        job.append(
                            &format!(" {detail}"),
                            0.0,
                            TextFormat {
                                font_id: font(ui, 13.0, FontWeight::Regular),
                                color: p.fg_2,
                                ..Default::default()
                            },
                        );
                    }
                    job.wrap.max_width = text_w;
                    ui.label(job);
                });
                for (i, label) in actions.iter().enumerate() {
                    if button(ui, label, BtnOpts::new(Btn::Secondary).small()).clicked() {
                        clicked = Some(i);
                    }
                }
            });
        });
    clicked
}

// ---- Fase 2c

use egui::{Align, Align2, CursorIcon, Frame, Layout, Margin};

/// Cabeçalho de página (SPEC §3.5): título 26/600, subtítulo `fg_3` 13 e ações à direita.
pub fn page_title(ui: &mut Ui, title: &str, subtitle: &str, actions: impl FnOnce(&mut Ui)) {
    let p = pal(ui);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.set_max_width(ui.available_width() * 0.66);
            ui.label(text(ui, title, 26.0, FontWeight::Semibold, p.fg));
            ui.label(text(ui, subtitle, 13.0, FontWeight::Regular, p.fg_3));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            actions(ui);
        });
    });
    ui.add_space(26.0);
}

/// Rótulo de grupo de lista (`fg_3` 11.5/500), acima do grupo.
pub fn group_label(ui: &mut Ui, label: &str) {
    let p = pal(ui);
    ui.label(text(ui, label, 11.5, FontWeight::Medium, p.fg_3));
    ui.add_space(8.0);
}

/// Construtor de linhas de um grupo de lista (ver [`list_group`]).
pub struct ListGroup {
    count: usize,
    p: Palette,
}

/// Grupo de lista no estilo Ajustes do macOS: fundo `ink_1`, borda `line`, raio 12, rótulo acima.
pub fn list_group(ui: &mut Ui, label: Option<&str>, add: impl FnOnce(&mut ListGroup, &mut Ui)) {
    let p = pal(ui);
    if let Some(label) = label {
        group_label(ui, label);
    }
    Frame::NONE
        .fill(p.ink_1)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::symmetric(16, 0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let mut group = ListGroup { count: 0, p };
            add(&mut group, ui);
        });
    ui.add_space(22.0);
}

/// Seta de abrir/fechar: aponta para baixo quando aberto e para a direita quando fechado.
fn paint_chevron(painter: &Painter, rect: Rect, open: bool, color: Color32) {
    let c = rect.center();
    let pts = if open {
        [vec2(-4.0, -2.0), vec2(0.0, 2.0), vec2(4.0, -2.0)]
    } else {
        [vec2(-2.0, -4.0), vec2(2.0, 0.0), vec2(-2.0, 4.0)]
    };
    let stroke = Stroke::new(1.5, color);
    painter.line_segment([c + pts[0], c + pts[1]], stroke);
    painter.line_segment([c + pts[1], c + pts[2]], stroke);
}

/// Faixa e formato de um [`value_slider`].
#[derive(Debug, Clone)]
pub struct SliderSpec<'a> {
    pub range: std::ops::RangeInclusive<f32>,
    pub suffix: &'a str,
    pub decimals: usize,
}

impl<'a> SliderSpec<'a> {
    pub fn new(range: std::ops::RangeInclusive<f32>, suffix: &'a str, decimals: usize) -> Self {
        Self {
            range,
            suffix,
            decimals,
        }
    }
}

fn disclosure_id(id: impl std::hash::Hash + std::fmt::Debug) -> Id {
    Id::NULL.with(("prismcast_disclosure", id))
}

/// Abre por código um trecho de [`ListGroup::disclosure`] (atalhos e capturas de tela).
pub fn open_disclosure(ctx: &Context, id: impl std::hash::Hash + std::fmt::Debug) {
    ctx.data_mut(|d| d.insert_temp(disclosure_id(id), true));
}

/// Slider + campo numérico numa linha só, para uma área da direita para a esquerda. Devolve
/// (mudou nesta rodada, deve gravar nesta rodada).
pub fn value_slider(ui: &mut Ui, value: &mut f32, spec: SliderSpec<'_>) -> (bool, bool) {
    const FIELD_W: f32 = 92.0;
    let span = spec.range.end() - spec.range.start();
    let step = 10f32.powi(-(spec.decimals as i32));
    let field = ui.scope(|ui| {
        ui.style_mut().override_font_id = Some(num_font(ui, 12.0, FontWeight::Medium));
        ui.add_sized(
            vec2(FIELD_W, 26.0),
            egui::DragValue::new(value)
                .range(spec.range.clone())
                .speed((span / 400.0).max(step))
                .fixed_decimals(spec.decimals)
                .suffix(spec.suffix)
                .update_while_editing(false),
        )
    });
    let field = field.inner;
    let slider = ui
        .allocate_ui_with_layout(
            vec2(ui.available_width(), 20.0),
            Layout::left_to_right(Align::Center),
            |ui| ui.add(egui_prismglass::GlassSlider::new(value, spec.range.clone())),
        )
        .inner;
    if slider.changed() {
        *value = (*value / step).round() * step;
    }
    let changed = field.changed() || slider.changed();
    let commit = field.drag_stopped()
        || slider.drag_stopped()
        || (changed && !field.dragged() && !slider.dragged());
    (changed, commit)
}

impl ListGroup {
    fn separator(&mut self, ui: &mut Ui) {
        if self.count > 0 {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
            ui.painter()
                .hline(rect.x_range(), rect.top(), Stroke::new(1.0, self.p.line));
        }
        self.count += 1;
    }

    /// Linha de altura mínima 52: título 13.5/500 + descrição `fg_3` 12 à esquerda, controles à direita.
    pub fn row(
        &mut self,
        ui: &mut Ui,
        title: &str,
        desc: Option<&str>,
        controls: impl FnOnce(&mut Ui),
    ) {
        self.row_inner(ui, 0.0, |_ui| {}, title, desc, controls);
    }

    /// Como `row`, com um selo de 32 px à esquerda (`lead`).
    pub fn row_lead(
        &mut self,
        ui: &mut Ui,
        lead: impl FnOnce(&mut Ui),
        title: &str,
        desc: Option<&str>,
        controls: impl FnOnce(&mut Ui),
    ) {
        self.row_inner(ui, 32.0, lead, title, desc, controls);
    }

    /// Divide a linha em duas áreas fixas: os controles ocupam a faixa da direita (260 px), e o
    /// selo e o texto ocupam o resto, com altura cheia para centralizar na vertical.
    fn row_inner(
        &mut self,
        ui: &mut Ui,
        lead_w: f32,
        lead: impl FnOnce(&mut Ui),
        title: &str,
        desc: Option<&str>,
        controls: impl FnOnce(&mut Ui),
    ) {
        const CONTROLS_W: f32 = 260.0;
        self.separator(ui);
        let p = self.p;
        let width = ui.available_width();
        let (row, _) = ui.allocate_exact_size(vec2(width, 52.0), Sense::hover());
        let split = (row.right() - CONTROLS_W).max(row.left() + 160.0);
        let left_rect = Rect::from_min_max(row.min, pos2(split, row.bottom()));
        let right_rect = Rect::from_min_max(pos2(split, row.top()), row.max);

        let mut right = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        right.spacing_mut().item_spacing.x = 10.0;
        controls(&mut right);

        let mut left = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(left_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        left.spacing_mut().item_spacing.x = 12.0;
        if lead_w > 0.0 {
            left.allocate_ui_with_layout(
                vec2(lead_w, 52.0),
                Layout::left_to_right(Align::Center),
                lead,
            );
        }
        left.with_layout(Layout::top_down(Align::LEFT), |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.set_max_width(ui.available_width());
            // Centraliza o bloco de texto na altura da linha (52 px).
            let block_h: f32 = if desc.is_some() { 34.0 } else { 18.0 };
            ui.add_space(((52.0 - block_h) * 0.5).max(0.0));
            ui.add(egui::Label::new(text(ui, title, 13.5, FontWeight::Medium, p.fg)).truncate());
            if let Some(desc) = desc {
                ui.add(
                    egui::Label::new(text(ui, desc, 12.0, FontWeight::Regular, p.fg_3)).truncate(),
                );
            }
        });
    }

    /// Linha com slider e campo numérico (dá para arrastar ou digitar o valor exato). A tela
    /// acompanha o arraste; devolve `true` só quando o valor deve ser gravado (ao soltar, num clique
    /// ou ao terminar de digitar).
    pub fn slider_row(
        &mut self,
        ui: &mut Ui,
        title: &str,
        desc: Option<&str>,
        value: &mut f32,
        spec: SliderSpec<'_>,
    ) -> bool {
        let mut commit = false;
        self.row(ui, title, desc, |ui| {
            commit = value_slider(ui, value, spec).1
        });
        commit
    }

    /// Linha que abre e fecha um trecho do grupo (seta à direita). Devolve `true` se está aberto.
    pub fn disclosure(
        &mut self,
        ui: &mut Ui,
        id: impl std::hash::Hash + std::fmt::Debug,
        title: &str,
        desc: Option<&str>,
    ) -> bool {
        let id = disclosure_id(id);
        let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
        let top = ui.cursor().top();
        let icon_open = open;
        let p = self.p;
        self.row(ui, title, desc, |ui| {
            let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
            paint_chevron(ui.painter(), r, icon_open, p.fg_3);
        });
        let rect = Rect::from_min_max(
            pos2(ui.min_rect().left(), top),
            pos2(ui.min_rect().right(), ui.cursor().top()),
        );
        let resp = ui
            .interact(rect, id.with("hit"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, title));
        if resp.clicked() {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        open
    }

    /// Bloco de largura total dentro do grupo (sliders, cartões, listas aninhadas).
    pub fn block(&mut self, ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
        self.separator(ui);
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            add(ui);
        });
        ui.add_space(12.0);
    }
}

/// Toggle no estilo novo (SPEC §2): 30×18, desligado `ink_4` com bola `fg_2`, ligado `fg` com bola preta.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let p = pal(ui);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(30.0, 18.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let t = ui.ctx().animate_bool_with_time(resp.id, *on, 0.15);
        let track = if *on { p.fg } else { p.ink_4 };
        ui.painter().rect_filled(rect, CornerRadius::same(9), track);
        let knob = if *on { p.black } else { p.fg_2 };
        ui.painter().circle_filled(
            pos2(rect.left() + 9.0 + 12.0 * t, rect.center().y),
            7.0,
            knob,
        );
    }
    resp
}

/// Segmentado (SPEC §2): fundo `ink_1`, borda `line`, altura 26; ativo `ink_4` + `fg`, inativo `fg_3`.
/// A resposta tem `changed()` quando a seleção muda.
pub fn segmented_choice(ui: &mut Ui, selected: &mut usize, labels: &[&str]) -> Response {
    let p = pal(ui);
    let font = font(ui, 12.0, FontWeight::Medium);
    let widths: Vec<f32> = labels
        .iter()
        .map(|l| {
            ui.painter()
                .layout_no_wrap((*l).to_owned(), font.clone(), p.fg)
                .size()
                .x
                + 24.0
        })
        .collect();
    let total: f32 = widths.iter().sum::<f32>() + 4.0;
    let (rect, mut resp) = ui.allocate_exact_size(vec2(total, 26.0), Sense::hover());
    let base = ui.next_auto_id();
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), p.ink_1);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, p.line),
            StrokeKind::Inside,
        );
    }
    let mut x = rect.left() + 2.0;
    for (i, label) in labels.iter().enumerate() {
        let w = widths[i];
        let seg = Rect::from_min_size(pos2(x, rect.top() + 2.0), vec2(w, rect.height() - 4.0));
        let r = ui.interact(seg, base.with(i), Sense::click());
        if r.clicked() && *selected != i {
            *selected = i;
            resp.mark_changed();
        }
        if r.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let on = *selected == i;
        if ui.is_rect_visible(seg) {
            if on {
                ui.painter()
                    .rect_filled(seg, CornerRadius::same(6), p.ink_4);
            }
            let col = if on {
                p.fg
            } else if r.hovered() {
                p.fg_2
            } else {
                p.fg_3
            };
            ui.painter().text(
                seg.center(),
                Align2::CENTER_CENTER,
                *label,
                font.clone(),
                col,
            );
        }
        x += w;
    }
    resp
}

/// Cartão de escolha com miniatura 16:10 (tema, primeiro uso). Selecionado: contorno 2 px `fg`.
pub fn choice_card(
    ui: &mut Ui,
    label: &str,
    selected: bool,
    width: f32,
    paint: impl FnOnce(&Painter, Rect),
) -> Response {
    let p = pal(ui);
    let h = width * 10.0 / 16.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h + 30.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        let thumb = Rect::from_min_size(rect.min, vec2(width, h));
        paint(ui.painter(), thumb);
        let stroke = if selected {
            Stroke::new(2.0, p.fg)
        } else {
            Stroke::new(1.0, p.line_2)
        };
        ui.painter()
            .rect_stroke(thumb, CornerRadius::same(9), stroke, StrokeKind::Inside);
        let label_font = font(ui, 12.5, FontWeight::Medium);
        ui.painter().text(
            pos2(rect.left() + 2.0, thumb.bottom() + 14.0),
            Align2::LEFT_CENTER,
            label,
            label_font,
            if selected { p.fg } else { p.fg_2 },
        );
    }
    resp
}

/// Selo de plataforma (SPEC §3.5): quadrado 32 px `ink_3`, letra e ponto de 9 px da cor da marca.
pub fn platform_badge(ui: &mut Ui, letter: &str, dot: Option<Color32>, muted: bool) {
    let p = pal(ui);
    let letter_font = font(ui, 12.0, FontWeight::Semibold);
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(32.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(9), p.ink_3);
    painter.rect_stroke(
        rect,
        CornerRadius::same(9),
        Stroke::new(1.0, p.line),
        StrokeKind::Inside,
    );
    let col = if muted { p.fg_3 } else { p.fg };
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        letter,
        letter_font,
        col,
    );
    if let Some(c) = dot {
        let center = pos2(rect.right() - 1.0, rect.bottom() - 1.0);
        painter.circle_filled(center, 4.5, c);
        painter.circle_stroke(center, 4.5, Stroke::new(1.5, p.ink_1));
    }
}

/// Pinta só os primeiros `stops` tons do espectro (2..=6), da esquerda para a direita, em `rect`.
/// Usado no progresso do primeiro uso: o trecho aceso cresce passo a passo.
pub fn paint_spectrum_span(painter: &Painter, rect: Rect, stops: usize) {
    let n = stops.clamp(2, SPECTRUM.len());
    let mut mesh = Mesh::default();
    for (i, col) in SPECTRUM.iter().enumerate().take(n) {
        let f = i as f32 / (n - 1) as f32;
        let x = rect.left() + rect.width() * f;
        mesh.colored_vertex(pos2(x, rect.top()), *col);
        mesh.colored_vertex(pos2(x, rect.bottom()), *col);
        if i > 0 {
            let b = mesh.vertices.len() as u32;
            mesh.add_triangle(b - 4, b - 3, b - 2);
            mesh.add_triangle(b - 3, b - 1, b - 2);
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// Item de navegação de Ajustes (coluna de categorias): 30 px, ícone 15 e rótulo 13.
/// Ativo: fundo `ink_3`, texto e ícone `fg`.
pub fn nav_item(ui: &mut Ui, icon: Icon, label: &str, active: bool) -> Response {
    let p = pal(ui);
    let label_font = font(ui, 13.0, FontWeight::Medium);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if ui.is_rect_visible(rect) {
        if active {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), p.ink_3);
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), p.ink_1);
        }
        let icon_col = if active { p.fg } else { p.fg_3 };
        paint_icon(
            ui.painter(),
            Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), Vec2::splat(15.0)),
            icon,
            icon_col,
        );
        ui.painter().text(
            pos2(rect.left() + 34.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            label_font,
            if active { p.fg } else { p.fg_2 },
        );
    }
    resp
}

/// Campo de busca de altura 28 (fundo `ink_1`, borda `line`, lupa à esquerda).
pub fn search_field(ui: &mut Ui, value: &mut String, hint: &str) {
    let p = pal(ui);
    Frame::NONE
        .fill(p.ink_1)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(10, 0))
        .show(ui, |ui| {
            ui.set_height(28.0);
            ui.set_width(ui.available_width());
            ui.horizontal_centered(|ui| {
                icon(ui, Icon::Search, 13.0, p.fg_3);
                ui.add(
                    egui::TextEdit::singleline(value)
                        .frame(Frame::NONE)
                        .hint_text(hint)
                        .margin(Margin::ZERO)
                        .min_size(vec2(0.0, 28.0))
                        .align(egui::Align2::LEFT_CENTER)
                        .desired_width(f32::INFINITY)
                        .text_color(p.fg),
                );
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_presets_build_expected_materials() {
        for preset in UiThemePreset::ALL {
            let appearance = UiAppearanceSettings {
                preset,
                ..Default::default()
            };
            let theme = build_prism_theme(&appearance);
            assert!(!theme.name.is_empty());
            assert_eq!(
                theme.mode == ThemeMode::Dark,
                preset.is_dark(),
                "{preset:?}"
            );
            assert_eq!(
                theme.surface_style.is_prism(),
                preset.is_prism(),
                "{preset:?}"
            );
            match preset {
                UiThemePreset::PrismGlassDark | UiThemePreset::PrismGlassLight => {
                    assert_eq!(theme.surface_style, SurfaceStyle::Frosted);
                }
                UiThemePreset::Black
                | UiThemePreset::White
                | UiThemePreset::PrismCarbon
                | UiThemePreset::PrismDark
                | UiThemePreset::PrismLight => {
                    assert_eq!(theme.surface_style, SurfaceStyle::Layered);
                }
                UiThemePreset::MinimalDark | UiThemePreset::MinimalLight => {
                    assert_eq!(theme.surface_style, SurfaceStyle::Minimal);
                }
                _ => assert_eq!(theme.surface_style, SurfaceStyle::Glass),
            }
        }
    }

    #[test]
    fn carbon_keeps_content_solid_and_sidebar_glass() {
        let t = prism_carbon_theme();
        assert_eq!(t.panel_surface().tint.a(), 255);
        assert_eq!(t.surface(GlassElevation::Elevated).blur_radius, 0.0);
        assert!(t.sidebar_surface().blur_radius > 0.0);
        assert_eq!(t.neutrals, CARBON_NEUTRALS);
    }

    #[test]
    fn selection_color_is_neutral_foreground() {
        // A seleção é sempre o `fg` do tema, mesmo com acento colorido (ex.: Ruby).
        for preset in [UiThemePreset::Black, UiThemePreset::White] {
            for accent in UiAccent::ALL {
                let t = build_prism_theme(&UiAppearanceSettings {
                    preset,
                    accent,
                    ..Default::default()
                });
                let sel = selection_color(&t);
                assert_eq!(
                    sel,
                    palette_for(preset.is_dark()).fg,
                    "{preset:?} {accent:?}"
                );
                assert!(!accent_is_tally_like(sel));
            }
        }
        assert!(accent_is_tally_like(TALLY));
        assert!(!accent_is_tally_like(Color32::from_rgb(76, 82, 98)));
    }

    #[test]
    fn monochrome_presets_have_flat_tokens_and_white_accent() {
        for preset in [UiThemePreset::Black, UiThemePreset::White] {
            let t = build_prism_theme(&UiAppearanceSettings {
                preset,
                accent: UiAccent::Ruby,
                ..Default::default()
            });
            let p = palette_for(preset.is_dark());
            assert_eq!(t.palette.accent, p.fg, "{preset:?}");
            assert_eq!(t.palette.canvas, p.black, "{preset:?}");
            assert_eq!(t.radius.md, 8.0);
            assert_eq!(t.radius.xl, 16.0);
            // Sem especular e sem brilho nas superfícies sólidas.
            assert_eq!(t.surface_card.blur_radius, 0.0);
            assert_eq!(t.surface_card.specular_top, Color32::TRANSPARENT);
            // Camadas flutuantes sólidas: nada do palco aparece atrás do texto.
            assert_eq!(t.surface_floating.blur_radius, 0.0);
            assert_eq!(t.surface_floating.tint.a(), 255);
        }
        assert_eq!(base_theme(UiThemePreset::Black).name, "Escuro");
        assert_eq!(base_theme(UiThemePreset::White).name, "Claro");
    }

    #[test]
    fn accents_apply_to_every_preset() {
        for preset in UiThemePreset::ALL {
            for accent in UiAccent::ALL {
                let t = build_prism_theme(&UiAppearanceSettings {
                    preset,
                    accent,
                    ..Default::default()
                });
                if is_monochrome(preset) {
                    // Escuro/Claro ignoram o acento escolhido.
                    assert_eq!(t.palette.accent, palette_for(preset.is_dark()).fg);
                    continue;
                }
                if accent == UiAccent::Signal {
                    let expected = if preset.is_dark() {
                        SPEC_TEAL
                    } else {
                        Color32::from_rgb(10, 122, 108)
                    };
                    assert_eq!(t.palette.accent, expected);
                }
                assert!(t.palette.accent.a() == 255);
            }
        }
    }

    #[test]
    fn apply_prismcast_theme_installs_theme_and_fonts() {
        let ctx = Context::default();
        let appearance = UiAppearanceSettings {
            preset: UiThemePreset::PrismCarbon,
            glass_opacity: 1.2,
            specular_intensity: 1.35,
            radius_scale: 1.1,
            ..Default::default()
        };
        let applied = apply_prismcast_theme(&ctx, &appearance);
        let read_back = ctx.prism_theme();
        assert_eq!(applied.name, "Prism Carbon");
        assert_eq!(read_back.name, "Prism Carbon");
        assert!(egui_prismglass::fonts_installed(&ctx));
        assert!((read_back.radius_scale - 1.1).abs() < 1e-4);
    }

    /// Popups, combos, itens de menu e janelas em vidro desenham sem panicar em todos os presets,
    /// e toda camada flutuante é sólida, em qualquer tema e com qualquer opacidade de vidro salva.
    #[test]
    fn glass_popups_menus_and_windows_render() {
        for preset in [
            UiThemePreset::Black,
            UiThemePreset::White,
            UiThemePreset::PrismCarbon,
            UiThemePreset::PrismGlassDark,
            UiThemePreset::PrismGlassLight,
            UiThemePreset::MinimalDark,
        ] {
            let ctx = Context::default();
            let appearance = UiAppearanceSettings {
                preset,
                glass_opacity: 0.45,
                ..Default::default()
            };
            let theme = apply_prismcast_theme(&ctx, &appearance);
            assert_eq!(
                ctx.global_style().visuals.window_fill.a(),
                255,
                "{preset:?}"
            );
            for kind in [GlassKind::Popup, GlassKind::Menu, GlassKind::Modal] {
                let t = glass_tokens(&theme, kind);
                for c in [t.tint, t.gradient_top, t.gradient_bottom] {
                    assert_eq!(c.a(), 255, "{preset:?} {kind:?}");
                }
            }
            let mut selected = 1usize;
            let mut combo_popup = None;
            for frame in 0..4 {
                if frame == 1 {
                    if let Some(id) = combo_popup {
                        egui::Popup::open_id(&ctx, id);
                    }
                }
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let combo = GlassCombo::from_id_salt("teste_combo")
                        .selected_text("Opção")
                        .width(120.0)
                        .show_ui(ui, |ui| {
                            for i in 0..3 {
                                ui.selectable_value(&mut selected, i, format!("Item {i}"));
                            }
                        });
                    combo_popup = Some(combo.response.id.with("popup"));
                    menu_item(
                        ui,
                        MenuItem::new("Painel")
                            .icon(Icon::Layers)
                            .shortcut("Ctrl P")
                            .switch(true),
                    );
                    menu_item(ui, MenuItem::new("Marcado").check(true).enabled(false));
                    menu_separator(ui);
                    glass_menu_button(ui, "Menu", Some(Icon::Plus), |ui| {
                        menu_item(ui, MenuItem::new("Dentro"));
                    });
                    glass_modal_scrim(ui.ctx(), "teste");
                    egui::Window::new("teste_janela")
                        .frame(glass_modal_frame(ui.ctx()))
                        .show(ui.ctx(), |ui| {
                            ui.label("Conteúdo");
                        });
                });
                assert!(!out.shapes.is_empty());
                out.textures_delta.clear();
            }
        }
    }

    /// O egui guarda uma posição para o cabeçalho da janela; o fundo tem que cobrir a janela toda.
    #[test]
    fn windows_paint_a_solid_background_under_the_whole_content() {
        fn collect(shape: &Shape, out: &mut Vec<(Rect, Color32)>) {
            match shape {
                Shape::Rect(r) => out.push((r.rect, r.fill)),
                Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                _ => {}
            }
        }
        for preset in UiThemePreset::ALL {
            let ctx = Context::default();
            apply_prismcast_theme(
                &ctx,
                &UiAppearanceSettings {
                    preset,
                    glass_opacity: 0.45,
                    ..Default::default()
                },
            );
            let mut fills = Vec::new();
            let mut window = Rect::NOTHING;
            for frame in 0..4 {
                // Um segundo por quadro: a animação de abertura já terminou no último.
                let input = egui::RawInput {
                    time: Some(f64::from(frame)),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    let shown = egui::Window::new("teste_fundo")
                        .default_size([300.0, 200.0])
                        .frame(glass_modal_frame(ui.ctx()))
                        .show(ui.ctx(), |ui| {
                            ui.set_min_size(vec2(300.0, 200.0));
                        });
                    window = shown.map_or(window, |w| w.response.rect);
                });
                fills.clear();
                for clipped in &out.shapes {
                    collect(&clipped.shape, &mut fills);
                }
                out.textures_delta.clear();
            }
            assert!(window.height() >= 200.0, "{preset:?}: {window:?}");
            assert!(
                fills
                    .iter()
                    .any(|(r, c)| c.a() == 255 && r.expand(2.0).contains_rect(window)),
                "{preset:?}: janela {window:?} sem fundo sólido: {fills:?}"
            );
        }
    }

    #[test]
    fn spectrum_helpers_emit_shapes_and_extreme_colors() {
        // Começo e fim do espectro cíclico, e os extremos do medidor por nível.
        assert_eq!(spectrum_cyclic(0.0), SPEC_RED);
        assert_eq!(meter_color(0.0), SPEC_GREEN);
        assert_eq!(meter_color(1.0), SPEC_RED);
        let ctx = Context::default();
        apply_prismcast_theme(&ctx, &UiAppearanceSettings::default());
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 2.0));
            paint_spectrum_rect(ui.painter(), rect, 0.25);
            paint_spectrum_stroke(ui.painter(), rect, 6.0, 0.5);
        });
        assert!(out.shapes.len() >= 2, "{}", out.shapes.len());
        out.textures_delta.clear();
    }

    #[test]
    fn move_item_reorders_both_directions() {
        let mut v = vec!['a', 'b', 'c', 'd'];
        move_item(&mut v, 0, 2);
        assert_eq!(v, ['b', 'c', 'a', 'd']);
        move_item(&mut v, 3, 0);
        assert_eq!(v, ['d', 'b', 'c', 'a']);
        move_item(&mut v, 9, 0);
        assert_eq!(v.len(), 4);
    }

    #[test]
    fn peak_hold_holds_then_decays() {
        let mut holds = std::collections::HashMap::new();
        assert_eq!(update_peak_hold(&mut holds, "a", -6.0), -6.0);
        // Leitura menor logo em seguida: mantém o pico.
        assert_eq!(update_peak_hold(&mut holds, "a", -30.0), -6.0);
        // Simula 2,5 s depois: 1 s de queda a 20 dB/s.
        holds.get_mut("a").unwrap().at -= std::time::Duration::from_millis(2_500);
        let v = update_peak_hold(&mut holds, "a", -50.0);
        assert!((v + 26.0).abs() < 0.2, "{v}");
        assert_eq!(format_lufs(Some(-14.04)), "-14.0");
        assert_eq!(format_lufs(None), "—");
    }

    #[test]
    fn hms_formatting() {
        assert_eq!(format_hms(0), "00:00");
        assert_eq!(format_hms(65), "01:05");
        assert_eq!(format_hms(3_725), "01:02:05");
    }
}

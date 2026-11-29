//! Fontes de texto (`SourceType::TextSource`): rasterização de texto em quadros BGRA.
//!
//! O texto (fixo em `settings.text` ou lido de `extra["textFile"]`, ver `media_source`) é
//! desenhado em um quadro BGRA de alfa reto com fundo transparente. O quadro é publicado no
//! `CaptureManager` sob `text:{item_id}` e segue o mesmo caminho dos demais itens: o
//! compositor o escala pela caixa do item, como o "Texto (GDI+/FreeType)" do OBS.
//!
//! Opções em `extra` (chaves camelCase; ausentes = padrão):
//! - `fontPath`: arquivo `.ttf`/`.otf`/`.ttc` escolhido pelo usuário. Ausente ou ilegível usa a
//!   fonte padrão embutida (Ubuntu Light, da egui).
//! - `textOpacity` (0–1), `backgroundColor` (`#rrggbb`, ausente = sem fundo),
//!   `backgroundOpacity` (0–1) e `padding` (px entre o texto e a borda do fundo).
//! - `outlineColor` e `outlineWidth` (px, 0 = sem contorno, máximo 16).
//! - `shadowColor`, `shadowX` e `shadowY` (px; sem sombra quando ambos os deslocamentos são 0).
//! - `align` (`left`/`center`/`right`) e `valign` (`top`/`middle`/`bottom`).
//! - `lineSpacing` (multiplicador da altura de linha, padrão 1.0).
//! - `wrapWidth` (px; 0 = sem quebra de linha). Com `ellipsis: true`, linhas mais largas são
//!   cortadas com reticências em vez de quebradas.
//! - `frameHeight` (px; 0 = altura automática): altura da caixa usada no alinhamento vertical.
//!
//! Negrito e itálico não são aplicados: o rasterizador não sintetiza estilos, então o estilo
//! vem do próprio arquivo escolhido em `fontPath`.
//!
//! Desempenho: os glifos são rasterizados uma vez por (fonte, tamanho) e ficam em cache. Um
//! quadro só é recomputado quando o `TextStyle` resolvido muda (texto, arquivo ou opções).

use crate::capture::CaptureManager;
use crate::protocol::SourceSettings;
use fontdue::{Font, FontSettings, Metrics};
use serde_json::Value;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

/// Prefixo das chaves de `CaptureManager` publicadas pelas fontes de texto.
pub const TEXT_CAPTURE_PREFIX: &str = "text:";

/// Limite de cada dimensão do quadro de texto (pixels).
const MAX_FRAME_DIM: usize = 4096;
/// Quantidade de glifos rasterizados mantidos em cache antes de uma limpeza.
const GLYPH_CACHE_LIMIT: usize = 8192;
/// Tamanho padrão do texto quando `fontSize` não existe.
const DEFAULT_FONT_PX: f32 = 48.0;
/// Cor padrão do texto (mesma cor criada para novas fontes de texto).
const DEFAULT_COLOR: [u8; 4] = [0xf1, 0xed, 0xe4, 0xff];

/// Chave de captura de uma fonte de texto.
pub fn text_capture_key(item_id: &str) -> String {
    format!("{TEXT_CAPTURE_PREFIX}{item_id}")
}

/// Alinhamento horizontal das linhas dentro da caixa do texto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

/// Alinhamento vertical do bloco de linhas dentro da altura da caixa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextVAlign {
    Top,
    Middle,
    Bottom,
}

/// Entrada completa do desenho de um texto. Dois estilos iguais geram o mesmo quadro.
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    pub text: String,
    pub font_path: Option<String>,
    pub size: f32,
    pub color: [u8; 4],
    pub opacity: f32,
    /// Cor do fundo; o alfa já incorpora `backgroundOpacity`.
    pub background: Option<[u8; 4]>,
    pub padding: u32,
    /// Cor e largura (px) do contorno.
    pub outline: Option<([u8; 4], f32)>,
    /// Cor e deslocamento (px) da sombra.
    pub shadow: Option<([u8; 4], i32, i32)>,
    pub align: TextAlign,
    pub valign: TextVAlign,
    pub line_spacing: f32,
    pub wrap_width: u32,
    pub ellipsis: bool,
    pub frame_height: u32,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            text: String::new(),
            font_path: None,
            size: DEFAULT_FONT_PX,
            color: DEFAULT_COLOR,
            opacity: 1.0,
            background: None,
            padding: 0,
            outline: None,
            shadow: None,
            align: TextAlign::Left,
            valign: TextVAlign::Top,
            line_spacing: 1.0,
            wrap_width: 0,
            ellipsis: false,
            frame_height: 0,
        }
    }
}

impl TextStyle {
    /// Resolve o estilo a partir das configurações da fonte. `file_text` é o conteúdo de
    /// `textFile` quando o arquivo foi lido com sucesso; senão vale `settings.text`.
    pub fn from_settings(settings: &SourceSettings, file_text: Option<&str>) -> Self {
        let extra = &settings.extra;
        let text = file_text
            .map(str::to_string)
            .or_else(|| settings.text.clone())
            .unwrap_or_default();
        let font_path = extra_str(extra, "fontPath").map(str::to_string);
        let size = settings
            .font_size
            .map(|s| s as f32)
            .unwrap_or(DEFAULT_FONT_PX)
            .clamp(4.0, 400.0);
        let color = settings
            .color
            .as_deref()
            .and_then(parse_rgba)
            .unwrap_or(DEFAULT_COLOR);
        let opacity = extra_f32(extra, "textOpacity")
            .unwrap_or(1.0)
            .clamp(0.0, 1.0);
        let background = extra_str(extra, "backgroundColor")
            .and_then(parse_rgba)
            .map(|[r, g, b, _]| {
                let a = extra_f32(extra, "backgroundOpacity").unwrap_or(1.0);
                [r, g, b, alpha_byte(a)]
            });
        let padding = extra_f32(extra, "padding").unwrap_or(0.0).clamp(0.0, 512.0) as u32;
        let outline_w = extra_f32(extra, "outlineWidth")
            .unwrap_or(0.0)
            .clamp(0.0, 16.0);
        let outline = (outline_w > 0.0).then(|| {
            let color = extra_str(extra, "outlineColor")
                .and_then(parse_rgba)
                .unwrap_or([0, 0, 0, 255]);
            (color, outline_w)
        });
        let dx = extra_f32(extra, "shadowX").unwrap_or(0.0).round() as i32;
        let dy = extra_f32(extra, "shadowY").unwrap_or(0.0).round() as i32;
        let shadow = (dx != 0 || dy != 0).then(|| {
            let color = extra_str(extra, "shadowColor")
                .and_then(parse_rgba)
                .unwrap_or([0, 0, 0, 255]);
            (color, dx.clamp(-256, 256), dy.clamp(-256, 256))
        });
        let align = match extra_str(extra, "align") {
            Some("center") => TextAlign::Center,
            Some("right") => TextAlign::Right,
            _ => TextAlign::Left,
        };
        let valign = match extra_str(extra, "valign") {
            Some("middle") => TextVAlign::Middle,
            Some("bottom") => TextVAlign::Bottom,
            _ => TextVAlign::Top,
        };
        let line_spacing = extra_f32(extra, "lineSpacing")
            .unwrap_or(1.0)
            .clamp(0.5, 4.0);
        let wrap_width = extra_f32(extra, "wrapWidth")
            .unwrap_or(0.0)
            .clamp(0.0, MAX_FRAME_DIM as f32) as u32;
        let ellipsis = extra
            .get("ellipsis")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let frame_height = extra_f32(extra, "frameHeight")
            .unwrap_or(0.0)
            .clamp(0.0, MAX_FRAME_DIM as f32) as u32;
        Self {
            text,
            font_path,
            size,
            color: [color[0], color[1], color[2], color[3]],
            opacity,
            background,
            padding,
            outline,
            shadow,
            align,
            valign,
            line_spacing,
            wrap_width,
            ellipsis,
            frame_height,
        }
    }
}

fn extra_str<'a>(extra: &'a HashMap<String, Value>, key: &str) -> Option<&'a str> {
    extra
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn extra_f32(extra: &HashMap<String, Value>, key: &str) -> Option<f32> {
    extra.get(key).and_then(Value::as_f64).map(|v| v as f32)
}

fn alpha_byte(a: f32) -> u8 {
    (a.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Converte `#rgb`, `#rrggbb` ou `#rrggbbaa` em RGBA reto.
pub fn parse_rgba(hex: &str) -> Option<[u8; 4]> {
    let s = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
    let byte = |i: usize| u8::from_str_radix(s.get(i..i + 2)?, 16).ok();
    match s.len() {
        3 => {
            let nib = |i: usize| {
                u8::from_str_radix(s.get(i..i + 1)?, 16)
                    .ok()
                    .map(|v| v * 17)
            };
            Some([nib(0)?, nib(1)?, nib(2)?, 255])
        }
        6 => Some([byte(0)?, byte(2)?, byte(4)?, 255]),
        8 => Some([byte(0)?, byte(2)?, byte(4)?, byte(6)?]),
        _ => None,
    }
}

/// Fontes carregadas (por caminho) e a fonte padrão embutida.
struct FontStore {
    files: HashMap<String, Option<Arc<Font>>>,
    default: Arc<Font>,
}

impl FontStore {
    fn new() -> Self {
        // Fonte embutida no binário: se estiver corrompida, o build inteiro já estaria quebrado.
        let default = Font::from_bytes(epaint_default_fonts::UBUNTU_LIGHT, FontSettings::default())
            .expect("fonte padrão embutida (Ubuntu Light) inválida");
        Self {
            files: HashMap::new(),
            default: Arc::new(default),
        }
    }

    /// Devolve `(id, fonte)`. Caminho ilegível cai na fonte padrão, sem erro para o usuário.
    fn resolve(&mut self, path: Option<&str>) -> (u64, Arc<Font>) {
        let Some(path) = path else {
            return (0, self.default.clone());
        };
        let entry = self.files.entry(path.to_string()).or_insert_with(|| {
            std::fs::read(path)
                .ok()
                .and_then(|bytes| Font::from_bytes(bytes, FontSettings::default()).ok())
                .map(Arc::new)
        });
        match entry {
            Some(font) => (font_id(path), font.clone()),
            None => (0, self.default.clone()),
        }
    }
}

fn font_id(path: &str) -> u64 {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    h.finish() | 1
}

/// Desenhador de texto: fontes, cache de glifos e composição do quadro.
pub struct TextRenderer {
    fonts: FontStore,
    glyphs: HashMap<(u64, u16, u32), Arc<(Metrics, Vec<u8>)>>,
}

impl Default for TextRenderer {
    fn default() -> Self {
        Self::new()
    }
}

/// Quadro renderizado: largura, altura e pixels BGRA de alfa reto.
pub type RenderedText = (u32, u32, Vec<u8>);

impl TextRenderer {
    pub fn new() -> Self {
        Self {
            fonts: FontStore::new(),
            glyphs: HashMap::new(),
        }
    }

    /// Quantidade de glifos em cache (diagnóstico e testes).
    pub fn cached_glyphs(&self) -> usize {
        self.glyphs.len()
    }

    /// Rasteriza o estilo. Devolve `None` quando não há nada a desenhar (texto vazio sem fundo).
    pub fn render(&mut self, style: &TextStyle) -> Option<RenderedText> {
        let (font_id, font) = self.fonts.resolve(style.font_path.as_deref());
        let px = style.size;
        let lm = font.horizontal_line_metrics(px);
        let ascent = lm.map(|m| m.ascent).unwrap_or(px * 0.8);
        let line_h =
            (lm.map(|m| m.new_line_size).unwrap_or(px * 1.2) * style.line_spacing).max(1.0);

        let wrap = (style.wrap_width > 0).then_some(style.wrap_width as f32);
        let lines = layout_lines(&font, px, &style.text, wrap, style.ellipsis);
        let has_ink = lines.iter().any(|l| !l.trim().is_empty());
        if !has_ink && style.background.is_none() {
            return None;
        }

        let widths: Vec<f32> = lines.iter().map(|l| measure(&font, px, l)).collect();
        let text_w = widths.iter().copied().fold(0.0_f32, f32::max);
        let box_w = wrap.map_or(text_w, |w| w.max(text_w)).ceil();
        let block_h = lines.len() as f32 * line_h;
        let box_h = if style.frame_height > 0 {
            style.frame_height as f32
        } else {
            block_h
        };
        let valign_off = match style.valign {
            TextVAlign::Top => 0.0,
            TextVAlign::Middle => (box_h - block_h) * 0.5,
            TextVAlign::Bottom => box_h - block_h,
        };

        // Margens: padding + contorno, e deslocamento da sombra (que pode sair da caixa).
        let outline_px = style.outline.map_or(0, |(_, w)| w.ceil() as usize);
        let pad = style.padding as usize + outline_px;
        let (sx, sy) = style.shadow.map_or((0, 0), |(_, x, y)| (x, y));
        let width = (box_w as usize + 2 * pad + sx.unsigned_abs() as usize).clamp(1, MAX_FRAME_DIM);
        let height =
            (box_h.ceil() as usize + 2 * pad + sy.unsigned_abs() as usize).clamp(1, MAX_FRAME_DIM);
        let ox = pad as i32 + (-sx).max(0);
        let oy = pad as i32 + (-sy).max(0);

        // Cobertura do texto (máximo entre glifos sobrepostos).
        let mut cov = vec![0.0_f32; width * height];
        for (i, line) in lines.iter().enumerate() {
            let line_x = match style.align {
                TextAlign::Left => 0.0,
                TextAlign::Center => (box_w - widths[i]) * 0.5,
                TextAlign::Right => box_w - widths[i],
            };
            let base = (oy as f32 + valign_off + i as f32 * line_h + ascent).round() as i32;
            let mut pen = 0.0_f32;
            let mut prev: Option<char> = None;
            for c in line.chars() {
                if let Some(p) = prev {
                    pen += font.horizontal_kern(p, c, px).unwrap_or(0.0);
                }
                let index = font.lookup_glyph_index(c);
                let glyph = self.glyph(font_id, &font, index, px);
                let (m, bitmap) = (&glyph.0, &glyph.1);
                let gx = (ox as f32 + line_x + pen).round() as i32 + m.xmin;
                let gy = base - (m.ymin + m.height as i32);
                blit_coverage(&mut cov, width, height, gx, gy, m.width, m.height, bitmap);
                pen += m.advance_width;
                prev = Some(c);
            }
        }

        // Composição em premultiplicado: fundo, sombra, contorno e texto.
        let mut out = vec![[0.0_f32; 4]; width * height];
        if let Some([r, g, b, a]) = style.background {
            let layer = scaled(r, g, b, a, style.opacity);
            for px in out.iter_mut() {
                *px = over(*px, layer, 1.0);
            }
        }
        if let Some(([r, g, b, a], _, _)) = style.shadow {
            let layer = scaled(r, g, b, a, style.opacity);
            composite_shifted(&mut out, &cov, width, height, sx, sy, layer);
        }
        if let Some(([r, g, b, a], w)) = style.outline {
            let dil = dilate(&cov, width, height, w.ceil() as usize);
            composite_mask(&mut out, &dil, scaled(r, g, b, a, style.opacity));
        }
        let [r, g, b, a] = style.color;
        composite_mask(&mut out, &cov, scaled(r, g, b, a, style.opacity));

        Some((width as u32, height as u32, to_bgra(&out)))
    }

    fn glyph(&mut self, font_id: u64, font: &Font, index: u16, px: f32) -> Arc<(Metrics, Vec<u8>)> {
        let key = (font_id, index, px.to_bits());
        if let Some(hit) = self.glyphs.get(&key) {
            return hit.clone();
        }
        if self.glyphs.len() >= GLYPH_CACHE_LIMIT {
            self.glyphs.clear();
        }
        let raster = Arc::new(font.rasterize_indexed(index, px));
        self.glyphs.insert(key, raster.clone());
        raster
    }
}

fn measure(font: &Font, px: f32, s: &str) -> f32 {
    let mut w = 0.0_f32;
    let mut prev: Option<char> = None;
    for c in s.chars() {
        if let Some(p) = prev {
            w += font.horizontal_kern(p, c, px).unwrap_or(0.0);
        }
        w += font.metrics(c, px).advance_width;
        prev = Some(c);
    }
    w
}

/// Quebra o texto em linhas: parágrafos por `\n`, depois quebra por palavra ou reticências.
fn layout_lines(
    font: &Font,
    px: f32,
    text: &str,
    wrap: Option<f32>,
    ellipsis: bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let para = para.trim_end_matches('\r');
        match wrap {
            None => lines.push(para.to_string()),
            Some(max) if ellipsis => lines.push(truncate_ellipsis(font, px, para, max)),
            Some(max) => wrap_words(font, px, para, max, &mut lines),
        }
    }
    lines
}

fn truncate_ellipsis(font: &Font, px: f32, s: &str, max: f32) -> String {
    if measure(font, px, s) <= max {
        return s.to_string();
    }
    let mut chars: Vec<char> = s.chars().collect();
    while chars.pop().is_some() {
        let cand: String = chars.iter().collect::<String>() + "…";
        if measure(font, px, &cand) <= max {
            return cand;
        }
    }
    "…".to_string()
}

fn wrap_words(font: &Font, px: f32, para: &str, max: f32, out: &mut Vec<String>) {
    let mut cur = String::new();
    for word in para.split_inclusive(' ') {
        let cand = format!("{cur}{word}");
        if measure(font, px, cand.trim_end()) <= max {
            cur = cand;
            continue;
        }
        if !cur.trim().is_empty() {
            out.push(cur.trim_end().to_string());
            cur.clear();
        }
        // Palavra maior que a largura: quebra por caractere.
        for c in word.chars() {
            let mut cand = cur.clone();
            cand.push(c);
            if !cur.is_empty() && measure(font, px, cand.trim_end()) > max {
                out.push(cur.trim_end().to_string());
                cur = c.to_string();
            } else {
                cur = cand;
            }
        }
    }
    if !cur.trim().is_empty() || out.is_empty() {
        out.push(cur.trim_end().to_string());
    }
}

/// Copia a cobertura de um glifo para o mapa, com corte nas bordas do quadro.
#[allow(clippy::too_many_arguments)]
fn blit_coverage(
    cov: &mut [f32],
    width: usize,
    height: usize,
    gx: i32,
    gy: i32,
    gw: usize,
    gh: usize,
    bitmap: &[u8],
) {
    for row in 0..gh {
        let y = gy + row as i32;
        if y < 0 || y as usize >= height {
            continue;
        }
        for col in 0..gw {
            let x = gx + col as i32;
            if x < 0 || x as usize >= width {
                continue;
            }
            let v = bitmap[row * gw + col] as f32 / 255.0;
            let slot = &mut cov[y as usize * width + x as usize];
            if v > *slot {
                *slot = v;
            }
        }
    }
}

/// Dilatação por janela quadrada de raio `r` (separável: horizontal e depois vertical).
fn dilate(cov: &[f32], width: usize, height: usize, r: usize) -> Vec<f32> {
    if r == 0 {
        return cov.to_vec();
    }
    let mut tmp = vec![0.0_f32; cov.len()];
    for y in 0..height {
        let row = &cov[y * width..(y + 1) * width];
        for x in 0..width {
            let lo = x.saturating_sub(r);
            let hi = (x + r).min(width - 1);
            tmp[y * width + x] = row[lo..=hi].iter().copied().fold(0.0, f32::max);
        }
    }
    let mut out = vec![0.0_f32; cov.len()];
    for y in 0..height {
        let lo = y.saturating_sub(r);
        let hi = (y + r).min(height - 1);
        for x in 0..width {
            out[y * width + x] = (lo..=hi).map(|yy| tmp[yy * width + x]).fold(0.0, f32::max);
        }
    }
    out
}

/// Cor premultiplicada de uma camada (alfa = alfa da cor × opacidade do texto).
fn scaled(r: u8, g: u8, b: u8, a: u8, opacity: f32) -> [f32; 4] {
    let alpha = (a as f32 / 255.0) * opacity;
    [r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, alpha]
}

/// `src` sobre `dst` (premultiplicado), com `coverage` aplicada ao alfa da origem.
fn over(dst: [f32; 4], src: [f32; 4], coverage: f32) -> [f32; 4] {
    let a = src[3] * coverage;
    let inv = 1.0 - a;
    [
        src[0] * a + dst[0] * inv,
        src[1] * a + dst[1] * inv,
        src[2] * a + dst[2] * inv,
        a + dst[3] * inv,
    ]
}

fn composite_mask(out: &mut [[f32; 4]], mask: &[f32], layer: [f32; 4]) {
    for (px, &c) in out.iter_mut().zip(mask) {
        if c > 0.0 {
            *px = over(*px, layer, c);
        }
    }
}

fn composite_shifted(
    out: &mut [[f32; 4]],
    cov: &[f32],
    width: usize,
    height: usize,
    dx: i32,
    dy: i32,
    layer: [f32; 4],
) {
    for y in 0..height {
        let sy = y as i32 - dy;
        if sy < 0 || sy as usize >= height {
            continue;
        }
        for x in 0..width {
            let sx = x as i32 - dx;
            if sx < 0 || sx as usize >= width {
                continue;
            }
            let c = cov[sy as usize * width + sx as usize];
            if c > 0.0 {
                let i = y * width + x;
                out[i] = over(out[i], layer, c);
            }
        }
    }
}

/// Premultiplicado → BGRA de alfa reto.
fn to_bgra(px: &[[f32; 4]]) -> Vec<u8> {
    let mut bgra = Vec::with_capacity(px.len() * 4);
    for p in px {
        let a = p[3].clamp(0.0, 1.0);
        if a <= 0.0 {
            bgra.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let ch = |v: f32| ((v / a).clamp(0.0, 1.0) * 255.0).round() as u8;
        bgra.extend_from_slice(&[ch(p[2]), ch(p[1]), ch(p[0]), alpha_byte(a)]);
    }
    bgra
}

/// Entrada de uma fonte de texto no pump: configurações e texto lido do arquivo, se houver.
pub struct TextTarget<'a> {
    pub id: &'a str,
    pub settings: &'a SourceSettings,
    pub visible: bool,
    pub file_text: Option<&'a str>,
}

struct ItemState {
    style: TextStyle,
    published: bool,
}

/// Dono dos quadros de texto. Vive na thread do pump nativo, ao lado de `MediaRuntime`.
#[derive(Default)]
pub struct TextRuntime {
    renderer: TextRenderer,
    items: HashMap<String, ItemState>,
}

impl TextRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Re-renderiza só as fontes cujo estilo mudou (ou que voltaram a ficar visíveis sem
    /// quadro no `CaptureManager`). Devolve as chaves que devem sobreviver ao `prune`.
    pub fn tick(
        &mut self,
        targets: &[TextTarget<'_>],
        capture: &Arc<Mutex<CaptureManager>>,
        now_ms: u64,
    ) -> Vec<String> {
        // Um mesmo item pode estar em mais de uma cena ativa: vale se visível em alguma.
        let mut order: Vec<(&TextTarget<'_>, bool)> = Vec::new();
        let mut index: HashMap<&str, usize> = HashMap::new();
        for t in targets {
            match index.get(t.id) {
                Some(&i) => order[i].1 |= t.visible,
                None => {
                    index.insert(t.id, order.len());
                    order.push((t, t.visible));
                }
            }
        }

        let mut keep = Vec::new();
        for (t, visible) in &order {
            if !*visible {
                continue;
            }
            let key = text_capture_key(t.id);
            let style = TextStyle::from_settings(t.settings, t.file_text);
            let have_frame = capture
                .lock()
                .map(|cm| cm.get_frame(&key).is_some())
                .unwrap_or(false);
            let (unchanged, published) = self
                .items
                .get(t.id)
                .map_or((false, false), |s| (s.style == style, s.published));
            let needs_render = !unchanged || (published && !have_frame);
            if needs_render {
                let frame = self.renderer.render(&style);
                let published_now = frame.is_some();
                if let Some((w, h, bgra)) = frame {
                    if let Ok(mut cm) = capture.lock() {
                        let _ = cm.push_full_frame(&key, w, h, bgra, now_ms);
                    }
                }
                self.items.insert(
                    t.id.to_string(),
                    ItemState {
                        style,
                        published: published_now,
                    },
                );
            }
            if self.items.get(t.id).is_some_and(|s| s.published) {
                keep.push(key);
            }
        }

        self.items.retain(|id, _| index.contains_key(id.as_str()));
        keep
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn style(text: &str) -> TextStyle {
        TextStyle {
            text: text.to_string(),
            ..TextStyle::default()
        }
    }

    fn ink_bounds(w: u32, h: u32, bgra: &[u8]) -> Option<(u32, u32, u32, u32)> {
        let mut bounds: Option<(u32, u32, u32, u32)> = None;
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4 + 3) as usize;
                if bgra[i] > 0 {
                    bounds = Some(match bounds {
                        None => (x, y, x, y),
                        Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
                    });
                }
            }
        }
        bounds
    }

    #[test]
    fn renders_text_with_color_and_transparent_background() {
        let mut r = TextRenderer::new();
        let mut s = style("Olá");
        s.color = [255, 0, 0, 255];
        let (w, h, bgra) = r.render(&s).expect("texto desenhado");
        assert_eq!(bgra.len(), (w * h * 4) as usize);
        // Fundo transparente no canto.
        assert_eq!(bgra[3], 0);
        // Há pixels opacos, todos na cor vermelha (BGRA: B=0, G=0, R=255).
        let opaque: Vec<&[u8; 4]> = bgra
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[3] == 255)
            .collect();
        assert!(!opaque.is_empty());
        assert!(opaque.iter().all(|p| p[0] == 0 && p[1] == 0 && p[2] == 255));
    }

    #[test]
    fn empty_text_without_background_has_no_frame() {
        let mut r = TextRenderer::new();
        assert!(r.render(&style("")).is_none());
        assert!(r.render(&style("   ")).is_none());
        let mut with_bg = style("");
        with_bg.background = Some([0, 0, 0, 255]);
        assert!(r.render(&with_bg).is_some());
    }

    #[test]
    fn outline_widens_the_frame() {
        let mut r = TextRenderer::new();
        let plain = r.render(&style("Teste")).unwrap();
        let mut o = style("Teste");
        o.outline = Some(([0, 0, 0, 255], 4.0));
        let outlined = r.render(&o).unwrap();
        assert!(outlined.0 > plain.0);
        assert!(outlined.1 > plain.1);
        // O contorno ocupa mais pixels opacos que o texto sozinho.
        let count = |bgra: &[u8]| bgra.as_chunks::<4>().0.iter().filter(|p| p[3] > 0).count();
        assert!(count(&outlined.2) > count(&plain.2));
    }

    #[test]
    fn wrap_creates_more_lines_and_grows_height() {
        let mut r = TextRenderer::new();
        let single = r.render(&style("palavra palavra palavra palavra")).unwrap();
        let mut w = style("palavra palavra palavra palavra");
        w.wrap_width = 160;
        let wrapped = r.render(&w).unwrap();
        assert!(
            wrapped.1 > single.1 * 2 - 1,
            "altura {} vs {}",
            wrapped.1,
            single.1
        );
        assert!(wrapped.0 <= 160 + 2);
    }

    #[test]
    fn ellipsis_keeps_a_single_line_within_width() {
        let mut r = TextRenderer::new();
        let mut e = style("um texto bem longo que não cabe");
        e.wrap_width = 120;
        e.ellipsis = true;
        let (w, h, _) = r.render(&e).unwrap();
        let mut plain = style("um texto bem longo que não cabe");
        plain.wrap_width = 120;
        plain.ellipsis = false;
        let (_, wrapped_h, _) = r.render(&plain).unwrap();
        assert!(w <= 120 + 2);
        assert!(h < wrapped_h);
    }

    #[test]
    fn alignment_moves_shorter_lines() {
        let mut r = TextRenderer::new();
        let mut left = style("A\nWWWWWWWW");
        left.align = TextAlign::Left;
        let mut right = style("A\nWWWWWWWW");
        right.align = TextAlign::Right;
        let (w, h, lb) = r.render(&left).unwrap();
        let (_, _, rb) = r.render(&right).unwrap();
        let top_row_left = ink_bounds(w, h, &lb).unwrap().0;
        let top_row_right = ink_bounds(w, h, &rb).unwrap().0;
        assert!(top_row_right > top_row_left);
    }

    #[test]
    fn multiline_text_is_taller_than_one_line() {
        let mut r = TextRenderer::new();
        let one = r.render(&style("Linha")).unwrap();
        let two = r.render(&style("Linha\nLinha")).unwrap();
        assert!(two.1 > one.1);
    }

    #[test]
    fn unreadable_font_path_falls_back_to_default() {
        let mut r = TextRenderer::new();
        let mut s = style("Olá");
        s.font_path = Some("/caminho/que/nao/existe.ttf".to_string());
        assert!(r.render(&s).is_some());
    }

    #[test]
    fn style_from_settings_reads_camel_case_options() {
        let mut settings = SourceSettings {
            text: Some("Oi".to_string()),
            font_size: Some(30),
            color: Some("#00ff00".to_string()),
            ..Default::default()
        };
        settings.extra.insert("outlineWidth".to_string(), json!(3));
        settings.extra.insert("align".to_string(), json!("center"));
        settings.extra.insert("wrapWidth".to_string(), json!(300));
        let st = TextStyle::from_settings(&settings, None);
        assert_eq!(st.text, "Oi");
        assert_eq!(st.size, 30.0);
        assert_eq!(st.color, [0, 255, 0, 255]);
        assert_eq!(st.outline, Some(([0, 0, 0, 255], 3.0)));
        assert_eq!(st.align, TextAlign::Center);
        assert_eq!(st.wrap_width, 300);
        assert!(st.shadow.is_none());
        // Arquivo lido tem precedência sobre o texto fixo.
        let from_file = TextStyle::from_settings(&settings, Some("Do arquivo"));
        assert_eq!(from_file.text, "Do arquivo");
    }

    #[test]
    fn parses_hex_colors() {
        assert_eq!(parse_rgba("#fff"), Some([255, 255, 255, 255]));
        assert_eq!(parse_rgba("#10203080"), Some([0x10, 0x20, 0x30, 0x80]));
        assert_eq!(parse_rgba("#12"), None);
        assert_eq!(parse_rgba("zz0000"), None);
    }

    fn capture() -> Arc<Mutex<CaptureManager>> {
        Arc::new(Mutex::new(CaptureManager::new(30)))
    }

    #[test]
    fn unchanged_inputs_do_not_bump_frame_seq() {
        let settings = SourceSettings {
            text: Some("Relógio".to_string()),
            ..Default::default()
        };
        let cap = capture();
        let mut rt = TextRuntime::new();
        let key = text_capture_key("t1");
        let targets = [TextTarget {
            id: "t1",
            settings: &settings,
            visible: true,
            file_text: None,
        }];
        let keys = rt.tick(&targets, &cap, 1);
        assert_eq!(keys, vec![key.clone()]);
        let seq1 = cap.lock().unwrap().get_frame(&key).unwrap().seq;
        rt.tick(&targets, &cap, 2);
        rt.tick(&targets, &cap, 3);
        let seq2 = cap.lock().unwrap().get_frame(&key).unwrap().seq;
        assert_eq!(seq1, seq2);

        // Mudança de texto publica um quadro novo.
        let changed = SourceSettings {
            text: Some("Relógio 2".to_string()),
            ..Default::default()
        };
        let targets2 = [TextTarget {
            id: "t1",
            settings: &changed,
            visible: true,
            file_text: None,
        }];
        rt.tick(&targets2, &cap, 4);
        let seq3 = cap.lock().unwrap().get_frame(&key).unwrap().seq;
        assert!(seq3 > seq2);
    }

    #[test]
    fn text_from_file_changes_bump_frame_seq() {
        let settings = SourceSettings {
            text: Some("fixo".to_string()),
            ..Default::default()
        };
        let cap = capture();
        let mut rt = TextRuntime::new();
        let key = text_capture_key("arq");
        let mk = |file: Option<&'static str>| {
            vec![TextTarget {
                id: "arq",
                settings: &settings,
                visible: true,
                file_text: file,
            }]
        };
        rt.tick(&mk(Some("um")), &cap, 1);
        let s1 = cap.lock().unwrap().get_frame(&key).unwrap().seq;
        rt.tick(&mk(Some("um")), &cap, 2);
        assert_eq!(cap.lock().unwrap().get_frame(&key).unwrap().seq, s1);
        rt.tick(&mk(Some("dois")), &cap, 3);
        assert!(cap.lock().unwrap().get_frame(&key).unwrap().seq > s1);
    }

    #[test]
    fn invisible_source_is_not_kept_and_frame_returns_when_visible() {
        let settings = SourceSettings {
            text: Some("Oi".to_string()),
            ..Default::default()
        };
        let cap = capture();
        let mut rt = TextRuntime::new();
        let key = text_capture_key("v");
        let on = [TextTarget {
            id: "v",
            settings: &settings,
            visible: true,
            file_text: None,
        }];
        let off = [TextTarget {
            id: "v",
            settings: &settings,
            visible: false,
            file_text: None,
        }];
        assert_eq!(rt.tick(&on, &cap, 1), vec![key.clone()]);
        assert!(rt.tick(&off, &cap, 2).is_empty());
        // Sem quadro no cache de captura: ao voltar a ficar visível, é republicado.
        cap.lock().unwrap().prune(&std::collections::HashSet::new());
        assert_eq!(rt.tick(&on, &cap, 3), vec![key.clone()]);
        assert!(cap.lock().unwrap().get_frame(&key).is_some());
    }

    #[test]
    fn glyph_cache_is_reused_between_renders() {
        let mut r = TextRenderer::new();
        r.render(&style("aaaa")).unwrap();
        let n = r.cached_glyphs();
        r.render(&style("aaaa")).unwrap();
        assert_eq!(r.cached_glyphs(), n);
    }
}

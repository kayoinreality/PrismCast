//! Filtros de vídeo por fonte (equivalente aos "Filtros de efeito" do OBS).
//!
//! A cadeia de cada item é aplicada ao quadro de origem ANTES da composição, então os
//! compositores CPU e GPU recebem exatamente o mesmo resultado. Os quadros são BGRA em
//! alfa não pré-multiplicado (*straight alpha*): a cor de um pixel é independente do alfa,
//! e os filtros de cor (chroma/color key, correção, LUT) só alteram o alfa quando removem
//! ou atenuam o pixel.
//!
//! O resultado é publicado no `CaptureManager` sob a chave `filtered:{item_id}` (ver
//! `compositor::compositor_key_for_item`). Filtros desabilitados são ignorados.

use crate::capture::FrameBuffer;
use crate::protocol::{VideoFilter, VideoFilterKind};
use rayon::prelude::*;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::SystemTime;

const INV255: f32 = 1.0 / 255.0;
const INV_SQRT3: f32 = 0.577_350_3;
/// Abaixo deste tamanho (em bytes) o processamento roda em uma thread só.
const PAR_MIN_BYTES: usize = 1 << 18;
/// Atraso máximo de `RenderDelay`, em milissegundos.
const MAX_DELAY_MS: u64 = 2000;
/// Memória máxima de quadros atrasados por fonte.
const DELAY_BUDGET_BYTES: usize = 256 << 20;
const CACHE_LIMIT: usize = 64;

/// Chave do CaptureManager que recebe o quadro já filtrado do item.
pub fn filtered_key(item_id: &str) -> String {
    format!("filtered:{item_id}")
}

/// `true` quando o item tem pelo menos um filtro habilitado.
/// Há algum filtro ativo no item (embutido ou de plugin)? Usa o mesmo caminho de quadro filtrado.
pub fn has_item_filters(item: &crate::protocol::SceneItem) -> bool {
    has_active_filters(&item.video_filters)
        || item
            .plugin_filters
            .iter()
            .any(|f| f.enabled && !f.plugin_id.is_empty())
}

pub fn has_active_filters(filters: &[VideoFilter]) -> bool {
    filters.iter().any(|f| f.enabled)
}

fn is_time_based(kind: &VideoFilterKind) -> bool {
    matches!(
        kind,
        VideoFilterKind::Scroll { .. } | VideoFilterKind::RenderDelay { .. }
    )
}

/// Converte `#RRGGBB` em `[r, g, b]`; cor inválida vira verde (padrão de chroma key).
pub fn parse_hex_rgb(s: &str) -> [u8; 3] {
    let hex = s.trim().trim_start_matches('#');
    if hex.len() == 6 {
        if let Ok(v) = u32::from_str_radix(hex, 16) {
            return [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        }
    }
    [0, 255, 0]
}

/// Rampa linear `0..1` entre `lo` e `hi` (degrau quando `hi <= lo`).
fn ramp(d: f32, lo: f32, hi: f32) -> f32 {
    if hi - lo <= 1e-6 {
        return if d > lo { 1.0 } else { 0.0 };
    }
    ((d - lo) / (hi - lo)).clamp(0.0, 1.0)
}

fn to_u8(v: f32) -> u8 {
    (v * 255.0).round().clamp(0.0, 255.0) as u8
}

fn mix_u8(orig: u8, new: f32, amount: f32) -> u8 {
    let o = orig as f32 * INV255;
    to_u8(o + (new - o) * amount)
}

fn keep_alpha(px: &mut [u8], keep: f32) {
    px[3] = (px[3] as f32 * keep).round().clamp(0.0, 255.0) as u8;
}

/// Executa `f(y, linha)` para cada linha BGRA, em paralelo quando o quadro é grande.
fn par_rows<F>(buf: &mut [u8], w: usize, f: F)
where
    F: Fn(usize, &mut [u8]) + Sync + Send,
{
    let stride = w * 4;
    if stride == 0 {
        return;
    }
    if buf.len() >= PAR_MIN_BYTES {
        buf.par_chunks_mut(stride)
            .enumerate()
            .for_each(|(y, row)| f(y, row));
    } else {
        for (y, row) in buf.chunks_mut(stride).enumerate() {
            f(y, row);
        }
    }
}

fn copy_into(dst: &mut Vec<u8>, src: &[u8]) {
    dst.clear();
    dst.extend_from_slice(src);
}

// ------------------------------------------------------------------ Chroma key (YCbCr)

/// Parâmetros pré-calculados do chroma key: distância de crominância até a cor-chave.
#[derive(Debug, Clone, Copy)]
pub struct ChromaParams {
    cb: f32,
    cr: f32,
    lo: f32,
    hi: f32,
    spill: f32,
    /// Índice do canal dominante da cor-chave na ordem BGR do pixel (0=B, 1=G, 2=R).
    key_ch: usize,
}

/// Crominância (Cb, Cr) de uma cor em `0..1` (BT.601, sem offset).
fn chroma(r: f32, g: f32, b: f32) -> (f32, f32) {
    (
        -0.168736 * r - 0.331264 * g + 0.5 * b,
        0.5 * r - 0.418688 * g - 0.081312 * b,
    )
}

impl ChromaParams {
    pub fn new(key: [u8; 3], similarity: f32, smoothness: f32, spill: f32) -> Self {
        let [r, g, b] = key.map(|c| c as f32 * INV255);
        let (cb, cr) = chroma(r, g, b);
        let lo = similarity.clamp(0.0, 1.0);
        let key_ch = if r >= g && r >= b {
            2
        } else if g >= b {
            1
        } else {
            0
        };
        Self {
            cb,
            cr,
            lo,
            hi: lo + smoothness.max(0.0),
            spill: spill.clamp(0.0, 1.0),
            key_ch,
        }
    }
}

fn chroma_pixel(px: &mut [u8], p: &ChromaParams) {
    let b = px[0] as f32 * INV255;
    let g = px[1] as f32 * INV255;
    let r = px[2] as f32 * INV255;
    let (cb, cr) = chroma(r, g, b);
    let d = ((cb - p.cb).powi(2) + (cr - p.cr).powi(2)).sqrt();
    let keep = ramp(d, p.lo, p.hi);
    if keep <= 0.0 {
        px[3] = 0;
        return;
    }
    // Supressão de vazamento: reduz o canal dominante da chave quando passa do maior dos outros.
    // A força cai linearmente para pixels um pouco mais distantes da chave.
    let near = 1.0 - ((d - p.hi) / 0.3).clamp(0.0, 1.0);
    let amount = p.spill * near;
    if amount > 0.0 {
        let kc = p.key_ch;
        let others = (0..3)
            .filter(|&i| i != kc)
            .map(|i| px[i])
            .max()
            .unwrap_or(0);
        let v = px[kc] as f32;
        let lim = others as f32;
        if v > lim {
            px[kc] = (v - (v - lim) * amount).round().clamp(0.0, 255.0) as u8;
        }
    }
    keep_alpha(px, keep);
}

fn stage_chroma(buf: &mut [u8], w: usize, p: &ChromaParams) {
    par_rows(buf, w, |_, row| {
        for px in row.as_chunks_mut::<4>().0.iter_mut() {
            chroma_pixel(px, p);
        }
    });
}

// ------------------------------------------------------------------ Color key (RGB)

#[derive(Debug, Clone, Copy)]
pub struct ColorKeyParams {
    rgb: [f32; 3],
    lo: f32,
    hi: f32,
}

impl ColorKeyParams {
    pub fn new(key: [u8; 3], similarity: f32, smoothness: f32) -> Self {
        let rgb = key.map(|c| c as f32 * INV255);
        let lo = similarity.clamp(0.0, 1.0);
        Self {
            rgb,
            lo,
            hi: lo + smoothness.max(0.0),
        }
    }
}

fn stage_color_key(buf: &mut [u8], w: usize, p: &ColorKeyParams) {
    par_rows(buf, w, |_, row| {
        for px in row.as_chunks_mut::<4>().0.iter_mut() {
            let db = px[0] as f32 * INV255 - p.rgb[2];
            let dg = px[1] as f32 * INV255 - p.rgb[1];
            let dr = px[2] as f32 * INV255 - p.rgb[0];
            let d = (dr * dr + dg * dg + db * db).sqrt() * INV_SQRT3;
            keep_alpha(px, ramp(d, p.lo, p.hi));
        }
    });
}

// ------------------------------------------------------------------ Correção de cor

#[derive(Debug, Clone, Copy)]
pub struct ColorParams {
    /// Curva por canal (gama, contraste, brilho) pré-calculada para cada valor de entrada `u8`.
    curve: [f32; 256],
    /// Há curva não identidade (evita a tabela quando só saturação/matiz/opacidade mudam).
    has_curve: bool,
    sat: f32,
    hue: Option<[f32; 9]>,
    opacity: f32,
}

/// Matriz de rotação de matiz (aproximação padrão de `feColorMatrix hueRotate`), por linhas.
fn hue_matrix(theta: f32) -> [f32; 9] {
    let (s, c) = theta.sin_cos();
    let k = (1.0 - c) / 3.0;
    let sq = (1.0f32 / 3.0).sqrt() * s;
    [
        c + k,
        k - sq,
        k + sq,
        k + sq,
        c + k,
        k - sq,
        k - sq,
        k + sq,
        c + k,
    ]
}

impl ColorParams {
    /// `gamma`, `contrast`, `brightness` e `saturation` em `-1..1`; `hue_deg` em graus; `opacity` em `0..1`.
    pub fn new(
        gamma: f32,
        contrast: f32,
        brightness: f32,
        saturation: f32,
        hue_deg: f32,
        opacity: f32,
    ) -> Self {
        let hue = if hue_deg.abs() < 1e-3 {
            None
        } else {
            Some(hue_matrix(hue_deg.to_radians()))
        };
        // gamma 0 = identidade; +1 clareia os meios-tons (expoente 0,5), -1 escurece (expoente 2).
        let exp = 2f32.powf(-gamma.clamp(-1.0, 1.0));
        let contrast = 1.0 + contrast.clamp(-1.0, 1.0);
        let brightness = brightness.clamp(-1.0, 1.0);
        let has_curve = exp != 1.0 || contrast != 1.0 || brightness != 0.0;
        let mut curve = [0.0f32; 256];
        for (i, out) in curve.iter_mut().enumerate() {
            let mut v = i as f32 * INV255;
            if exp != 1.0 {
                v = v.powf(exp);
            }
            *out = (v - 0.5) * contrast + 0.5 + brightness;
        }
        Self {
            curve,
            has_curve,
            sat: 1.0 + saturation.clamp(-1.0, 1.0),
            hue,
            opacity: opacity.clamp(0.0, 1.0),
        }
    }
}

fn color_pixel(px: &mut [u8], p: &ColorParams) {
    let mut c = if p.has_curve {
        [
            p.curve[px[2] as usize],
            p.curve[px[1] as usize],
            p.curve[px[0] as usize],
        ]
    } else {
        [
            px[2] as f32 * INV255,
            px[1] as f32 * INV255,
            px[0] as f32 * INV255,
        ]
    };
    if p.sat != 1.0 {
        let l = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
        for v in c.iter_mut() {
            *v = l + (*v - l) * p.sat;
        }
    }
    if let Some(m) = &p.hue {
        let [r, g, b] = c;
        c = [
            m[0] * r + m[1] * g + m[2] * b,
            m[3] * r + m[4] * g + m[5] * b,
            m[6] * r + m[7] * g + m[8] * b,
        ];
    }
    px[2] = to_u8(c[0]);
    px[1] = to_u8(c[1]);
    px[0] = to_u8(c[2]);
    if p.opacity < 1.0 {
        keep_alpha(px, p.opacity);
    }
}

fn stage_color(buf: &mut [u8], w: usize, p: &ColorParams) {
    par_rows(buf, w, |_, row| {
        for px in row.as_chunks_mut::<4>().0.iter_mut() {
            color_pixel(px, p);
        }
    });
}

// ------------------------------------------------------------------ LUT 3D (.cube e PNG)

/// Tabela de cores 3D. Os dados são guardados na ordem do `.cube` (vermelho varia mais rápido).
#[derive(Debug, Clone, PartialEq)]
pub struct Lut3d {
    size: usize,
    data: Vec<[f32; 3]>,
    dmin: [f32; 3],
    dmax: [f32; 3],
}

fn parse_triplet(v: &[&str]) -> Result<[f32; 3], String> {
    if v.len() != 3 {
        return Err("DOMAIN espera três valores".to_string());
    }
    let mut out = [0.0f32; 3];
    for (o, s) in out.iter_mut().zip(v) {
        *o = s
            .parse()
            .map_err(|_| format!("valor de domínio inválido: {s}"))?;
    }
    Ok(out)
}

impl Lut3d {
    /// LUT em PNG no layout do OBS / Hald: imagem 512×512 (grade 8×8 de blocos 64×64, N = 64)
    /// ou 1024×32 (faixa de 32 blocos 32×32, N = 32). O layout é escolhido pelas dimensões.
    /// No bloco de índice `b` (azul), a posição dentro do bloco dá vermelho (x) e verde (y).
    pub fn from_png_image(img: &image::RgbImage) -> Result<Self, String> {
        let (w, h) = img.dimensions();
        let (n, tile_cols) = match (w, h) {
            (512, 512) => (64usize, 8usize),
            (1024, 32) => (32usize, 32usize),
            _ => {
                return Err(format!(
                    "tamanho de LUT PNG não suportado: {w}x{h} (esperado 512x512 ou 1024x32)"
                ))
            }
        };
        let tile = n as u32;
        let mut data = Vec::with_capacity(n * n * n);
        for b in 0..n {
            let tx = (b % tile_cols) as u32 * tile;
            let ty = (b / tile_cols) as u32 * tile;
            for g in 0..n {
                for r in 0..n {
                    let px = img.get_pixel(tx + r as u32, ty + g as u32);
                    data.push([
                        px[0] as f32 * INV255,
                        px[1] as f32 * INV255,
                        px[2] as f32 * INV255,
                    ]);
                }
            }
        }
        Ok(Self {
            size: n,
            data,
            dmin: [0.0; 3],
            dmax: [1.0; 3],
        })
    }

    /// Decodifica os bytes de um PNG e interpreta como LUT (ver [`Self::from_png_image`]).
    pub fn from_png_bytes(bytes: &[u8]) -> Result<Self, String> {
        let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .map_err(|e| format!("PNG inválido: {e}"))?
            .to_rgb8();
        Self::from_png_image(&img)
    }

    /// Interpreta o texto de um arquivo `.cube` 3D (LUTs 1D são recusadas).
    pub fn parse_cube(text: &str) -> Result<Self, String> {
        let mut size: Option<usize> = None;
        let mut dmin = [0.0f32; 3];
        let mut dmax = [1.0f32; 3];
        let mut data: Vec<[f32; 3]> = Vec::new();
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let mut parts = line.split_whitespace();
            let first = parts.next().unwrap_or("");
            let rest: Vec<&str> = parts.collect();
            match first {
                "TITLE" => {}
                "LUT_3D_SIZE" => {
                    size = Some(
                        rest.first()
                            .and_then(|s| s.parse().ok())
                            .ok_or_else(|| "LUT_3D_SIZE inválido".to_string())?,
                    );
                }
                "LUT_1D_SIZE" => return Err("LUTs 1D não são suportadas".to_string()),
                "DOMAIN_MIN" => dmin = parse_triplet(&rest)?,
                "DOMAIN_MAX" => dmax = parse_triplet(&rest)?,
                _ => {
                    let parsed: Result<Vec<f32>, _> =
                        line.split_whitespace().map(str::parse::<f32>).collect();
                    match parsed {
                        Ok(v) if v.len() == 3 => data.push([v[0], v[1], v[2]]),
                        Ok(_) => return Err("linha de dados com número errado de valores".into()),
                        Err(_) => {} // palavra-chave desconhecida: ignorada
                    }
                }
            }
        }
        let size = size.ok_or_else(|| "LUT_3D_SIZE ausente".to_string())?;
        if !(2..=256).contains(&size) {
            return Err(format!("tamanho de LUT fora do intervalo: {size}"));
        }
        if data.len() != size * size * size {
            return Err(format!(
                "esperados {} pontos, encontrados {}",
                size * size * size,
                data.len()
            ));
        }
        if dmin.iter().zip(&dmax).any(|(a, b)| b - a <= 0.0) {
            return Err("DOMAIN_MAX deve ser maior que DOMAIN_MIN".to_string());
        }
        Ok(Self {
            size,
            data,
            dmin,
            dmax,
        })
    }

    /// Amostragem trilinear; entrada e saída em `0..1`.
    pub fn sample(&self, rgb: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        let max = (n - 1) as f32;
        let mut i0 = [0usize; 3];
        let mut frac = [0f32; 3];
        for (k, (&v, (lo, hi))) in rgb.iter().zip(self.dmin.iter().zip(&self.dmax)).enumerate() {
            let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0) * max;
            let f = t.floor().min((n - 2) as f32);
            i0[k] = f as usize;
            frac[k] = t - f;
        }
        let at = |r: usize, g: usize, b: usize| self.data[r + g * n + b * n * n];
        let lerp3 = |a: [f32; 3], b: [f32; 3], t: f32| {
            [
                a[0] + (b[0] - a[0]) * t,
                a[1] + (b[1] - a[1]) * t,
                a[2] + (b[2] - a[2]) * t,
            ]
        };
        let [r0, g0, b0] = i0;
        let [fr, fg, fb] = frac;
        let c00 = lerp3(at(r0, g0, b0), at(r0 + 1, g0, b0), fr);
        let c10 = lerp3(at(r0, g0 + 1, b0), at(r0 + 1, g0 + 1, b0), fr);
        let c01 = lerp3(at(r0, g0, b0 + 1), at(r0 + 1, g0, b0 + 1), fr);
        let c11 = lerp3(at(r0, g0 + 1, b0 + 1), at(r0 + 1, g0 + 1, b0 + 1), fr);
        lerp3(lerp3(c00, c10, fg), lerp3(c01, c11, fg), fb)
    }
}

fn stage_lut(buf: &mut [u8], w: usize, lut: &Lut3d, amount: f32) {
    par_rows(buf, w, |_, row| {
        for px in row.as_chunks_mut::<4>().0.iter_mut() {
            let rgb = [
                px[2] as f32 * INV255,
                px[1] as f32 * INV255,
                px[0] as f32 * INV255,
            ];
            let out = lut.sample(rgb);
            px[2] = mix_u8(px[2], out[0], amount);
            px[1] = mix_u8(px[1], out[1], amount);
            px[0] = mix_u8(px[0], out[2], amount);
        }
    });
}

// ------------------------------------------------------------------ Máscara por imagem

fn stage_mask(buf: &mut [u8], w: usize, mask: &[u8], invert: bool) {
    par_rows(buf, w, |y, row| {
        let mrow = &mask[y * w..(y + 1) * w];
        for (px, &m) in row.as_chunks_mut::<4>().0.iter_mut().zip(mrow) {
            let m = (if invert { 255 - m } else { m }) as u32;
            px[3] = ((px[3] as u32 * m + 127) / 255) as u8;
        }
    });
}

// ------------------------------------------------------------------ Nitidez e rolagem

fn stage_sharpen(buf: &mut [u8], src: &[u8], w: usize, h: usize, amount: f32) {
    if amount <= 0.0 || w == 0 || h == 0 {
        return;
    }
    let stride = w * 4;
    par_rows(buf, w, |y, row| {
        let ys = [y.saturating_sub(1), y, (y + 1).min(h - 1)];
        for x in 0..w {
            let xs = [x.saturating_sub(1), x, (x + 1).min(w - 1)];
            for c in 0..3 {
                let mut sum = 0u32;
                for &yy in &ys {
                    for &xx in &xs {
                        sum += src[yy * stride + xx * 4 + c] as u32;
                    }
                }
                let s = src[y * stride + x * 4 + c] as f32;
                let blur = sum as f32 / 9.0;
                row[x * 4 + c] = (s + amount * (s - blur)).round().clamp(0.0, 255.0) as u8;
            }
        }
    });
}

/// Desloca o quadro `dx` colunas e `dy` linhas com repetição (`dx < w`, `dy < h`).
fn stage_scroll(buf: &mut [u8], src: &[u8], w: usize, h: usize, dx: usize, dy: usize) {
    let stride = w * 4;
    par_rows(buf, w, |y, row| {
        let sy = (y + h - dy) % h;
        let srow = &src[sy * stride..(sy + 1) * stride];
        let split = (w - dx) * 4;
        let dxb = dx * 4;
        row[..dxb].copy_from_slice(&srow[split..]);
        row[dxb..].copy_from_slice(&srow[..split]);
    });
}

fn wrap_offset(v: f64, n: usize) -> usize {
    (v.rem_euclid(n as f64).round() as usize) % n
}

// ------------------------------------------------------------------ Atraso de render

/// Anel de quadros de entrada recentes de uma fonte, limitado por memória e por tempo.
pub struct DelayRing {
    frames: VecDeque<(u64, Vec<u8>)>,
    pool: Vec<Vec<u8>>,
    budget_bytes: usize,
    max_span_ms: u64,
}

impl DelayRing {
    pub fn new(budget_bytes: usize, max_span_ms: u64) -> Self {
        Self {
            frames: VecDeque::new(),
            pool: Vec::new(),
            budget_bytes,
            max_span_ms,
        }
    }

    /// Esvazia o anel liberando a memória (usado quando o tamanho do quadro muda).
    pub fn clear(&mut self) {
        self.frames.clear();
        self.pool.clear();
    }

    /// Guarda um quadro recebido em `ts` (ms), descartando os mais antigos que excedem o limite.
    pub fn push(&mut self, ts: u64, bgra: &[u8]) {
        let mut buf = self.pool.pop().unwrap_or_default();
        copy_into(&mut buf, bgra);
        self.frames.push_back((ts, buf));
        let frame_bytes = bgra.len().max(1);
        while self.frames.len() > 1 {
            let over_budget = self.frames.len() * frame_bytes > self.budget_bytes;
            let too_old = self
                .frames
                .front()
                .is_some_and(|(t, _)| ts.saturating_sub(*t) > self.max_span_ms);
            if !over_budget && !too_old {
                break;
            }
            if let Some((_, b)) = self.frames.pop_front() {
                self.pool.push(b);
            }
        }
    }

    /// Quadro mais recente com `ts <= target`; se o histórico não chega até lá, o mais antigo.
    pub fn frame_at(&self, target: u64) -> Option<&[u8]> {
        let mut found: Option<&Vec<u8>> = None;
        for (t, b) in &self.frames {
            if *t <= target {
                found = Some(b);
            } else {
                break;
            }
        }
        found
            .or_else(|| self.frames.front().map(|(_, b)| b))
            .map(Vec::as_slice)
    }
}

impl Default for DelayRing {
    fn default() -> Self {
        Self::new(DELAY_BUDGET_BYTES, MAX_DELAY_MS)
    }
}

// ------------------------------------------------------------------ Motor com caches

#[derive(Default)]
struct ItemState {
    filters: Vec<VideoFilter>,
    seen_seq: Option<u64>,
    size: (u32, u32),
    started_ms: Option<u64>,
    /// Saída da cadeia (também é a imagem publicada).
    cur: Vec<u8>,
    /// Cópia de apoio para filtros de vizinhança e deslocamento.
    scratch: Vec<u8>,
    delay: DelayRing,
    tick: u64,
}

type LutCache = HashMap<String, (Option<SystemTime>, Option<Arc<Lut3d>>)>;
type MaskCache = HashMap<(String, u32, u32, bool), (Option<SystemTime>, Option<Arc<Vec<u8>>>)>;

fn file_mtime(path: &str) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// LUT `.cube` ou PNG (pela extensão) pelo caminho, recarregada quando o arquivo muda.
/// Falhas também ficam em cache.
fn get_lut(cache: &mut LutCache, path: &str) -> Option<Arc<Lut3d>> {
    if path.trim().is_empty() {
        return None;
    }
    let mtime = file_mtime(path);
    if let Some((m, lut)) = cache.get(path) {
        if *m == mtime {
            return lut.clone();
        }
    }
    let lut = if path.to_ascii_lowercase().ends_with(".png") {
        std::fs::read(path)
            .ok()
            .and_then(|b| Lut3d::from_png_bytes(&b).ok())
    } else {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| Lut3d::parse_cube(&t).ok())
    }
    .map(Arc::new);
    if cache.len() >= CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(path.to_string(), (mtime, lut.clone()));
    lut
}

/// Máscara por imagem já redimensionada para `w x h` (alfa ou luminância, 0..255).
fn get_mask(
    cache: &mut MaskCache,
    path: &str,
    w: u32,
    h: u32,
    use_luma: bool,
) -> Option<Arc<Vec<u8>>> {
    if path.trim().is_empty() {
        return None;
    }
    let mtime = file_mtime(path);
    let key = (path.to_string(), w, h, use_luma);
    if let Some((m, mask)) = cache.get(&key) {
        if *m == mtime {
            return mask.clone();
        }
    }
    let mask = image::open(path).ok().map(|img| {
        let rgba =
            image::imageops::resize(&img.to_rgba8(), w, h, image::imageops::FilterType::Triangle);
        Arc::new(
            rgba.pixels()
                .map(|p| {
                    if use_luma {
                        (0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32).round()
                            as u8
                    } else {
                        p[3]
                    }
                })
                .collect::<Vec<u8>>(),
        )
    });
    if cache.len() >= CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(key, (mtime, mask.clone()));
    mask
}

/// Estado de filtros de todas as fontes. Vive no loop de bombeamento (uma instância).
#[derive(Default)]
pub struct FilterEngine {
    items: HashMap<String, ItemState>,
    luts: LutCache,
    masks: MaskCache,
    tick: u64,
}

impl FilterEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Marca o início de um tick do pump; itens não tocados até `end_tick` são descartados.
    pub fn begin_tick(&mut self) {
        self.tick = self.tick.wrapping_add(1);
    }

    pub fn end_tick(&mut self) {
        let tick = self.tick;
        self.items.retain(|_, s| s.tick == tick);
    }

    /// Aplica a cadeia de `filters` ao quadro `src` do item.
    ///
    /// Retorna `Some((w, h))` quando há um quadro novo em [`output`](Self::output) para publicar;
    /// `None` quando o resultado anterior continua válido (mesmo quadro, mesma configuração e
    /// nenhum filtro dependente de tempo).
    pub fn process(
        &mut self,
        item_id: &str,
        filters: &[VideoFilter],
        src: &FrameBuffer,
        now_ms: u64,
    ) -> Option<(u32, u32)> {
        let (w, h) = (src.width as usize, src.height as usize);
        let len = w * h * 4;
        if w == 0 || h == 0 || src.bgra.len() != len {
            return None;
        }
        let tick = self.tick;
        if !self.items.contains_key(item_id) {
            self.items.insert(item_id.to_string(), ItemState::default());
        }
        let st = self.items.get_mut(item_id)?;
        st.tick = tick;

        let cfg_changed = st.filters.as_slice() != filters;
        let time_based = filters.iter().any(|f| f.enabled && is_time_based(&f.kind));
        let size = (src.width, src.height);
        if st.size != size {
            st.size = size;
            st.seen_seq = None;
            st.delay.clear();
        }
        let new_frame = st.seen_seq != Some(src.seq);
        if !cfg_changed && !time_based && !new_frame {
            return None;
        }
        if cfg_changed {
            st.filters.clear();
            st.filters.extend_from_slice(filters);
        }
        st.seen_seq = Some(src.seq);
        st.cur.resize(len, 0);
        st.cur.copy_from_slice(&src.bgra);

        // Atraso de render: a entrada da cadeia passa a ser o quadro de `delay_ms` atrás.
        let delay = filters
            .iter()
            .filter(|f| f.enabled)
            .find_map(|f| match f.kind {
                VideoFilterKind::RenderDelay { delay_ms } => Some(delay_ms),
                _ => None,
            });
        match delay {
            Some(delay_ms) => {
                if new_frame {
                    st.delay.push(now_ms, &src.bgra);
                }
                let d = (delay_ms as u64).min(MAX_DELAY_MS);
                if d > 0 {
                    if let Some(old) = st.delay.frame_at(now_ms.saturating_sub(d)) {
                        st.cur.copy_from_slice(old);
                    }
                }
            }
            None => st.delay.clear(),
        }

        let started = *st.started_ms.get_or_insert(now_ms);
        let t = now_ms.saturating_sub(started) as f64 / 1000.0;
        for f in filters.iter().filter(|f| f.enabled) {
            match &f.kind {
                VideoFilterKind::ChromaKey {
                    key_color,
                    similarity,
                    smoothness,
                    spill,
                } => {
                    let p = ChromaParams::new(
                        parse_hex_rgb(key_color),
                        *similarity,
                        *smoothness,
                        *spill,
                    );
                    stage_chroma(&mut st.cur, w, &p);
                }
                VideoFilterKind::ColorKey {
                    key_color,
                    similarity,
                    smoothness,
                } => {
                    let p = ColorKeyParams::new(parse_hex_rgb(key_color), *similarity, *smoothness);
                    stage_color_key(&mut st.cur, w, &p);
                }
                VideoFilterKind::ColorCorrection {
                    gamma,
                    contrast,
                    brightness,
                    saturation,
                    hue_shift,
                    opacity,
                } => {
                    let p = ColorParams::new(
                        *gamma,
                        *contrast,
                        *brightness,
                        *saturation,
                        *hue_shift,
                        *opacity,
                    );
                    stage_color(&mut st.cur, w, &p);
                }
                VideoFilterKind::Lut { path, amount } => {
                    if let Some(lut) = get_lut(&mut self.luts, path) {
                        stage_lut(&mut st.cur, w, &lut, amount.clamp(0.0, 1.0));
                    }
                }
                VideoFilterKind::ImageMask {
                    path,
                    use_luma,
                    invert,
                } => {
                    if let Some(mask) =
                        get_mask(&mut self.masks, path, src.width, src.height, *use_luma)
                    {
                        stage_mask(&mut st.cur, w, &mask, *invert);
                    }
                }
                VideoFilterKind::Sharpen { amount } => {
                    copy_into(&mut st.scratch, &st.cur);
                    stage_sharpen(&mut st.cur, &st.scratch, w, h, amount.clamp(0.0, 1.0));
                }
                VideoFilterKind::Scroll { speed_x, speed_y } => {
                    let dx = wrap_offset(*speed_x as f64 * t, w);
                    let dy = wrap_offset(*speed_y as f64 * t, h);
                    if dx != 0 || dy != 0 {
                        copy_into(&mut st.scratch, &st.cur);
                        stage_scroll(&mut st.cur, &st.scratch, w, h, dx, dy);
                    }
                }
                VideoFilterKind::RenderDelay { .. } => {}
            }
        }
        Some((src.width, src.height))
    }

    /// Último quadro filtrado do item (BGRA straight alpha), se existir.
    pub fn output(&self, item_id: &str) -> Option<&[u8]> {
        self.items.get(item_id).map(|s| s.cur.as_slice())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vf(kind: VideoFilterKind) -> VideoFilter {
        VideoFilter {
            id: "f".into(),
            name: "f".into(),
            enabled: true,
            kind,
        }
    }

    fn frame(w: u32, h: u32, px: &[u8], seq: u64) -> FrameBuffer {
        let mut fb = FrameBuffer::from_bgra(w, h, px.to_vec(), 0).unwrap();
        fb.seq = seq;
        fb
    }

    fn assert_near(got: u8, want: i32, tol: i32, what: &str) {
        assert!(
            (got as i32 - want).abs() <= tol,
            "{what}: obtido {got}, esperado {want} ± {tol}"
        );
    }

    #[test]
    fn key_helpers() {
        assert_eq!(filtered_key("abc"), "filtered:abc");
        assert_eq!(parse_hex_rgb("#FF8000"), [255, 128, 0]);
        assert_eq!(parse_hex_rgb("zzz"), [0, 255, 0]);
        assert!(!has_active_filters(&[VideoFilter {
            enabled: false,
            ..vf(VideoFilterKind::Sharpen { amount: 1.0 })
        }]));
        assert!(has_active_filters(&[vf(VideoFilterKind::Sharpen {
            amount: 1.0
        })]));
    }

    #[test]
    fn chroma_key_removes_green_keeps_red_and_gray() {
        // BGRA: verde puro, vermelho, cinza.
        let mut buf = vec![0, 255, 0, 255, 0, 0, 255, 255, 128, 128, 128, 255];
        let p = ChromaParams::new([0, 255, 0], 0.4, 0.08, 0.0);
        stage_chroma(&mut buf, 3, &p);
        assert_eq!(buf[3], 0, "verde deve ser removido");
        assert_eq!(buf[7], 255, "vermelho deve ser mantido");
        assert_eq!(buf[11], 255, "cinza deve ser mantido");
    }

    #[test]
    fn chroma_spill_reduces_key_channel() {
        // Pixel levemente esverdeado, dentro da faixa de transição (mantido parcialmente).
        let mut buf = vec![50, 200, 50, 255];
        let p = ChromaParams::new([0, 255, 0], 0.05, 0.02, 1.0);
        stage_chroma(&mut buf, 1, &p);
        assert_near(buf[1], 125, 3, "supressão de verde");
        assert_eq!(buf[3], 255, "pixel fora da chave mantém alfa");
        // Sem supressão, o verde permanece.
        let mut buf2 = vec![50, 200, 50, 255];
        stage_chroma(
            &mut buf2,
            1,
            &ChromaParams::new([0, 255, 0], 0.05, 0.02, 0.0),
        );
        assert_eq!(buf2[1], 200);
    }

    #[test]
    fn color_key_exact_and_far() {
        let mut buf = vec![0, 0, 255, 255, 255, 255, 255, 255];
        stage_color_key(&mut buf, 2, &ColorKeyParams::new([255, 0, 0], 0.1, 0.05));
        // Primeiro pixel é vermelho exato (BGRA 0,0,255) -> removido.
        assert_eq!(buf[3], 0);
        // Branco está longe do vermelho -> mantido.
        assert_eq!(buf[7], 255);
    }

    #[test]
    fn color_correction_identity_brightness_and_opacity() {
        let mut buf = vec![100, 100, 100, 255];
        stage_color(&mut buf, 1, &ColorParams::new(0.0, 0.0, 0.0, 0.0, 0.0, 1.0));
        assert_eq!(&buf, &[100, 100, 100, 255]);

        let mut buf = vec![100, 100, 100, 255];
        stage_color(&mut buf, 1, &ColorParams::new(0.0, 0.0, 0.5, 0.0, 0.0, 0.5));
        assert_near(buf[0], 227, 1, "brilho");
        assert_near(buf[3], 128, 1, "opacidade");
    }

    #[test]
    fn color_correction_saturation_and_gamma_and_hue() {
        // Saturação -1 transforma vermelho puro na luminância (0,299 * 255 = 76).
        let mut buf = vec![0, 0, 255, 255];
        stage_color(
            &mut buf,
            1,
            &ColorParams::new(0.0, 0.0, 0.0, -1.0, 0.0, 1.0),
        );
        assert_near(buf[0], 76, 1, "dessaturação B");
        assert_near(buf[2], 76, 1, "dessaturação R");

        // Gama +1 usa expoente 0,5: 64/255 -> ~128.
        let mut buf = vec![64, 64, 64, 255];
        stage_color(&mut buf, 1, &ColorParams::new(1.0, 0.0, 0.0, 0.0, 0.0, 1.0));
        assert_near(buf[0], 128, 2, "gama");

        // Matiz de 120 graus leva vermelho puro a verde puro.
        let mut buf = vec![0, 0, 255, 255];
        stage_color(
            &mut buf,
            1,
            &ColorParams::new(0.0, 0.0, 0.0, 0.0, 120.0, 1.0),
        );
        assert_near(buf[1], 255, 2, "matiz G");
        assert_near(buf[2], 0, 2, "matiz R");
    }

    #[test]
    fn cube_parse_identity_and_sample() {
        let text = "# identidade 2x2x2\nTITLE \"id\"\nLUT_3D_SIZE 2\n\
            0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let lut = Lut3d::parse_cube(text).unwrap();
        let out = lut.sample([0.5, 0.25, 0.75]);
        assert!((out[0] - 0.5).abs() < 1e-5);
        assert!((out[1] - 0.25).abs() < 1e-5);
        assert!((out[2] - 0.75).abs() < 1e-5);
        assert!(Lut3d::parse_cube("LUT_1D_SIZE 4\n").is_err());
        assert!(Lut3d::parse_cube("LUT_3D_SIZE 2\n0 0 0\n").is_err());
    }

    /// LUT identidade em PNG: `(x, y)` mapeia para as coordenadas de cor do layout escolhido.
    fn identity_png(path: &std::path::Path, w: u32, h: u32, n: u32, tile_cols: u32) {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            let (tx, ty) = (x / n, y / n);
            let b = ty * tile_cols + tx;
            let (r, g) = (x % n, y % n);
            let scale = |v: u32| (v * 255 / (n - 1)) as u8;
            image::Rgb([scale(r), scale(g), scale(b)])
        });
        img.save(path).unwrap();
    }

    #[test]
    fn png_lut_identity_in_both_layouts_is_identity() {
        let dir = std::env::temp_dir().join(format!("prismcast-png-lut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 512x512: grade 8x8 de blocos 64x64 (N = 64).
        let big = dir.join("identity_512.png");
        identity_png(&big, 512, 512, 64, 8);
        // 1024x32: faixa de 32 blocos 32x32 (N = 32).
        let strip = dir.join("identity_1024x32.png");
        identity_png(&strip, 1024, 32, 32, 32);

        let samples: [[u8; 4]; 3] = [[0, 0, 0, 255], [128, 64, 200, 255], [255, 255, 255, 255]];
        for path in [&big, &strip] {
            let mut engine = FilterEngine::new();
            engine.begin_tick();
            let filters = [vf(VideoFilterKind::Lut {
                path: path.to_string_lossy().into_owned(),
                amount: 1.0,
            })];
            for (i, px) in samples.iter().enumerate() {
                // BGRA na entrada.
                let src = frame(1, 1, &[px[2], px[1], px[0], 255], i as u64 + 1);
                assert!(engine.process("png", &filters, &src, 0).is_some());
                let out = engine.output("png").unwrap();
                for c in 0..3 {
                    assert_near(out[2 - c], px[c] as i32, 2, "LUT PNG identidade");
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn png_lut_rejects_unknown_layout() {
        let img = image::RgbImage::new(256, 256);
        assert!(Lut3d::from_png_image(&img).is_err());
    }

    #[test]
    fn lut_from_file_inverts_red() {
        // Saída = (1 - r, g, b): inverte apenas o vermelho.
        let text = "LUT_3D_SIZE 2\n1 0 0\n0 0 0\n1 1 0\n0 1 0\n1 0 1\n0 0 1\n1 1 1\n0 1 1\n";
        let dir = std::env::temp_dir().join(format!("prismcast-lut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("invert_r.cube");
        std::fs::write(&path, text).unwrap();

        let mut engine = FilterEngine::new();
        engine.begin_tick();
        let filters = [vf(VideoFilterKind::Lut {
            path: path.to_string_lossy().into_owned(),
            amount: 1.0,
        })];
        // BGRA: vermelho puro (r=255).
        let src = frame(1, 1, &[0, 0, 255, 255], 1);
        assert!(engine.process("lut", &filters, &src, 0).is_some());
        let out = engine.output("lut").unwrap();
        assert_near(out[2], 0, 1, "R invertido");
        assert_near(out[1], 0, 1, "G");
        // Amount 0 mantém a imagem original.
        let filters0 = [vf(VideoFilterKind::Lut {
            path: path.to_string_lossy().into_owned(),
            amount: 0.0,
        })];
        engine.process("lut", &filters0, &src, 0);
        assert_near(engine.output("lut").unwrap()[2], 255, 0, "amount 0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_mask_alpha_and_invert() {
        let dir = std::env::temp_dir().join(format!("prismcast-mask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("mask.png");
        // Dois pixels: alfa 0 e alfa 255.
        image::RgbaImage::from_raw(2, 1, vec![255, 255, 255, 0, 255, 255, 255, 255])
            .unwrap()
            .save(&path)
            .unwrap();
        let p = path.to_string_lossy().into_owned();
        let mut engine = FilterEngine::new();
        engine.begin_tick();
        let src = frame(2, 1, &[10, 20, 30, 255, 10, 20, 30, 255], 1);
        let f = [vf(VideoFilterKind::ImageMask {
            path: p.clone(),
            use_luma: false,
            invert: false,
        })];
        engine.process("m", &f, &src, 0);
        let out = engine.output("m").unwrap();
        assert_eq!(out[3], 0);
        assert_eq!(out[7], 255);
        let f_inv = [vf(VideoFilterKind::ImageMask {
            path: p,
            use_luma: false,
            invert: true,
        })];
        engine.process("m", &f_inv, &src, 0);
        let out = engine.output("m").unwrap();
        assert_eq!(out[3], 255);
        assert_eq!(out[7], 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sharpen_boosts_center_and_keeps_flat_area() {
        // 3x3: centro 200, vizinhos 100.
        let mut px = vec![100u8; 9 * 4];
        for c in 0..3 {
            px[4 * 4 + c] = 200;
        }
        for v in px.as_chunks_mut::<4>().0.iter_mut() {
            v[3] = 255;
        }
        let src = px.clone();
        stage_sharpen(&mut px, &src, 3, 3, 0.5);
        // blur = (8*100 + 200)/9 = 111,1; saída = 200 + 0,5*(200-111,1) = 244.
        assert_near(px[4 * 4], 244, 1, "centro");
        // Canto: a vizinhança 3x3 replicada contém o centro (1 de 9 amostras = 200),
        // blur = 1000/9 = 111,1 -> saída = 100 + 0,5*(100-111,1) = 94.
        assert_near(px[0], 94, 1, "canto");
    }

    #[test]
    fn scroll_wraps_pixels() {
        // 4x1: A B C D -> deslocamento de 1 coluna -> D A B C.
        let src: Vec<u8> = (0..4u8).flat_map(|i| [i, i, i, 255]).collect();
        let mut out = vec![0u8; 16];
        stage_scroll(&mut out, &src, 4, 1, 1, 0);
        let firsts: Vec<u8> = out.as_chunks::<4>().0.iter().map(|p| p[0]).collect();
        assert_eq!(firsts, vec![3, 0, 1, 2]);
        // Deslocamento vertical de 1 linha em um quadro 1x2.
        let src2 = vec![1, 1, 1, 255, 2, 2, 2, 255];
        let mut out2 = vec![0u8; 8];
        stage_scroll(&mut out2, &src2, 1, 2, 0, 1);
        assert_eq!(out2[0], 2);
        assert_eq!(out2[4], 1);
    }

    #[test]
    fn scroll_is_time_based_in_process() {
        let mut engine = FilterEngine::new();
        engine.begin_tick();
        let src = frame(
            4,
            1,
            &(0..4u8).flat_map(|i| [i, i, i, 255]).collect::<Vec<_>>(),
            1,
        );
        let f = [vf(VideoFilterKind::Scroll {
            speed_x: 2.0,
            speed_y: 0.0,
        })];
        // Primeiro quadro em t=0: sem deslocamento.
        engine.process("s", &f, &src, 1000);
        assert_eq!(engine.output("s").unwrap()[0], 0);
        // Mesmo quadro, 500 ms depois: 2 px/s * 0,5 s = 1 coluna.
        assert!(
            engine.process("s", &f, &src, 1500).is_some(),
            "deve recalcular"
        );
        assert_eq!(engine.output("s").unwrap()[0], 3);
    }

    #[test]
    fn delay_ring_selects_and_limits() {
        let mut ring = DelayRing::new(usize::MAX, 10_000);
        for t in (0..=1000u64).step_by(100) {
            ring.push(t, &[t as u8, 0, 0, 255]);
        }
        // Atraso de 300 ms em t=1000 -> quadro de t=700.
        assert_eq!(ring.frame_at(700).unwrap()[0], 700u64 as u8);
        // Histórico que não chega até o alvo devolve o mais antigo.
        assert_eq!(ring.frame_at(50).unwrap()[0], 0);

        // Orçamento de três quadros: só os três mais recentes sobram.
        let mut small = DelayRing::new(3 * 4, 10_000);
        for t in (0..=1000u64).step_by(100) {
            small.push(t, &[t as u8, 0, 0, 255]);
        }
        assert_eq!(small.frame_at(0).unwrap()[0], 800u64 as u8);
        // Janela de tempo: quadros com mais de `max_span_ms` saem do anel.
        let mut timed = DelayRing::new(usize::MAX, 250);
        for t in (0..=1000u64).step_by(100) {
            timed.push(t, &[t as u8, 0, 0, 255]);
        }
        assert_eq!(timed.frame_at(0).unwrap()[0], 800u64 as u8);
    }

    #[test]
    fn render_delay_in_process() {
        let mut engine = FilterEngine::new();
        let f = [vf(VideoFilterKind::RenderDelay { delay_ms: 150 })];
        engine.begin_tick();
        engine.process("d", &f, &frame(1, 1, &[10, 0, 0, 255], 1), 0);
        engine.process("d", &f, &frame(1, 1, &[20, 0, 0, 255], 2), 100);
        engine.process("d", &f, &frame(1, 1, &[30, 0, 0, 255], 3), 200);
        // Em t=200 com atraso de 150 -> alvo t=50 -> quadro de t=0.
        assert_eq!(engine.output("d").unwrap()[0], 10);
        engine.process("d", &f, &frame(1, 1, &[40, 0, 0, 255], 4), 300);
        // Alvo t=150 -> quadro de t=100.
        assert_eq!(engine.output("d").unwrap()[0], 20);
    }

    #[test]
    fn disabled_filter_is_skipped() {
        let mut engine = FilterEngine::new();
        engine.begin_tick();
        let off = VideoFilter {
            enabled: false,
            ..vf(VideoFilterKind::ColorCorrection {
                gamma: 0.0,
                contrast: 0.0,
                brightness: 1.0,
                saturation: 0.0,
                hue_shift: 0.0,
                opacity: 0.0,
            })
        };
        let src = frame(1, 1, &[10, 20, 30, 255], 1);
        assert!(engine.process("x", &[off], &src, 0).is_some());
        assert_eq!(engine.output("x").unwrap(), &[10, 20, 30, 255]);
    }

    #[test]
    fn unchanged_frame_is_not_recomputed() {
        let mut engine = FilterEngine::new();
        let f = [vf(VideoFilterKind::Sharpen { amount: 0.5 })];
        engine.begin_tick();
        let src = frame(2, 2, &[1; 16], 7);
        assert!(engine.process("u", &f, &src, 0).is_some());
        engine.begin_tick();
        assert!(engine.process("u", &f, &src, 16).is_none());
        // Mudança de configuração força novo cálculo.
        let f2 = [vf(VideoFilterKind::Sharpen { amount: 0.25 })];
        assert!(engine.process("u", &f2, &src, 32).is_some());
        // Itens não tocados no tick são descartados.
        engine.begin_tick();
        engine.end_tick();
        assert!(engine.output("u").is_none());
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn chroma_plus_color_correction_1080p_timing() {
        let (w, h) = (1920u32, 1080u32);
        let mut px = vec![0u8; (w * h * 4) as usize];
        for (i, v) in px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            v[0] = (i % 251) as u8;
            v[1] = if i % 3 == 0 { 255 } else { (i % 199) as u8 };
            v[2] = (i % 97) as u8;
            v[3] = 255;
        }
        let f = [
            vf(VideoFilterKind::ChromaKey {
                key_color: "#00ff00".into(),
                similarity: 0.4,
                smoothness: 0.08,
                spill: 0.5,
            }),
            vf(VideoFilterKind::ColorCorrection {
                gamma: 0.2,
                contrast: 0.1,
                brightness: 0.05,
                saturation: 0.1,
                hue_shift: 10.0,
                opacity: 1.0,
            }),
        ];
        let src = frame(w, h, &px, 1);
        let mut engine = FilterEngine::new();
        engine.begin_tick();
        engine.process("perf", &f, &src, 0);
        let runs = 10;
        let start = std::time::Instant::now();
        for i in 0..runs {
            // Novo número de sequência a cada rodada para forçar o cálculo completo.
            let s = frame(w, h, &px, i + 2);
            engine.process("perf", &f, &s, 0);
        }
        let per = start.elapsed().as_secs_f64() * 1000.0 / runs as f64;
        eprintln!("ChromaKey+ColorCorrection 1080p: {per:.2} ms por quadro");
        assert!(per < 100.0, "filtro lento demais: {per:.2} ms");
    }
}

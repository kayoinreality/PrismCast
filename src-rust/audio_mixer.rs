use crate::protocol::{
    AudioApp, AudioChannel, AudioChannelKind, AudioChannelStatus, AudioLevelSample,
    AudioMixerSettings, AudioMonitorMode, MeterDecay, PeakMeter, MAX_DB, MIN_DB,
};
use crate::vst_host::PluginChain;
use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_4, PI, SQRT_2};

pub const SAMPLE_RATE: f32 = 48_000.0;
pub const SAMPLE_RATE_HZ: usize = 48_000;
pub const CHANNELS: usize = 2;
pub const QUANTUM_FRAMES: usize = 480; // 10 ms @ 48 kHz
pub const QUANTUM_SAMPLES: usize = QUANTUM_FRAMES * CHANNELS;
pub const FRAME_BYTES: usize = CHANNELS * std::mem::size_of::<f32>(); // 8 bytes por frame estéreo
/// Número de faixas de áudio de saída (até 6, como no OBS).
pub const AUDIO_TRACKS: usize = 6;
const ALL_TRACKS_MASK: u8 = (1 << AUDIO_TRACKS) - 1;
/// 500 ms: o dobro do máximo em espera. A outra metade guarda áudio já tocado, usado nas emendas.
const RING_CAP_FRAMES: usize = MAX_RING_FRAMES * 2;
const TARGET_RING_FRAMES: usize = (SAMPLE_RATE_HZ * 40) / 1000; // 40 ms
const MAX_RING_FRAMES: usize = (SAMPLE_RATE_HZ * 250) / 1000; // 250 ms
const MICRO_FADE_FRAMES: usize = (SAMPLE_RATE_HZ * 3) / 1000; // 144 frames = 3 ms
const SPLICE_FRAMES: usize = (SAMPLE_RATE_HZ * 5) / 1000; // emenda de 5 ms
/// Correção de deriva: o relógio da placa de som nunca bate com o do sistema, então a espera
/// cresce ou encolhe aos poucos. A cada segundo, o menor nível visto decide se há emenda.
const DRIFT_WINDOW_QUANTA: u32 = 100;
const DRIFT_HIGH_FRAMES: usize = (SAMPLE_RATE_HZ * 60) / 1000;
const DRIFT_HIGH_TARGET: usize = (SAMPLE_RATE_HZ * 30) / 1000;
const DRIFT_LOW_FRAMES: usize = (SAMPLE_RATE_HZ * 5) / 1000;
const DRIFT_LOW_REWIND: usize = (SAMPLE_RATE_HZ * 20) / 1000;
/// Quanta processados em silêncio depois que a fonte para, para a cauda dos efeitos sair inteira.
const FILTER_TAIL_QUANTA: usize = 10;
const PLUGIN_TAIL_QUANTA: usize = 400; // 4 s de reverb/eco
/// Atraso máximo de um canal: +20 000 ms (maior offset) mais 950 ms de compensação, que é o
/// teto para offsets negativos (ver [`compensation_ms`]). Em 48 kHz estéreo f32 isso ocupa
/// cerca de 8 MB por canal, e só é alocado para canais que realmente têm atraso.
const MAX_DELAY_MS: usize = 20_000 + 950;
const MAX_DELAY_FRAMES: usize = SAMPLE_RATE_HZ * MAX_DELAY_MS / 1000;
const MUTED_SPEECH_DB: f32 = -35.0;
const MUTED_SPEECH_HOLD_QUANTUMS: u32 = 120; // 120 * 10 ms = 1.2 s

#[derive(Debug, Clone)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: String, // "input" | "output"
    pub is_default: bool,
}

#[inline]
pub fn db_to_linear(db: f32) -> f32 {
    if db <= MIN_DB {
        0.0
    } else {
        10.0_f32.powf(db / 20.0)
    }
}

#[inline]
pub fn linear_to_db(v: f32) -> f32 {
    if v <= 0.000_001 {
        MIN_DB
    } else {
        (20.0 * v.log10()).clamp(MIN_DB, MAX_DB)
    }
}

/// Ganhos (esquerda, direita) do balanço estéreo com lei de potência constante (seno/cosseno,
/// como o OBS). Cada lado é limitado a 1: o centro é unitário nos dois lados e o lado oposto
/// ao balanço é atenuado até silêncio em ±1.
pub fn balance_gains(balance: f32) -> (f32, f32) {
    let a = (balance.clamp(-1.0, 1.0) + 1.0) * FRAC_PI_4;
    ((a.cos() * SQRT_2).min(1.0), (a.sin() * SQRT_2).min(1.0))
}

/// Mono: média de L e R, aplicada aos dois lados.
#[inline]
pub fn mono_downmix(l: f32, r: f32) -> f32 {
    0.5 * (l + r)
}

/// Queda do medidor em dB por segundo (valores do OBS).
pub fn meter_decay_db_per_s(decay: MeterDecay) -> f32 {
    match decay {
        MeterDecay::Fast => 23.53,
        MeterDecay::Medium => 11.76,
        MeterDecay::Slow => 8.57,
    }
}

// ------------------------------------------------------------------ Pico verdadeiro (4x)

const TP_PHASES: usize = 4;
const TP_TAPS: usize = 12;
const TP_RING: usize = 16;

/// Detector de pico verdadeiro (inter-amostra) por interpolação polifásica 4×.
/// Filtro sinc janelado (Hann) de 48 taps; cada fase tem 12 coeficientes. A fase 0 é a própria
/// amostra (já coberta pelo pico de amostra), então só as fases 1..=3 são avaliadas.
pub struct TruePeakDetector {
    phases: [[f32; TP_TAPS]; TP_PHASES],
    hist: [[f32; TP_RING]; 2],
    pos: usize,
}

impl TruePeakDetector {
    pub fn new() -> Self {
        let total = TP_PHASES * TP_TAPS;
        let center = (total as f64 - 1.0) / 2.0;
        // Corte em fs/2 (Nyquist do programa), normalizado à taxa sobreamostrada 4·fs.
        let fc = 0.125_f64;
        let mut proto = vec![0.0_f64; total];
        for (n, h) in proto.iter_mut().enumerate() {
            let x = n as f64 - center;
            let sinc = if x.abs() < 1e-12 {
                1.0
            } else {
                (std::f64::consts::PI * 2.0 * fc * x).sin() / (std::f64::consts::PI * 2.0 * fc * x)
            };
            let win =
                0.5 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / (total as f64 - 1.0)).cos();
            *h = 2.0 * fc * sinc * win;
        }
        // Ganho CC unitário em cada fase (um interpolador correto reproduz a amostra constante).
        let mut phases = [[0.0_f32; TP_TAPS]; TP_PHASES];
        for (p, row) in phases.iter_mut().enumerate() {
            let phase_sum: f64 = (0..TP_TAPS).map(|k| proto[p + TP_PHASES * k]).sum();
            for (k, c) in row.iter_mut().enumerate() {
                *c = (proto[p + TP_PHASES * k] / phase_sum) as f32;
            }
        }
        Self {
            phases,
            hist: [[0.0; TP_RING]; 2],
            pos: 0,
        }
    }

    /// Insere um frame estéreo e devolve o maior pico (linear) entre as amostras e as
    /// interpolações de fase 1..=3. Sem alocação.
    pub fn push(&mut self, l: f32, r: f32) -> f32 {
        self.pos = (self.pos + 1) & (TP_RING - 1);
        self.hist[0][self.pos] = l;
        self.hist[1][self.pos] = r;
        let mut peak = l.abs().max(r.abs());
        for phase in &self.phases[1..] {
            for ch in &self.hist {
                let mut acc = 0.0_f32;
                for (k, c) in phase.iter().enumerate() {
                    acc += c * ch[(self.pos + TP_RING - k) & (TP_RING - 1)];
                }
                peak = peak.max(acc.abs());
            }
        }
        peak
    }
}

impl Default for TruePeakDetector {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------------ Ring Buffer Estéreo Alinhado

/// Ring buffer de áudio f32 estéreo alinhado a frames (8 bytes = L+R).
/// Nunca permite leitura/escrita parcial de frame (sem inversão L/R) nem wraparound silencioso.
/// Todo corte (falta de dados, ressincronização, deriva) passa por fade ou emenda: sem estalo.
pub struct StereoFrameRing {
    buf: Vec<f32>,
    cap_frames: usize,
    read_frame: usize,
    write_frame: usize,
    buffered_frames: usize,
    primed: bool,
    fade_in_remaining: usize,
    byte_tail: [u8; FRAME_BYTES],
    byte_tail_len: usize,
    /// Frames já tocados que continuam íntegros logo antes de `read_frame`.
    history_frames: usize,
    /// Emenda em curso: posição antiga, tocada em fade-out sob a nova.
    splice_frame: usize,
    splice_remaining: usize,
    /// Último frame entregue, de onde parte o fade-out quando os dados acabam.
    last: (f32, f32),
    window_quanta: u32,
    window_min: usize,
    window_pushed: usize,
}

impl StereoFrameRing {
    pub fn new(cap_frames: usize) -> Self {
        let cap = cap_frames.max(QUANTUM_FRAMES * 2);
        Self {
            buf: vec![0.0; cap * CHANNELS],
            cap_frames: cap,
            read_frame: 0,
            write_frame: 0,
            buffered_frames: 0,
            primed: false,
            fade_in_remaining: 0,
            byte_tail: [0u8; FRAME_BYTES],
            byte_tail_len: 0,
            history_frames: 0,
            splice_frame: 0,
            splice_remaining: 0,
            last: (0.0, 0.0),
            window_quanta: 0,
            window_min: usize::MAX,
            window_pushed: 0,
        }
    }

    pub fn buffered_frames(&self) -> usize {
        self.buffered_frames
    }

    /// Empurra bytes crus PCM f32le estéreo preservando sobras menores que 8 bytes (sem corromper alinhamento).
    pub fn push_pcm_bytes(&mut self, bytes: &[u8]) {
        let mut cursor = 0usize;
        if self.byte_tail_len > 0 {
            let need = FRAME_BYTES - self.byte_tail_len;
            let take = need.min(bytes.len());
            self.byte_tail[self.byte_tail_len..self.byte_tail_len + take]
                .copy_from_slice(&bytes[..take]);
            self.byte_tail_len += take;
            cursor += take;
            if self.byte_tail_len == FRAME_BYTES {
                let l = f32::from_le_bytes(self.byte_tail[0..4].try_into().unwrap());
                let r = f32::from_le_bytes(self.byte_tail[4..8].try_into().unwrap());
                self.push_interleaved(&[l, r]);
                self.byte_tail_len = 0;
            }
        }

        let rem = &bytes[cursor..];
        let full_frames = rem.len() / FRAME_BYTES;
        for f in 0..full_frames {
            let off = f * FRAME_BYTES;
            let l = f32::from_le_bytes(rem[off..off + 4].try_into().unwrap());
            let r = f32::from_le_bytes(rem[off + 4..off + 8].try_into().unwrap());
            self.push_frame(l, r);
        }
        let leftover = rem.len() % FRAME_BYTES;
        if leftover > 0 {
            let tail_start = rem.len() - leftover;
            self.byte_tail[..leftover].copy_from_slice(&rem[tail_start..]);
            self.byte_tail_len = leftover;
        }
    }

    /// Empurra amostras intercaladas `[L, R, L, R, ...]` (ignora amostra ímpar solta).
    pub fn push_interleaved(&mut self, samples: &[f32]) {
        let frames = samples.len() / CHANNELS;
        for f in 0..frames {
            self.push_frame(samples[f * 2], samples[f * 2 + 1]);
        }
    }

    #[inline]
    fn push_frame(&mut self, l: f32, r: f32) {
        let l = if l.is_finite() { l } else { 0.0 };
        let r = if r.is_finite() { r } else { 0.0 };

        if self.buffered_frames >= self.cap_frames {
            // Buffer cheio: avança read_frame em 1 frame inteiro (mantém par L/R intacto).
            self.read_frame = (self.read_frame + 1) % self.cap_frames;
            self.buffered_frames -= 1;
        }

        let idx = self.write_frame * CHANNELS;
        self.buf[idx] = l;
        self.buf[idx + 1] = r;
        self.write_frame = (self.write_frame + 1) % self.cap_frames;
        self.buffered_frames += 1;
        self.window_pushed += 1;
        self.history_frames = self
            .history_frames
            .min(self.cap_frames - self.buffered_frames);

        if self.buffered_frames > MAX_RING_FRAMES {
            // Ressincroniza para TARGET_RING_FRAMES sem descartar alinhamento de frame.
            self.skip_ahead(self.buffered_frames - TARGET_RING_FRAMES);
        }
    }

    fn begin_splice(&mut self) {
        // Antes de tocar não há o que emendar.
        if self.primed {
            self.splice_frame = self.read_frame;
            self.splice_remaining = SPLICE_FRAMES;
        }
    }

    /// Pula `frames` de áudio em espera (atrasado demais), emendando com o que tocaria agora.
    fn skip_ahead(&mut self, frames: usize) {
        self.begin_splice();
        self.read_frame = (self.read_frame + frames) % self.cap_frames;
        self.buffered_frames -= frames;
        self.history_frames =
            (self.history_frames + frames).min(self.cap_frames - self.buffered_frames);
    }

    /// Repete `frames` já tocados para recompor a espera, emendando com o que tocaria agora.
    fn rewind(&mut self, frames: usize) {
        self.begin_splice();
        self.read_frame = (self.read_frame + self.cap_frames - frames) % self.cap_frames;
        self.buffered_frames += frames;
        self.history_frames -= frames;
    }

    /// Fim de janela: compensa a diferença entre o relógio da fonte e o do mixer.
    fn correct_drift(&mut self) {
        self.window_quanta += 1;
        self.window_min = self.window_min.min(self.buffered_frames);
        if self.window_quanta < DRIFT_WINDOW_QUANTA {
            return;
        }
        let min = self.window_min;
        // Fonte parando não é deriva: só repete áudio se ela entregou ~1 s neste 1 s.
        let flowing = self.window_pushed * 10 >= DRIFT_WINDOW_QUANTA as usize * QUANTUM_FRAMES * 9;
        self.window_quanta = 0;
        self.window_min = usize::MAX;
        self.window_pushed = 0;
        if min > DRIFT_HIGH_FRAMES {
            self.skip_ahead(min - DRIFT_HIGH_TARGET);
        } else if min < DRIFT_LOW_FRAMES
            && flowing
            && self.history_frames >= DRIFT_LOW_REWIND + SPLICE_FRAMES
        {
            self.rewind(DRIFT_LOW_REWIND);
        }
    }

    /// Próximo frame, já com fade-in e emenda aplicados.
    #[inline]
    fn next_frame(&mut self) -> (f32, f32) {
        let idx = self.read_frame * CHANNELS;
        let (mut l, mut r) = (self.buf[idx], self.buf[idx + 1]);
        if self.splice_remaining > 0 {
            let old = self.splice_frame * CHANNELS;
            let g = self.splice_remaining as f32 / (SPLICE_FRAMES + 1) as f32;
            l += (self.buf[old] - l) * g;
            r += (self.buf[old + 1] - r) * g;
            self.splice_frame = (self.splice_frame + 1) % self.cap_frames;
            self.splice_remaining -= 1;
        }
        if self.fade_in_remaining > 0 {
            let done = MICRO_FADE_FRAMES - self.fade_in_remaining + 1;
            let g = (done as f32 / MICRO_FADE_FRAMES as f32).min(1.0);
            l *= g;
            r *= g;
            self.fade_in_remaining -= 1;
        }
        self.read_frame = (self.read_frame + 1) % self.cap_frames;
        self.buffered_frames -= 1;
        self.history_frames += 1;
        self.last = (l, r);
        (l, r)
    }

    /// Lê um quantum completo (`out.len() / 2` frames). Devolve `false` quando não há áudio.
    /// Se os dados acabam no meio, toca o que resta e desce até o silêncio em 3 ms.
    pub fn read_quantum(&mut self, out: &mut [f32]) -> bool {
        let frames = out.len() / CHANNELS;
        if !self.primed && self.buffered_frames >= TARGET_RING_FRAMES {
            self.primed = true;
            self.fade_in_remaining = MICRO_FADE_FRAMES;
            self.window_quanta = 0;
            self.window_min = usize::MAX;
            self.window_pushed = 0;
        }
        if !self.primed {
            out.fill(0.0);
            return false;
        }

        if self.buffered_frames < frames {
            let have = self.buffered_frames;
            let fade_from = have.saturating_sub(MICRO_FADE_FRAMES).min(frames);
            for f in 0..frames {
                let (l, r) = if self.buffered_frames > 0 {
                    self.next_frame()
                } else {
                    self.last
                };
                let into = (f + 1).saturating_sub(fade_from);
                let g = 1.0 - (into as f32 / MICRO_FADE_FRAMES as f32).min(1.0);
                out[f * 2] = l * g;
                out[f * 2 + 1] = r * g;
            }
            self.primed = false;
            self.splice_remaining = 0;
            self.last = (0.0, 0.0);
            return true;
        }

        for f in 0..frames {
            let (l, r) = self.next_frame();
            out[f * 2] = l;
            out[f * 2 + 1] = r;
        }
        self.correct_drift();
        true
    }
}

// ------------------------------------------------------------------ Blocos DSP Zero-Allocation

/// Linha de atraso estéreo. O buffer é dimensionado pelo atraso pedido em [`set_delay_ms`]
/// (fora do loop de tempo real) e liberado quando o atraso volta a zero.
pub struct StereoDelayLine {
    buf: Vec<f32>,
    write_frame: usize,
    delay_frames: usize,
}

impl StereoDelayLine {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            write_frame: 0,
            delay_frames: 0,
        }
    }

    /// Define o atraso em ms (limitado a [`MAX_DELAY_MS`]). Aloca ou libera o buffer conforme
    /// necessário; não é chamado a partir do processamento de cada quantum.
    pub fn set_delay_ms(&mut self, ms: i32) {
        let clamped = ms.clamp(0, MAX_DELAY_MS as i32) as usize;
        let frames = (clamped * SAMPLE_RATE_HZ / 1000).min(MAX_DELAY_FRAMES);
        self.delay_frames = frames;
        if frames == 0 {
            self.buf = Vec::new();
            self.write_frame = 0;
            return;
        }
        // Um quadro a mais que o atraso: a leitura cai no quadro mais antigo ainda não sobrescrito.
        let needed = (frames + 1) * CHANNELS;
        if self.buf.len() != needed {
            self.buf = vec![0.0; needed];
            self.write_frame = 0;
        }
    }

    /// Memória ocupada pelo buffer, em bytes (para diagnóstico e testes).
    pub fn memory_bytes(&self) -> usize {
        self.buf.capacity() * std::mem::size_of::<f32>()
    }

    #[inline]
    pub fn process_frame(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.delay_frames == 0 {
            return (l, r);
        }
        let cap = self.buf.len() / CHANNELS;
        let w = self.write_frame * CHANNELS;
        self.buf[w] = l;
        self.buf[w + 1] = r;
        let read_frame = (self.write_frame + cap - self.delay_frames) % cap;
        let rd = read_frame * CHANNELS;
        let out = (self.buf[rd], self.buf[rd + 1]);
        self.write_frame = (self.write_frame + 1) % cap;
        out
    }
}

#[derive(Clone, Copy)]
pub struct BiquadFilter {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
    bypass: bool,
}

impl BiquadFilter {
    pub fn bypass() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
            bypass: true,
        }
    }

    pub fn set_highpass(&mut self, freq_hz: f32) {
        if freq_hz <= 0.0 {
            self.bypass = true;
            return;
        }
        self.bypass = false;
        let f = freq_hz.clamp(20.0, 500.0);
        let w0 = 2.0 * PI * f / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * std::f32::consts::FRAC_1_SQRT_2);
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 + cos_w0) * 0.5) / a0;
        self.b1 = (-(1.0 + cos_w0)) / a0;
        self.b2 = ((1.0 + cos_w0) * 0.5) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    pub fn set_low_shelf(&mut self, freq_hz: f32, gain_db: f32) {
        if gain_db.abs() < 0.05 {
            self.bypass = true;
            return;
        }
        self.bypass = false;
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0
            * 0.5
            * ((a + 1.0 / a) * (1.0 / 0.707 - 1.0) + 2.0)
                .max(0.001)
                .sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        self.b0 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        self.b1 = (2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        self.a1 = (-2.0 * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
    }

    pub fn set_peaking(&mut self, freq_hz: f32, q: f32, gain_db: f32) {
        if gain_db.abs() < 0.05 {
            self.bypass = true;
            return;
        }
        self.bypass = false;
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }

    pub fn set_high_shelf(&mut self, freq_hz: f32, gain_db: f32) {
        if gain_db.abs() < 0.05 {
            self.bypass = true;
            return;
        }
        self.bypass = false;
        let a = 10.0_f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / SAMPLE_RATE;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0
            * 0.5
            * ((a + 1.0 / a) * (1.0 / 0.707 - 1.0) + 2.0)
                .max(0.001)
                .sqrt();
        let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha;
        self.b0 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha)) / a0;
        self.b1 = (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha)) / a0;
        self.a1 = (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha) / a0;
    }

    #[inline]
    pub fn process_frame(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.bypass {
            return (l, r);
        }
        let yl = self.b0 * l + self.z1_l;
        self.z1_l = self.b1 * l - self.a1 * yl + self.z2_l;
        self.z2_l = self.b2 * l - self.a2 * yl;

        let yr = self.b0 * r + self.z1_r;
        self.z1_r = self.b1 * r - self.a1 * yr + self.z2_r;
        self.z2_r = self.b2 * r - self.a2 * yr;
        (yl, yr)
    }
}

pub struct NoiseGate {
    enabled: bool,
    threshold_lin: f32,
    attack_coeff: f32,
    release_coeff: f32,
    env_fall_coeff: f32,
    hold_frames: u32,
    env: f32,
    gain: f32,
    hold_left: u32,
}

impl NoiseGate {
    pub fn new() -> Self {
        Self {
            enabled: false,
            threshold_lin: 0.0,
            attack_coeff: 1.0 - (-1.0 / (0.004 * SAMPLE_RATE)).exp(),
            release_coeff: 1.0 - (-1.0 / (0.15 * SAMPLE_RATE)).exp(),
            env_fall_coeff: 1.0 - (-1.0 / (0.02 * SAMPLE_RATE)).exp(),
            hold_frames: (0.08 * SAMPLE_RATE) as u32,
            env: 0.0,
            gain: 1.0,
            hold_left: 0,
        }
    }

    pub fn configure(&mut self, enabled: bool, threshold_db: f32, release_ms: u32) {
        if !enabled || threshold_db <= -99.5 {
            self.enabled = false;
            self.gain = 1.0;
            return;
        }
        self.enabled = true;
        self.threshold_lin = 10.0_f32.powf(threshold_db / 20.0);
        let rel_sec = (release_ms.clamp(10, 2000) as f32) / 1000.0;
        self.release_coeff = 1.0 - (-1.0 / (rel_sec * SAMPLE_RATE)).exp();
    }

    #[inline]
    pub fn process_frame(&mut self, l: f32, r: f32) -> (f32, f32) {
        if !self.enabled {
            return (l, r);
        }
        let peak = l.abs().max(r.abs());
        if peak > self.env {
            self.env = peak;
        } else {
            self.env += (peak - self.env) * self.env_fall_coeff;
        }
        if self.env >= self.threshold_lin {
            self.hold_left = self.hold_frames;
            self.gain += (1.0 - self.gain) * self.attack_coeff;
        } else if self.hold_left > 0 {
            self.hold_left -= 1;
        } else {
            self.gain += (0.0 - self.gain) * self.release_coeff;
        }
        (l * self.gain, r * self.gain)
    }
}

pub struct Compressor {
    enabled: bool,
    threshold_db: f32,
    ratio: f32,
    attack_coeff: f32,
    release_coeff: f32,
    makeup_lin: f32,
    env_db: f32,
}

impl Compressor {
    pub fn new() -> Self {
        Self {
            enabled: false,
            threshold_db: -18.0,
            ratio: 4.0,
            attack_coeff: 1.0 - (-1.0 / (0.006 * SAMPLE_RATE)).exp(),
            release_coeff: 1.0 - (-1.0 / (0.15 * SAMPLE_RATE)).exp(),
            makeup_lin: 1.0,
            env_db: MIN_DB,
        }
    }

    pub fn configure(
        &mut self,
        enabled: bool,
        threshold_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
    ) {
        self.enabled = enabled;
        self.threshold_db = threshold_db.clamp(-60.0, 0.0);
        self.ratio = ratio.clamp(1.0, 20.0);
        let atk = (attack_ms.clamp(0.5, 250.0) / 1000.0) * SAMPLE_RATE;
        let rel = (release_ms.clamp(10.0, 2000.0) / 1000.0) * SAMPLE_RATE;
        self.attack_coeff = 1.0 - (-1.0 / atk).exp();
        self.release_coeff = 1.0 - (-1.0 / rel).exp();
        self.makeup_lin = if enabled {
            db_to_linear(makeup_db)
        } else {
            1.0
        };
    }

    #[inline]
    pub fn process_frame(&mut self, l: f32, r: f32) -> (f32, f32) {
        if !self.enabled {
            return (l, r);
        }
        let peak = l.abs().max(r.abs());
        let level_db = linear_to_db(peak);
        let coeff = if level_db > self.env_db {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env_db += (level_db - self.env_db) * coeff;

        let over = (self.env_db - self.threshold_db).max(0.0);
        let gain_reduction_db = over * (1.0 - 1.0 / self.ratio);
        let gain = db_to_linear(-gain_reduction_db) * self.makeup_lin;
        (l * gain, r * gain)
    }
}

pub struct Limiter {
    enabled: bool,
    ceiling_lin: f32,
    gain: f32,
    release_coeff: f32,
}

impl Limiter {
    pub fn new() -> Self {
        Self {
            enabled: false,
            ceiling_lin: db_to_linear(-1.0),
            gain: 1.0,
            release_coeff: 1.0 - (-1.0 / (0.06 * SAMPLE_RATE)).exp(),
        }
    }

    pub fn configure(&mut self, enabled: bool, ceiling_db: f32) {
        self.enabled = enabled;
        self.ceiling_lin = db_to_linear(ceiling_db.clamp(-12.0, 0.0)).max(0.01);
        if !enabled {
            self.gain = 1.0;
        }
    }

    #[inline]
    pub fn process_frame(&mut self, l: f32, r: f32) -> (f32, f32) {
        if !self.enabled {
            return (l, r);
        }
        let peak = l.abs().max(r.abs());
        let target_gain = if peak > self.ceiling_lin {
            self.ceiling_lin / peak
        } else {
            1.0
        };
        if target_gain < self.gain {
            self.gain = target_gain;
        } else {
            self.gain += (1.0 - self.gain) * self.release_coeff;
            if self.gain > 0.9999 {
                self.gain = 1.0;
            }
        }
        (
            (l * self.gain).clamp(-self.ceiling_lin, self.ceiling_lin),
            (r * self.gain).clamp(-self.ceiling_lin, self.ceiling_lin),
        )
    }
}

/// Limitador de um barramento: transparente abaixo de 0 dBFS. Substitui o corte seco, que
/// distorcia quando a soma dos canais passava do teto.
struct BusLimiter(Limiter);

impl BusLimiter {
    fn new() -> Self {
        let mut lim = Limiter::new();
        lim.configure(true, 0.0);
        Self(lim)
    }

    fn process(&mut self, block: &mut [f32]) {
        for frame in block.as_chunks_mut::<CHANNELS>().0 {
            (frame[0], frame[1]) = self.0.process_frame(frame[0], frame[1]);
        }
    }
}

// ------------------------------------------------------------------ Faixas de áudio

/// Soma o bloco pós-fader/pós-filtro de um canal em cada faixa de saída que o canal ocupa e que
/// está calculada (`mask`). `gain` é 0 quando o canal não entra no Program (mudo, só monitor ou
/// fora de cena), então uma faixa nunca recebe áudio que o Program Bus não recebe.
/// Função pura: não depende do estado do canal além da máscara e do bloco.
pub fn mix_into_tracks(
    bufs: &mut [Vec<f32>],
    mask: u8,
    channel_tracks: u8,
    gain: f32,
    block: &[f32],
) {
    let bits = mask & channel_tracks & ALL_TRACKS_MASK;
    if bits == 0 || gain == 0.0 {
        return;
    }
    for (t, buf) in bufs.iter_mut().enumerate().take(AUDIO_TRACKS) {
        if bits & (1 << t) == 0 {
            continue;
        }
        for (o, s) in buf.iter_mut().zip(block) {
            *o += s * gain;
        }
    }
}

/// Buffers de saída por faixa de um quantum. `mask` (bit 0 = faixa 1) escolhe quais faixas
/// são calculadas: faixa sem assinante não gasta CPU.
pub struct TrackBuffers {
    pub mask: u8,
    pub bufs: Vec<Vec<f32>>,
    limiters: Vec<BusLimiter>,
}

impl TrackBuffers {
    pub fn new() -> Self {
        Self {
            mask: 0,
            bufs: (0..AUDIO_TRACKS)
                .map(|_| vec![0.0; QUANTUM_SAMPLES])
                .collect(),
            limiters: (0..AUDIO_TRACKS).map(|_| BusLimiter::new()).collect(),
        }
    }

    /// Faixa 1..=6 do último quantum processado (zeros se a faixa não foi calculada).
    pub fn track(&self, track: u8) -> &[f32] {
        &self.bufs[usize::from(track.clamp(1, AUDIO_TRACKS as u8)) - 1]
    }

    fn prepare(&mut self) {
        for (t, buf) in self.bufs.iter_mut().enumerate() {
            if self.mask & (1 << t) != 0 {
                buf.fill(0.0);
            }
        }
    }

    fn finish(&mut self) {
        for (t, (buf, lim)) in self.bufs.iter_mut().zip(&mut self.limiters).enumerate() {
            if self.mask & (1 << t) != 0 {
                lim.process(buf);
            }
        }
    }
}

impl Default for TrackBuffers {
    fn default() -> Self {
        Self::new()
    }
}

/// Compensação global para offsets negativos (avanço), no mesmo modelo do OBS: um canal não
/// pode ser adiantado, então todos os outros canais são atrasados pelo maior módulo entre os
/// offsets negativos (no máximo 950 ms). Assim o alinhamento relativo fica correto.
/// Cada canal recebe `sync_offset_ms + compensation_ms(...)` de atraso efetivo.
pub fn compensation_ms(offsets: impl Iterator<Item = i32>) -> i32 {
    offsets.min().unwrap_or(0).min(0).saturating_neg().min(950)
}

// ------------------------------------------------------------------ Channel Strip & Mixer Engine

/// Ganhos que mudam com um clique ou um arraste. São aplicados em rampa ao longo do quantum:
/// trocar o valor de uma vez faz um degrau na onda, ouvido como estalo.
#[derive(Clone, Copy, PartialEq)]
struct StripGains {
    pre: f32,
    fader: f32,
    program: f32,
    monitor: f32,
    left: f32,
    right: f32,
}

impl StripGains {
    #[inline]
    fn lerp(self, to: Self, t: f32) -> Self {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Self {
            pre: mix(self.pre, to.pre),
            fader: mix(self.fader, to.fader),
            program: mix(self.program, to.program),
            monitor: mix(self.monitor, to.monitor),
            left: mix(self.left, to.left),
            right: mix(self.right, to.right),
        }
    }
}

struct ChannelStrip {
    config: AudioChannel,
    ring: StereoFrameRing,
    delay: StereoDelayLine,
    highpass: BiquadFilter,
    eq_low: BiquadFilter,
    eq_mid: BiquadFilter,
    eq_high: BiquadFilter,
    gate: NoiseGate,
    compressor: Compressor,
    limiter: Limiter,
    plugins: PluginChain,
    /// Filtros de áudio de plugins WASM deste canal (ver `plugins::run_audio`).
    plugin_fx: Vec<crate::plugins::AudioFx>,
    plugin_scratch: Vec<f32>,
    pre_gain_lin: f32,
    fader_lin: f32,
    duck_gain: f32,
    duck_target_lin: f32,
    duck_attack_coeff: f32,
    duck_release_coeff: f32,
    in_scene: bool,
    /// Ganhos do fim do quantum anterior (`None` até o primeiro).
    gains: Option<StripGains>,
    /// Quanta que ainda faltam processar depois do fim do áudio de entrada.
    tail_quanta: usize,
    quantum_buf: Vec<f32>,
    left_buf: Vec<f32>,
    right_buf: Vec<f32>,
    /// Bloco estéreo deste canal como ele entra no Program Bus, usado para as faixas (ver [`mix_into_tracks`]).
    post_buf: Vec<f32>,
    /// Mono antes do balanço (`AudioChannel::mono`).
    mono: bool,
    /// Ganhos do balanço (esquerda, direita), já com a lei de potência constante.
    balance_gains: (f32, f32),
    true_peak: TruePeakDetector,
    last_input_db: f32,
    last_peak_db: f32,
    /// Pico mostrado no medidor: amostra ou pico verdadeiro, conforme `PeakMeter`.
    meter_peak_db: f32,
    muted_speech_quantums: u32,
    muted_speech_active: bool,
    status: AudioChannelStatus,
}

impl ChannelStrip {
    fn new(ch: AudioChannel, comp_ms: i32) -> Self {
        let mut strip = Self {
            status: AudioChannelStatus {
                id: ch.id.clone(),
                state: "off".to_string(),
                message: None,
            },
            config: ch.clone(),
            ring: StereoFrameRing::new(RING_CAP_FRAMES),
            delay: StereoDelayLine::new(),
            highpass: BiquadFilter::bypass(),
            eq_low: BiquadFilter::bypass(),
            eq_mid: BiquadFilter::bypass(),
            eq_high: BiquadFilter::bypass(),
            gate: NoiseGate::new(),
            compressor: Compressor::new(),
            limiter: Limiter::new(),
            plugins: PluginChain::new(),
            plugin_fx: Vec::new(),
            plugin_scratch: Vec::with_capacity(2 * QUANTUM_FRAMES),
            pre_gain_lin: 1.0,
            fader_lin: 1.0,
            duck_gain: 1.0,
            duck_target_lin: 1.0,
            duck_attack_coeff: 1.0 - (-1.0 / (0.015 * SAMPLE_RATE)).exp(),
            duck_release_coeff: 1.0 - (-1.0 / (0.35 * SAMPLE_RATE)).exp(),
            in_scene: true,
            gains: None,
            tail_quanta: 0,
            quantum_buf: vec![0.0; QUANTUM_SAMPLES],
            left_buf: vec![0.0; QUANTUM_FRAMES],
            right_buf: vec![0.0; QUANTUM_FRAMES],
            post_buf: vec![0.0; QUANTUM_SAMPLES],
            mono: false,
            balance_gains: (1.0, 1.0),
            true_peak: TruePeakDetector::new(),
            last_input_db: MIN_DB,
            last_peak_db: MIN_DB,
            meter_peak_db: MIN_DB,
            muted_speech_quantums: 0,
            muted_speech_active: false,
        };
        strip.update_config(ch, comp_ms);
        strip
    }

    fn update_config(&mut self, mut ch: AudioChannel, comp_ms: i32) {
        ch.normalize();
        self.delay.set_delay_ms(ch.sync_offset_ms + comp_ms);
        self.highpass.set_highpass(ch.filters.highpass_hz);
        if ch.filters.eq_enabled {
            self.eq_low.set_low_shelf(100.0, ch.filters.eq_low_db);
            self.eq_mid.set_peaking(1000.0, 1.0, ch.filters.eq_mid_db);
            self.eq_high.set_high_shelf(8000.0, ch.filters.eq_high_db);
        } else {
            self.eq_low = BiquadFilter::bypass();
            self.eq_mid = BiquadFilter::bypass();
            self.eq_high = BiquadFilter::bypass();
        }
        self.gate.configure(
            ch.filters.gate.enabled,
            ch.filters.gate.threshold_db,
            ch.filters.gate.release_ms,
        );
        self.compressor.configure(
            ch.filters.compressor.enabled,
            ch.filters.compressor.threshold_db,
            ch.filters.compressor.ratio,
            ch.filters.compressor.attack_ms,
            ch.filters.compressor.release_ms,
            ch.filters.compressor.makeup_db,
        );
        self.limiter
            .configure(ch.filters.limiter.enabled, ch.filters.limiter.ceiling_db);
        self.plugins
            .sync_slots(&ch.filters.plugins, SAMPLE_RATE, QUANTUM_FRAMES);
        // Fora do loop de tempo real: resolve as instâncias dos plugins deste canal.
        self.plugin_fx = resolve_plugin_fx(&ch.plugin_filters);
        self.pre_gain_lin = db_to_linear(ch.filters.gain_db);
        self.fader_lin = db_to_linear(ch.volume_db);
        self.duck_target_lin = db_to_linear(ch.filters.ducking_amount_db);
        self.mono = ch.mono;
        self.balance_gains = balance_gains(ch.balance);
        let rel_sec = (ch.filters.ducking_release_ms.clamp(50, 5000) as f32) / 1000.0;
        self.duck_release_coeff = 1.0 - (-1.0 / (rel_sec * SAMPLE_RATE)).exp();
        self.config = ch;
    }

    fn process_quantum(
        &mut self,
        ducking_triggers: &HashMap<String, bool>,
        default_mic_active: bool,
        program_out: &mut [f32],
        monitor_out: &mut [f32],
        tracks: &mut TrackBuffers,
        true_peak: bool,
    ) {
        let has_audio = self.ring.read_quantum(&mut self.quantum_buf);
        if has_audio {
            // Atraso, filtros e plugins ainda têm som para soltar depois que a fonte para.
            let plugins = self.plugins.slot_count() > 0 || !self.plugin_fx.is_empty();
            self.tail_quanta = self.delay.delay_frames.div_ceil(QUANTUM_FRAMES)
                + FILTER_TAIL_QUANTA
                + if plugins { PLUGIN_TAIL_QUANTA } else { 0 };
        } else if self.tail_quanta > 0 {
            self.tail_quanta -= 1;
        } else {
            self.gains = None;
            self.last_input_db = MIN_DB;
            self.last_peak_db = MIN_DB;
            self.meter_peak_db = MIN_DB;
            if self.muted_speech_quantums > 0 {
                self.muted_speech_quantums = 0;
                self.muted_speech_active = false;
            }
            return;
        }

        let duck_active = self.config.filters.ducking_enabled
            && match self.config.filters.ducking_source_id.as_deref() {
                Some(src) if !src.is_empty() => *ducking_triggers.get(src).unwrap_or(&false),
                _ => default_mic_active,
            };
        let target_duck = if duck_active {
            self.duck_target_lin
        } else {
            1.0
        };

        let muted = self.config.muted || !self.in_scene;
        let to_program = if self.config.monitor == AudioMonitorMode::MonitorOnly || muted {
            0.0
        } else {
            1.0
        };
        let to_monitor = if self.config.monitor == AudioMonitorMode::Off || muted {
            0.0
        } else {
            1.0
        };

        let (left, right) = self.balance_gains;
        let to = StripGains {
            pre: self.pre_gain_lin,
            fader: self.fader_lin,
            program: to_program,
            monitor: to_monitor,
            left,
            right,
        };
        let from = self.gains.replace(to).unwrap_or(to);
        let ramping = from != to;
        let gains_at = |f: usize| {
            if ramping {
                from.lerp(to, (f + 1) as f32 / QUANTUM_FRAMES as f32)
            } else {
                to
            }
        };

        let mut raw_peak = 0.0_f32;
        let mut out_peak = 0.0_f32;
        let mut tp_peak = 0.0_f32;

        // Faixas só são preenchidas quando alguma delas tem assinante e este canal entra nelas.
        let want_tracks = tracks.mask & self.config.tracks != 0;

        // Pass 1: delay -> HPF -> EQ3 -> Gate -> Compressor -> Pre-Gain
        for f in 0..QUANTUM_FRAMES {
            let l0 = self.quantum_buf[f * 2];
            let r0 = self.quantum_buf[f * 2 + 1];

            let (dl, dr) = self.delay.process_frame(l0, r0);
            let (hl, hr) = self.highpass.process_frame(dl, dr);
            raw_peak = raw_peak.max(hl.abs().max(hr.abs()));

            let (el1, er1) = self.eq_low.process_frame(hl, hr);
            let (el2, er2) = self.eq_mid.process_frame(el1, er1);
            let (el3, er3) = self.eq_high.process_frame(el2, er2);
            let (gl, gr) = self.gate.process_frame(el3, er3);
            let (cl, cr) = self.compressor.process_frame(gl, gr);

            let pre = gains_at(f).pre;
            self.left_buf[f] = cl * pre;
            self.right_buf[f] = cr * pre;
        }

        // Pass 2: Cadeia de plugins VST3 / CLAP (com proteção contra panic/NaN e wet/dry)
        if self.plugins.slot_count() > 0 {
            self.plugins.process_block(
                &mut self.left_buf[..QUANTUM_FRAMES],
                &mut self.right_buf[..QUANTUM_FRAMES],
            );
        }

        // Pass 2b: filtros de áudio de plugins WASM (orçamento de tempo; ver `plugins::run_audio`)
        if !self.plugin_fx.is_empty() {
            crate::plugins::run_audio(
                &mut self.plugin_fx,
                &mut self.left_buf[..QUANTUM_FRAMES],
                &mut self.right_buf[..QUANTUM_FRAMES],
                &mut self.plugin_scratch,
            );
        }

        // Pass 3: Limiter -> Sidechain Ducking -> Fader -> Mono -> Balanço -> Barramentos
        for f in 0..QUANTUM_FRAMES {
            let (ll, lr) = self
                .limiter
                .process_frame(self.left_buf[f], self.right_buf[f]);

            let coeff = if target_duck < self.duck_gain {
                self.duck_attack_coeff
            } else {
                self.duck_release_coeff
            };
            self.duck_gain += (target_duck - self.duck_gain) * coeff;

            let g = gains_at(f);
            let mut post_l = ll * g.fader * self.duck_gain;
            let mut post_r = lr * g.fader * self.duck_gain;
            if self.mono {
                let m = mono_downmix(post_l, post_r);
                post_l = m;
                post_r = m;
            }
            post_l *= g.left;
            post_r *= g.right;

            if !muted {
                out_peak = out_peak.max(post_l.abs().max(post_r.abs()));
            }
            if true_peak {
                tp_peak = tp_peak.max(self.true_peak.push(post_l, post_r));
            }

            let (prog_l, prog_r) = (post_l * g.program, post_r * g.program);
            program_out[f * 2] += prog_l;
            program_out[f * 2 + 1] += prog_r;
            monitor_out[f * 2] += post_l * g.monitor;
            monitor_out[f * 2 + 1] += post_r * g.monitor;
            if want_tracks {
                self.post_buf[f * 2] = prog_l;
                self.post_buf[f * 2 + 1] = prog_r;
            }
        }

        // Faixas: o mesmo bloco que entrou no Program Bus, só para as faixas assinadas.
        let audible = from.program != 0.0 || to.program != 0.0;
        mix_into_tracks(
            &mut tracks.bufs,
            tracks.mask,
            self.config.tracks,
            if audible { 1.0 } else { 0.0 },
            &self.post_buf,
        );

        self.last_input_db = linear_to_db(raw_peak);
        self.last_peak_db = if muted {
            MIN_DB
        } else {
            linear_to_db(out_peak)
        };
        self.meter_peak_db = if muted {
            MIN_DB
        } else {
            linear_to_db(out_peak.max(tp_peak))
        };

        if self.config.kind == AudioChannelKind::Mic
            && self.config.muted
            && self.in_scene
            && self.last_input_db > MUTED_SPEECH_DB
        {
            self.muted_speech_quantums = self.muted_speech_quantums.saturating_add(1);
            if self.muted_speech_quantums >= MUTED_SPEECH_HOLD_QUANTUMS {
                self.muted_speech_active = true;
            }
        } else {
            self.muted_speech_quantums = 0;
            self.muted_speech_active = false;
        }
    }
}

/// Motor completo de áudio nativo em Rust (substitui `AudioMixerEngine.ts`, `audio-worklets.ts` e `audio-apps.ts`).
/// Biquad direto forma I (coeficientes normalizados, a0 = 1).
#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    x1: f64,
    x2: f64,
    y1: f64,
    y2: f64,
}

impl Biquad {
    const fn new(b: [f64; 3], a: [f64; 2]) -> Self {
        Self {
            b0: b[0],
            b1: b[1],
            b2: b[2],
            a1: a[0],
            a2: a[1],
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    #[inline]
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Medidor de loudness ITU-R BS.1770-4 para o bus de programa estéreo @ 48 kHz.
///
/// Ponderação K (pré-filtro shelving + RLB high-pass), energia média por quantum de 10 ms e
/// janelas deslizantes momentânea (400 ms) e de curto prazo (3 s), sem gating (como os
/// medidores M/S de broadcast).
#[derive(Debug, Clone)]
pub struct LoudnessMeter {
    stages: [[Biquad; 2]; 2],
    blocks: std::collections::VecDeque<f64>,
    pub peak_db: f32,
}

/// Coeficientes K-weighting da norma para 48 kHz.
const K_SHELF: ([f64; 3], [f64; 2]) = (
    [
        1.535_124_859_586_97,
        -2.691_696_189_406_38,
        1.198_392_810_852_85,
    ],
    [-1.690_659_293_182_41, 0.732_480_774_215_85],
);
const K_HIGHPASS: ([f64; 3], [f64; 2]) = (
    [1.0, -2.0, 1.0],
    [-1.990_047_454_833_98, 0.990_072_250_366_21],
);
const SHORT_TERM_BLOCKS: usize = 300; // 3 s em quanta de 10 ms
const MOMENTARY_BLOCKS: usize = 40; // 400 ms

impl Default for LoudnessMeter {
    fn default() -> Self {
        let chain = [
            Biquad::new(K_SHELF.0, K_SHELF.1),
            Biquad::new(K_HIGHPASS.0, K_HIGHPASS.1),
        ];
        Self {
            stages: [chain, chain],
            blocks: std::collections::VecDeque::with_capacity(SHORT_TERM_BLOCKS + 1),
            peak_db: -120.0,
        }
    }
}

impl LoudnessMeter {
    /// Acumula um bloco intercalado estéreo.
    pub fn push_interleaved(&mut self, samples: &[f32]) {
        let frames = samples.len() / 2;
        if frames == 0 {
            return;
        }
        let mut energy = 0.0f64;
        let mut peak = 0.0f32;
        for f in samples.as_chunks::<2>().0 {
            for (ch, &s) in f.iter().enumerate() {
                peak = peak.max(s.abs());
                let [a, b] = &mut self.stages[ch];
                let y = b.run(a.run(f64::from(s)));
                energy += y * y;
            }
        }
        self.blocks.push_back(energy / frames as f64);
        while self.blocks.len() > SHORT_TERM_BLOCKS {
            self.blocks.pop_front();
        }
        self.peak_db = if peak > 1e-6 {
            20.0 * peak.log10()
        } else {
            -120.0
        };
    }

    fn lufs_over(&self, n: usize) -> Option<f32> {
        if self.blocks.len() < n.min(MOMENTARY_BLOCKS) {
            return None;
        }
        let take = n.min(self.blocks.len());
        let mean: f64 = self.blocks.iter().rev().take(take).sum::<f64>() / take as f64;
        if mean <= 1e-12 {
            return Some(-70.0);
        }
        Some((-0.691 + 10.0 * mean.log10()).max(-70.0) as f32)
    }

    /// Loudness momentânea (400 ms) em LUFS.
    pub fn momentary(&self) -> Option<f32> {
        self.lufs_over(MOMENTARY_BLOCKS)
    }

    /// Loudness de curto prazo (3 s) em LUFS.
    pub fn short_term(&self) -> Option<f32> {
        self.lufs_over(SHORT_TERM_BLOCKS)
    }
}

pub struct AudioMixerEngine {
    program_meter: LoudnessMeter,
    settings: AudioMixerSettings,
    strips: HashMap<String, ChannelStrip>,
    order: Vec<String>,
    live_mics: Vec<String>,
    used_mics: Vec<String>,
    duck_triggers: HashMap<String, bool>,
    true_peak: bool,
    program_limiter: BusLimiter,
    monitor_limiter: BusLimiter,
}

/// Instâncias dos filtros de plugin de um canal, resolvidas fora do loop de tempo real.
fn resolve_plugin_fx(refs: &[crate::protocol::PluginFilterRef]) -> Vec<crate::plugins::AudioFx> {
    if refs.is_empty() {
        Vec::new()
    } else {
        crate::plugins::host().resolve_audio(refs)
    }
}

impl AudioMixerEngine {
    pub fn new(initial: AudioMixerSettings) -> Self {
        let mut engine = Self {
            program_meter: LoudnessMeter::default(),
            settings: initial.clone(),
            strips: HashMap::new(),
            order: Vec::new(),
            live_mics: Vec::new(),
            used_mics: Vec::new(),
            duck_triggers: HashMap::new(),
            true_peak: false,
            program_limiter: BusLimiter::new(),
            monitor_limiter: BusLimiter::new(),
        };
        engine.apply_settings(initial);
        engine
    }

    pub fn apply_settings(&mut self, mut next: AudioMixerSettings) {
        next.normalize();
        let wanted_ids: Vec<String> = next.channels.iter().map(|c| c.id.clone()).collect();
        self.strips
            .retain(|id, _| wanted_ids.iter().any(|w| w == id));
        self.order = wanted_ids;

        let comp_ms = compensation_ms(next.channels.iter().map(|c| c.sync_offset_ms));
        for ch in &next.channels {
            if let Some(strip) = self.strips.get_mut(&ch.id) {
                strip.update_config(ch.clone(), comp_ms);
            } else {
                self.strips
                    .insert(ch.id.clone(), ChannelStrip::new(ch.clone(), comp_ms));
            }
        }
        self.settings = next;
        self.refresh_scene_mics();
    }

    /// Refaz a resolução dos filtros de plugin de todos os canais. Necessário quando um plugin é
    /// ativado, desativado, removido ou recarregado: as instâncias ficam presas ao canal até aqui.
    pub fn refresh_plugin_filters(&mut self) {
        for strip in self.strips.values_mut() {
            strip.plugin_fx = resolve_plugin_fx(&strip.config.plugin_filters);
        }
    }

    pub fn set_scene_mics(&mut self, live: Vec<String>, used: Vec<String>) {
        self.live_mics = live;
        self.used_mics = used;
        self.refresh_scene_mics();
    }

    fn refresh_scene_mics(&mut self) {
        let has_scene_mics = !self.used_mics.is_empty();
        for strip in self.strips.values_mut() {
            strip.in_scene = if strip.config.kind == AudioChannelKind::Mic && has_scene_mics {
                self.live_mics.iter().any(|id| id == &strip.config.id)
            } else if strip.config.kind == AudioChannelKind::PartyVoice {
                self.settings.party_voice_enabled
            } else {
                true
            };
        }
    }

    pub fn set_channel_status(&mut self, id: &str, state: &str, message: Option<String>) {
        if let Some(strip) = self.strips.get_mut(id) {
            strip.status = AudioChannelStatus {
                id: id.to_string(),
                state: state.to_string(),
                message,
            };
        }
    }

    pub fn statuses(&self) -> Vec<AudioChannelStatus> {
        self.order
            .iter()
            .filter_map(|id| self.strips.get(id).map(|s| s.status.clone()))
            .collect()
    }

    pub fn push_external_pcm(&mut self, channel_id: &str, interleaved_f32: &[f32]) {
        if let Some(strip) = self.strips.get_mut(channel_id) {
            strip.ring.push_interleaved(interleaved_f32);
        }
    }

    pub fn push_external_pcm_bytes(&mut self, channel_id: &str, pcm_bytes: &[u8]) {
        if let Some(strip) = self.strips.get_mut(channel_id) {
            strip.ring.push_pcm_bytes(pcm_bytes);
        }
    }

    /// Processa 1 quantum (480 frames = 10ms @ 48kHz estéreo) somando no Program Bus e Monitor Bus.
    pub fn process_quantum(&mut self, program_out: &mut [f32], monitor_out: &mut [f32]) {
        self.process_quantum_tracks(program_out, monitor_out, &mut TrackBuffers::default());
    }

    /// Como [`Self::process_quantum`], e também preenche as faixas indicadas em `tracks.mask`.
    /// O Program Bus não depende das faixas: continua sendo a mistura de todos os canais não mudos.
    pub fn process_quantum_tracks(
        &mut self,
        program_out: &mut [f32],
        monitor_out: &mut [f32],
        tracks: &mut TrackBuffers,
    ) {
        self.process_quantum_with(program_out, monitor_out, tracks, |_, _, _| {});
    }

    /// Como [`Self::process_quantum_tracks`], chamando `extra` com a soma dos canais antes do
    /// limitador e dos medidores (sons avulsos, como o de uma vinheta de transição).
    pub fn process_quantum_with(
        &mut self,
        program_out: &mut [f32],
        monitor_out: &mut [f32],
        tracks: &mut TrackBuffers,
        extra: impl FnOnce(&mut [f32], &mut [f32], &mut TrackBuffers),
    ) {
        debug_assert!(program_out.len() >= QUANTUM_SAMPLES);
        debug_assert!(monitor_out.len() >= QUANTUM_SAMPLES);
        program_out[..QUANTUM_SAMPLES].fill(0.0);
        monitor_out[..QUANTUM_SAMPLES].fill(0.0);
        tracks.prepare();

        // Passagem 1: processa microfones e PartyVoice primeiro para alimentar sidechain de Ducking.
        self.duck_triggers.clear();
        let mut any_mic_active = false;
        for id in &self.order {
            let Some(strip) = self.strips.get_mut(id) else {
                continue;
            };
            if matches!(
                strip.config.kind,
                AudioChannelKind::Mic | AudioChannelKind::PartyVoice
            ) {
                strip.process_quantum(
                    &HashMap::new(),
                    false,
                    &mut program_out[..QUANTUM_SAMPLES],
                    &mut monitor_out[..QUANTUM_SAMPLES],
                    tracks,
                    self.true_peak,
                );
                let speaking = strip.config.kind == AudioChannelKind::Mic
                    && !strip.config.muted
                    && strip.in_scene
                    && strip.last_peak_db > -42.0;
                if speaking {
                    any_mic_active = true;
                }
                self.duck_triggers.insert(id.clone(), speaking);
            }
        }

        // Passagem 2: processa desktop e apps com sidechain ducking aplicado.
        for id in &self.order {
            let Some(strip) = self.strips.get_mut(id) else {
                continue;
            };
            if matches!(
                strip.config.kind,
                AudioChannelKind::Desktop | AudioChannelKind::App | AudioChannelKind::Media
            ) {
                strip.process_quantum(
                    &self.duck_triggers,
                    any_mic_active,
                    &mut program_out[..QUANTUM_SAMPLES],
                    &mut monitor_out[..QUANTUM_SAMPLES],
                    tracks,
                    self.true_peak,
                );
            }
        }

        extra(program_out, monitor_out, tracks);

        self.program_limiter
            .process(&mut program_out[..QUANTUM_SAMPLES]);
        self.program_meter
            .push_interleaved(&program_out[..QUANTUM_SAMPLES]);
        self.monitor_limiter
            .process(&mut monitor_out[..QUANTUM_SAMPLES]);
        tracks.finish();
    }

    /// Escolhe o pico exibido nos medidores: amostra (padrão) ou pico verdadeiro 4×.
    pub fn set_peak_meter(&mut self, mode: PeakMeter) {
        self.true_peak = mode == PeakMeter::TruePeak;
    }

    pub fn read_levels(&self) -> Vec<AudioLevelSample> {
        self.order
            .iter()
            .filter_map(|id| {
                self.strips.get(id).map(|s| AudioLevelSample {
                    id: id.clone(),
                    peak_db: s.meter_peak_db,
                    input_db: s.last_input_db,
                    muted_speech: s.muted_speech_active,
                    lufs_momentary: None,
                    lufs_short_term: None,
                })
            })
            .chain(std::iter::once(AudioLevelSample {
                id: crate::protocol::PROGRAM_BUS_LEVEL_ID.to_string(),
                peak_db: self.program_meter.peak_db,
                input_db: self.program_meter.peak_db,
                muted_speech: false,
                lufs_momentary: self.program_meter.momentary(),
                lufs_short_term: self.program_meter.short_term(),
            }))
            .collect()
    }

    pub fn is_mic_muted_speaking(&self) -> bool {
        self.strips.values().any(|s| s.muted_speech_active)
    }

    pub fn set_plugin_param(
        &mut self,
        channel_id: &str,
        slot_id: &str,
        param_id: u32,
        value: f32,
    ) -> Result<(), String> {
        let Some(strip) = self.strips.get_mut(channel_id) else {
            return Err(format!("Canal de áudio '{channel_id}' não encontrado."));
        };
        strip.plugins.set_param(slot_id, param_id, value)
    }

    pub fn open_plugin_gui(&mut self, channel_id: &str, slot_id: &str) -> Result<(), String> {
        let Some(strip) = self.strips.get_mut(channel_id) else {
            return Err(format!("Canal de áudio '{channel_id}' não encontrado."));
        };
        strip.plugins.open_gui(slot_id)
    }

    pub fn export_plugin_states(&self, channel_id: &str) -> HashMap<String, String> {
        self.strips
            .get(channel_id)
            .map(|s| s.plugins.export_states())
            .unwrap_or_default()
    }

    /// Lista aplicativos abertos/com áudio ativo via API nativa do SO.
    pub fn list_audio_apps() -> Vec<AudioApp> {
        platform::list_audio_apps()
    }

    /// Lista dispositivos de entrada/saída de áudio para seleção de microfone e monitoramento.
    pub fn list_devices() -> Vec<AudioDeviceInfo> {
        platform::list_devices()
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::collections::{BTreeMap, HashSet};
    use wasapi::{initialize_mta, DeviceEnumerator, Direction, SessionState};
    use windows::core::{BOOL, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowLongW, GetWindowTextW, GetWindowThreadProcessId,
        IsWindowVisible, GWL_EXSTYLE, GW_OWNER, WS_EX_TOOLWINDOW,
    };

    struct Win {
        hwnd: isize,
        pid: u32,
        title: String,
    }

    unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = &mut *(lparam.0 as *mut Vec<Win>);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        if GetWindow(hwnd, GW_OWNER)
            .map(|h| !h.is_invalid())
            .unwrap_or(false)
        {
            return BOOL(1);
        }
        if (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32) & WS_EX_TOOLWINDOW.0 != 0 {
            return BOOL(1);
        }
        let mut cloaked: u32 = 0;
        let _ = DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        );
        if cloaked != 0 {
            return BOOL(1);
        }
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n <= 0 {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        out.push(Win {
            hwnd: hwnd.0 as isize,
            pid,
            title: String::from_utf16_lossy(&buf[..n as usize]),
        });
        BOOL(1)
    }

    fn exe_name_for_pid(pid: u32) -> Option<String> {
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 1024];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut size,
            )
            .is_ok();
            let _ = CloseHandle(h);
            if !ok {
                return None;
            }
            let path = String::from_utf16_lossy(&buf[..size as usize]);
            Some(path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string())
        }
    }

    fn processes() -> BTreeMap<u32, String> {
        let mut out = BTreeMap::new();
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return out;
            };
            let mut e = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            let mut ok = Process32FirstW(snap, &mut e).is_ok();
            while ok {
                let len = e
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(e.szExeFile.len());
                out.insert(
                    e.th32ProcessID,
                    String::from_utf16_lossy(&e.szExeFile[..len]),
                );
                ok = Process32NextW(snap, &mut e).is_ok();
            }
            let _ = CloseHandle(snap);
        }
        out
    }

    fn active_audio_pids() -> HashSet<u32> {
        let mut pids = HashSet::new();
        let Ok(enumerator) = DeviceEnumerator::new() else {
            return pids;
        };
        let Ok(devices) = enumerator.get_device_collection(&Direction::Render) else {
            return pids;
        };
        for device in &devices {
            let Ok(dev) = device else { continue };
            let Ok(manager) = dev.get_iaudiosessionmanager() else {
                continue;
            };
            let Ok(sessions) = manager.get_audiosessionenumerator() else {
                continue;
            };
            for i in 0..sessions.get_count().unwrap_or(0) {
                let Ok(control) = sessions.get_session(i) else {
                    continue;
                };
                if control.get_state().ok() != Some(SessionState::Active) {
                    continue;
                }
                if let Ok(pid) = control.get_process_id() {
                    if pid != 0 {
                        pids.insert(pid);
                    }
                }
            }
        }
        pids
    }

    pub fn list_audio_apps() -> Vec<AudioApp> {
        let _ = initialize_mta();
        let mut wins: Vec<Win> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(collect), LPARAM(&mut wins as *mut Vec<Win> as isize));
        }
        let me = std::process::id();
        let audio = active_audio_pids();
        let procs = processes();
        let audio_exes: HashSet<String> = audio
            .iter()
            .filter_map(|pid| procs.get(pid).map(|e| e.to_lowercase()))
            .collect();

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for w in wins {
            if w.pid == me {
                continue;
            }
            let Some(exe) = exe_name_for_pid(w.pid) else {
                continue;
            };
            let lower = exe.to_lowercase();
            if seen.contains(&lower)
                || lower == "explorer.exe"
                || lower == "textinputhost.exe"
                || lower == "applicationframehost.exe"
                || lower == "prismcast.exe"
                || lower == "prismcast-audio.exe"
            {
                continue;
            }
            seen.insert(lower.clone());
            out.push(AudioApp {
                hwnd: w.hwnd,
                pid: w.pid,
                exe,
                title: w.title,
                audio: audio_exes.contains(&lower),
            });
        }
        for pid in audio {
            if pid == me {
                continue;
            }
            let Some(exe) = procs.get(&pid) else {
                continue;
            };
            let lower = exe.to_lowercase();
            if seen.contains(&lower) || lower == "audiodg.exe" || lower == "prismcast.exe" {
                continue;
            }
            seen.insert(lower);
            out.push(AudioApp {
                hwnd: 0,
                pid,
                exe: exe.clone(),
                title: exe.trim_end_matches(".exe").to_string(),
                audio: true,
            });
        }
        out
    }

    pub fn list_devices() -> Vec<AudioDeviceInfo> {
        let _ = initialize_mta();
        let Ok(enumerator) = DeviceEnumerator::new() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (dir, kind) in [(Direction::Capture, "input"), (Direction::Render, "output")] {
            let def_id = enumerator
                .get_default_device(&dir)
                .ok()
                .and_then(|d| d.get_id().ok());
            if let Ok(col) = enumerator.get_device_collection(&dir) {
                for dev in &col {
                    let Ok(d) = dev else { continue };
                    let Ok(id) = d.get_id() else { continue };
                    let name = d.get_friendlyname().unwrap_or_else(|_| id.clone());
                    out.push(AudioDeviceInfo {
                        is_default: def_id.as_deref() == Some(id.as_str()),
                        id,
                        name,
                        kind: kind.to_string(),
                    });
                }
            }
        }
        out
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub fn list_audio_apps() -> Vec<AudioApp> {
        crate::audio_runtime::list_linux_audio_apps()
    }

    pub fn list_devices() -> Vec<AudioDeviceInfo> {
        crate::audio_runtime::list_linux_devices()
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn loudness_meter_matches_bs1770_for_sine() {
        // Seno de 997 Hz a -20 dBFS de pico nos dois canais: BS.1770 indica ≈ -20 LUFS
        // (cada canal contribui -23.01 LUFS; somados, +3.01 dB).
        let mut m = LoudnessMeter::default();
        let amp = 0.1f32;
        let mut t = 0usize;
        for _ in 0..350 {
            let mut block = vec![0.0f32; QUANTUM_SAMPLES];
            for f in block.as_chunks_mut::<2>().0 {
                let v = amp * (2.0 * std::f32::consts::PI * 997.0 * t as f32 / SAMPLE_RATE).sin();
                f[0] = v;
                f[1] = v;
                t += 1;
            }
            m.push_interleaved(&block);
        }
        let st = m.short_term().expect("short-term after 3 s");
        let mo = m.momentary().expect("momentary after 400 ms");
        assert!((st + 20.0).abs() < 0.5, "short-term {st}");
        assert!((mo + 20.0).abs() < 0.5, "momentary {mo}");
        assert!((m.peak_db + 20.0).abs() < 0.2, "peak {}", m.peak_db);
    }

    #[test]
    fn loudness_meter_silence_floors_at_minus_70() {
        let mut m = LoudnessMeter::default();
        assert!(m.momentary().is_none());
        for _ in 0..50 {
            m.push_interleaved(&vec![0.0f32; QUANTUM_SAMPLES]);
        }
        assert_eq!(m.momentary(), Some(-70.0));
    }

    use super::*;
    use crate::protocol::AudioFilters;

    #[test]
    fn plugin_filters_follow_the_channel_config() {
        use crate::protocol::PluginFilterRef;
        let filter = |plugin: &str| PluginFilterRef {
            plugin_id: plugin.to_string(),
            kind: "gain".to_string(),
            params: serde_json::json!({ "ganho": 0.5 }),
            enabled: true,
        };
        let mut ch = make_channel("mic", AudioChannelKind::Mic);
        ch.plugin_filters = vec![filter("nao.instalado")];
        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![ch.clone()],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        let strip = engine.strips.get("mic").expect("canal criado");
        assert_eq!(strip.config.plugin_filters, vec![filter("nao.instalado")]);
        assert!(strip.plugin_fx.is_empty(), "plugin ausente não resolve");

        // Mudança na lista de filtros chega ao canal pelo mesmo caminho do mixer.
        ch.plugin_filters.clear();
        engine.apply_settings(AudioMixerSettings {
            channels: vec![ch],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        let strip = engine.strips.get("mic").expect("canal mantido");
        assert!(strip.config.plugin_filters.is_empty());

        engine.refresh_plugin_filters();
        assert!(engine.strips["mic"].plugin_fx.is_empty());
    }

    fn make_channel(id: &str, kind: AudioChannelKind) -> AudioChannel {
        AudioChannel {
            id: id.to_string(),
            kind,
            name: id.to_string(),
            filters: AudioFilters::default_for(kind),
            ..Default::default()
        }
    }

    #[test]
    fn test_ring_stereo_alignment_and_micro_fade() {
        let mut ring = StereoFrameRing::new(4096);
        let mut raw_bytes = Vec::new();
        // Gera exatamente TARGET_RING_FRAMES + QUANTUM_FRAMES frames com L = 0.5, R = -0.5
        let total = TARGET_RING_FRAMES + QUANTUM_FRAMES;
        for _ in 0..total {
            raw_bytes.extend_from_slice(&0.5_f32.to_le_bytes());
            raw_bytes.extend_from_slice(&(-0.5_f32).to_le_bytes());
        }
        // Alimenta em pedaços ímpares (5, 7, 13 bytes) para estressar alinhamento de 8 bytes!
        let mut pos = 0usize;
        for step in [5, 7, 13, 3, 19].into_iter().cycle() {
            if pos >= raw_bytes.len() {
                break;
            }
            let end = (pos + step).min(raw_bytes.len());
            ring.push_pcm_bytes(&raw_bytes[pos..end]);
            pos = end;
        }

        let mut out = vec![0.0_f32; QUANTUM_SAMPLES];
        assert!(ring.read_quantum(&mut out));
        // Primeiro sample deve ter micro-fade (próximo de 0, subindo) e sinal L>0, R<0 (sem inversão!)
        assert!(out[0] > 0.0 && out[0] < 0.02);
        assert!(out[1] < 0.0 && out[1] > -0.02);
        // Após 144 frames de fade, atinge valor exato 0.5 / -0.5
        let f_after = MICRO_FADE_FRAMES + 10;
        assert!((out[f_after * 2] - 0.5).abs() < 1e-5);
        assert!((out[f_after * 2 + 1] + 0.5).abs() < 1e-5);
    }

    fn sine(from: usize, frames: usize, hz: f32) -> Vec<f32> {
        (from..from + frames)
            .flat_map(|i| {
                let v = (2.0 * std::f64::consts::PI * f64::from(hz) * i as f64 / 48_000.0).sin();
                [v as f32 * 0.5; 2]
            })
            .collect()
    }

    /// Maior salto entre amostras vizinhas do canal esquerdo: um corte seco aparece aqui.
    fn max_step(out: &[f32]) -> f32 {
        out.iter()
            .step_by(2)
            .zip(out.iter().skip(2).step_by(2))
            .map(|(a, b)| (b - a).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn ring_underrun_fades_out_instead_of_cutting() {
        // Sobra de meio quantum, de um pedaço menor que o fade e de nada.
        for extra in [240, 60, 0] {
            let mut ring = StereoFrameRing::new(RING_CAP_FRAMES);
            ring.push_interleaved(&vec![0.5; (TARGET_RING_FRAMES + extra) * 2]);
            let mut all = Vec::new();
            let mut out = vec![0.0_f32; QUANTUM_SAMPLES];
            for _ in 0..4 {
                assert!(ring.read_quantum(&mut out));
                all.extend_from_slice(&out);
            }
            assert!(ring.read_quantum(&mut out), "o fade ainda é áudio");
            all.extend_from_slice(&out);
            assert_eq!(out[QUANTUM_SAMPLES - 1], 0.0, "termina em silêncio");
            assert!(
                max_step(&all) < 0.01,
                "sobra {extra}: degrau de {}",
                max_step(&all)
            );
            assert!(!ring.read_quantum(&mut out));
            assert!(out.iter().all(|&s| s == 0.0));
        }
    }

    /// Fonte com relógio `ratio` vezes o do mixer, em blocos de 10 ms, por `secs` segundos.
    fn run_drift(ratio: f64, secs: usize) -> (Vec<f32>, usize, usize) {
        let mut ring = StereoFrameRing::new(RING_CAP_FRAMES);
        let hz = 200.0;
        let (mut sent, mut due) = (0usize, TARGET_RING_FRAMES as f64);
        let mut all = Vec::new();
        let (mut gaps, mut max_level) = (0, 0);
        let mut out = vec![0.0_f32; QUANTUM_SAMPLES];
        for _ in 0..secs * 100 {
            due += QUANTUM_FRAMES as f64 * ratio;
            let n = due as usize - sent;
            ring.push_interleaved(&sine(sent, n, hz));
            sent += n;
            gaps += usize::from(!ring.read_quantum(&mut out));
            max_level = max_level.max(ring.buffered_frames());
            all.extend_from_slice(&out);
        }
        (all, gaps, max_level)
    }

    #[test]
    fn ring_absorbs_clock_drift_without_gaps_or_clicks() {
        // 200 Hz a 0,5 de amplitude: passo natural de 0,013; a emenda pode dobrar a inclinação.
        for ratio in [1.002, 0.998, 1.0] {
            let (all, gaps, max_level) = run_drift(ratio, 30);
            assert_eq!(gaps, 0, "relógio {ratio}: houve silêncio");
            assert!(max_step(&all) < 0.03, "relógio {ratio}: {}", max_step(&all));
            assert!(
                max_level <= DRIFT_HIGH_FRAMES + 2 * QUANTUM_FRAMES,
                "relógio {ratio}: espera chegou a {max_level} quadros"
            );
        }
        let (all, _, _) = run_drift(1.0, 3);
        let expected = sine(0, all.len() / 2, 200.0);
        let after_fade = MICRO_FADE_FRAMES * 2;
        assert!(
            all[after_fade..] == expected[after_fade..],
            "sem deriva o áudio passa intacto"
        );
    }

    #[test]
    fn ring_overflow_resync_is_spliced() {
        let mut ring = StereoFrameRing::new(RING_CAP_FRAMES);
        let mut out = vec![0.0_f32; QUANTUM_SAMPLES];
        ring.push_interleaved(&sine(0, TARGET_RING_FRAMES, 200.0));
        assert!(ring.read_quantum(&mut out));
        let mut all = out.clone();
        // Rajada de 300 ms: passa do limite e volta para perto de 40 ms.
        ring.push_interleaved(&sine(TARGET_RING_FRAMES, 14_400, 200.0));
        assert!(ring.buffered_frames() < MAX_RING_FRAMES);
        for _ in 0..3 {
            assert!(ring.read_quantum(&mut out));
            all.extend_from_slice(&out);
        }
        assert!(max_step(&all) < 0.03, "{}", max_step(&all));
    }

    #[test]
    fn bus_limiter_is_transparent_below_full_scale_and_does_not_clip_above() {
        let mut lim = BusLimiter::new();
        let quiet = sine(0, 4_800, 440.0);
        let mut block = quiet.clone();
        lim.process(&mut block);
        assert_eq!(block, quiet);

        // Senoide 6 dB acima do teto: o corte seco deixa o topo achatado; o limitador, não.
        let mut loud: Vec<f32> = sine(0, 48_000, 440.0).iter().map(|s| s * 4.0).collect();
        lim.process(&mut loud);
        assert!(loud.iter().all(|s| s.abs() <= 1.0));
        let tail = &loud[48_000..];
        let flat = tail.iter().filter(|s| s.abs() > 0.999).count() as f32 / tail.len() as f32;
        assert!(
            flat < 0.08,
            "topo achatado em {:.0}% das amostras",
            flat * 100.0
        );

        // Volta a ser transparente depois do pico.
        lim.process(&mut vec![0.0; 96_000]);
        let mut again = quiet.clone();
        lim.process(&mut again);
        assert_eq!(again, quiet);
    }

    #[test]
    fn mute_and_fader_changes_are_ramped() {
        let mut ch = make_channel("desktop", AudioChannelKind::Desktop);
        ch.filters = crate::protocol::AudioFilters::default_for(AudioChannelKind::Desktop);
        ch.filters.highpass_hz = 0.0;
        ch.filters.gate.enabled = false;
        ch.filters.compressor.enabled = false;
        ch.filters.limiter.enabled = false;
        ch.filters.ducking_enabled = false;
        let settings = |ch: &AudioChannel| AudioMixerSettings {
            channels: vec![ch.clone()],
            party_voice_enabled: true,
            monitor_device_id: None,
        };
        let mut engine = AudioMixerEngine::new(settings(&ch));
        engine.push_external_pcm("desktop", &vec![0.5; 9_600 * 2]);
        let mut prog = vec![0.0_f32; QUANTUM_SAMPLES];
        let mut mon = vec![0.0_f32; QUANTUM_SAMPLES];
        let mut all = Vec::new();
        for step in 0..12 {
            match step {
                3 => ch.volume_db = -12.0,
                6 => ch.muted = true,
                9 => ch.muted = false,
                _ => {}
            }
            if step % 3 == 0 {
                engine.apply_settings(settings(&ch));
            }
            engine.process_quantum(&mut prog, &mut mon);
            all.extend_from_slice(&prog);
        }
        assert!(max_step(&all) < 0.01, "degrau de {}", max_step(&all));
        let at = |q: usize| all[q * QUANTUM_SAMPLES - 1];
        assert!((at(3) - 0.5).abs() < 1e-4);
        assert!((at(6) - 0.5 * db_to_linear(-12.0)).abs() < 1e-4);
        assert_eq!(at(9), 0.0, "mudo é silêncio total");
        assert!((at(12) - 0.5 * db_to_linear(-12.0)).abs() < 1e-4);
    }

    #[test]
    fn delayed_audio_plays_to_the_end_after_the_source_stops() {
        let mut ch = make_channel("desktop", AudioChannelKind::Desktop);
        ch.sync_offset_ms = 500;
        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![ch],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        // 100 ms de som e a fonte para: os 500 ms de atraso ainda precisam sair.
        engine.push_external_pcm("desktop", &vec![0.4; 4_800 * 2]);
        let mut prog = vec![0.0_f32; QUANTUM_SAMPLES];
        let mut mon = vec![0.0_f32; QUANTUM_SAMPLES];
        let mut loud = 0;
        for _ in 0..80 {
            engine.process_quantum(&mut prog, &mut mon);
            loud += usize::from(prog.iter().any(|s| s.abs() > 0.05));
        }
        assert!(
            (9..=12).contains(&loud),
            "{loud} blocos com som, esperado ~10"
        );
    }

    #[test]
    fn test_real_bypass_hpf_and_noise_gate() {
        let mut hpf = BiquadFilter::bypass();
        hpf.set_highpass(0.0);
        assert_eq!(hpf.process_frame(0.123, -0.456), (0.123, -0.456));

        let mut gate = NoiseGate::new();
        gate.configure(false, -10.0, 150);
        assert_eq!(gate.process_frame(0.001, -0.002), (0.001, -0.002));

        gate.configure(true, -10.0, 50);
        // Sinal bem abaixo de -10dB (-60dB) é atenuado quando ligado
        let (gl, _) = gate.process_frame(0.001, 0.001);
        assert!(gl < 0.001);
    }

    #[test]
    fn test_3band_eq_boosts_low_and_attenuates_high() {
        let mut low = BiquadFilter::bypass();
        low.set_low_shelf(100.0, 12.0);
        let mut high = BiquadFilter::bypass();
        high.set_high_shelf(8000.0, -12.0);

        let mut energy_low = 0.0_f32;
        let mut energy_high = 0.0_f32;
        // Senoide 80 Hz passa por low-shelf (+12dB) vs high-shelf
        for i in 0..480 {
            let s = (2.0 * PI * 80.0 * (i as f32) / SAMPLE_RATE).sin() * 0.1;
            let (l1, _) = low.process_frame(s, s);
            let (l2, _) = high.process_frame(s, s);
            energy_low += l1 * l1;
            energy_high += l2 * l2;
        }
        assert!(energy_low > energy_high * 2.0);
    }

    #[test]
    fn test_sidechain_ducking_attenuates_desktop_when_mic_speaks() {
        let mut desk = make_channel("desktop", AudioChannelKind::Desktop);
        desk.filters.ducking_enabled = true;
        desk.filters.ducking_source_id = Some("mic".to_string());
        desk.filters.ducking_amount_db = -18.0;

        let mut mic = make_channel("mic", AudioChannelKind::Mic);
        mic.filters.highpass_hz = 0.0;
        mic.filters.compressor.enabled = false;
        mic.filters.limiter.enabled = false;

        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![desk, mic],
            party_voice_enabled: true,
            monitor_device_id: None,
        });

        let loud_mic = vec![0.4_f32; (TARGET_RING_FRAMES + QUANTUM_FRAMES * 4) * 2];
        let loud_desk = vec![0.25_f32; (TARGET_RING_FRAMES + QUANTUM_FRAMES * 4) * 2];
        engine.push_external_pcm("mic", &loud_mic);
        engine.push_external_pcm("desktop", &loud_desk);

        let mut prog = vec![0.0_f32; QUANTUM_SAMPLES];
        let mut mon = vec![0.0_f32; QUANTUM_SAMPLES];
        // Quantum 1 ativa detecção do mic; quantum 2 e 3 aplicam ducking no desktop.
        for _ in 0..4 {
            engine.process_quantum(&mut prog, &mut mon);
        }
        let levels = engine.read_levels();
        let desk_lvl = levels.iter().find(|l| l.id == "desktop").unwrap();
        // Desktop original é 0.25 (-12 dBFS); após ducking de -18 dB cai bem abaixo de -22 dBFS
        assert!(
            desk_lvl.peak_db < -20.0,
            "expected ducked desktop < -20 dB, got {}",
            desk_lvl.peak_db
        );
    }

    #[test]
    fn test_muted_mic_speaking_detection() {
        let mut mic = make_channel("mic", AudioChannelKind::Mic);
        mic.muted = true;
        mic.filters.highpass_hz = 0.0;

        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![mic],
            party_voice_enabled: true,
            monitor_device_id: None,
        });

        // Alimenta em blocos de 10 quantums por passo para simular stream contínuo sem estourar MAX_RING_FRAMES (250 ms)
        let total_quantums = MUTED_SPEECH_HOLD_QUANTUMS as usize + 10;
        let mut prog = vec![0.0_f32; QUANTUM_SAMPLES];
        let mut mon = vec![0.0_f32; QUANTUM_SAMPLES];
        let mut sample_idx = 0usize;

        for q in 0..total_quantums {
            let mut chunk = Vec::with_capacity(QUANTUM_SAMPLES);
            for _ in 0..QUANTUM_FRAMES {
                let v = (2.0 * PI * 200.0 * (sample_idx as f32) / SAMPLE_RATE).sin() * 0.3;
                chunk.push(v);
                chunk.push(v);
                sample_idx += 1;
            }
            engine.push_external_pcm("mic", &chunk);
            if q == 0 {
                // Garante priming inicial do ring buffer (40 ms)
                let mut prime = vec![0.0_f32; TARGET_RING_FRAMES * 2];
                for s in prime.as_chunks_mut::<2>().0 {
                    let v = (2.0 * PI * 200.0 * (sample_idx as f32) / SAMPLE_RATE).sin() * 0.3;
                    s[0] = v;
                    s[1] = v;
                    sample_idx += 1;
                }
                engine.push_external_pcm("mic", &prime);
            }
            engine.process_quantum(&mut prog, &mut mon);
            assert!(prog.iter().all(|&s| s == 0.0));
        }
        assert!(engine.is_mic_muted_speaking());
    }
}

#[cfg(test)]
mod track_routing_tests {
    use super::*;
    use crate::protocol::AudioFilters;

    fn plain_channel(id: &str, kind: AudioChannelKind, tracks: u8) -> AudioChannel {
        let mut filters = AudioFilters::default_for(kind);
        filters.highpass_hz = 0.0;
        filters.gate.enabled = false;
        filters.compressor.enabled = false;
        filters.limiter.enabled = false;
        filters.ducking_enabled = false;
        AudioChannel {
            id: id.to_string(),
            kind,
            name: id.to_string(),
            filters,
            tracks,
            ..Default::default()
        }
    }

    #[test]
    fn mix_into_tracks_routes_only_masked_and_assigned_tracks() {
        let block = vec![0.5_f32; QUANTUM_SAMPLES];
        let mut bufs = vec![vec![0.0_f32; QUANTUM_SAMPLES]; AUDIO_TRACKS];
        // Canal nas faixas 1 e 3 (bits 0 e 2); só faixas 1 e 2 calculadas.
        mix_into_tracks(&mut bufs, 0b0000_0011, 0b0000_0101, 1.0, &block);
        assert!(
            bufs[0].iter().all(|&s| s == 0.5),
            "faixa 1 deve receber o canal"
        );
        assert!(
            bufs[1].iter().all(|&s| s == 0.0),
            "faixa 2 não está no canal"
        );
        assert!(
            bufs[2].iter().all(|&s| s == 0.0),
            "faixa 3 não está calculada"
        );
    }

    #[test]
    fn mix_into_tracks_ignores_zero_gain_and_empty_masks() {
        let block = vec![0.25_f32; QUANTUM_SAMPLES];
        let mut bufs = vec![vec![0.0_f32; QUANTUM_SAMPLES]; AUDIO_TRACKS];
        mix_into_tracks(&mut bufs, 0b0011_1111, 0b0011_1111, 0.0, &block);
        mix_into_tracks(&mut bufs, 0, 0b0011_1111, 1.0, &block);
        mix_into_tracks(&mut bufs, 0b0011_1111, 0, 1.0, &block);
        assert!(bufs.iter().all(|b| b.iter().all(|&s| s == 0.0)));
    }

    #[test]
    fn mix_into_tracks_accumulates_several_channels() {
        let a = vec![0.1_f32; QUANTUM_SAMPLES];
        let b = vec![0.2_f32; QUANTUM_SAMPLES];
        let mut bufs = vec![vec![0.0_f32; QUANTUM_SAMPLES]; AUDIO_TRACKS];
        mix_into_tracks(&mut bufs, 0b0000_0001, 0b0000_0001, 1.0, &a);
        mix_into_tracks(&mut bufs, 0b0000_0011, 0b0000_0011, 1.0, &b);
        assert!((bufs[0][0] - 0.3).abs() < 1e-6);
        assert!(bufs[1].iter().all(|&s| (s - 0.2).abs() < 1e-6));
    }

    fn run_quanta(
        engine: &mut AudioMixerEngine,
        tracks: &mut TrackBuffers,
        quanta: usize,
    ) -> Vec<f32> {
        let mut prog = vec![0.0_f32; QUANTUM_SAMPLES];
        let mut mon = vec![0.0_f32; QUANTUM_SAMPLES];
        for _ in 0..quanta {
            engine.process_quantum_tracks(&mut prog, &mut mon, tracks);
        }
        prog
    }

    fn feed(engine: &mut AudioMixerEngine, id: &str, value: f32) {
        let frames = TARGET_RING_FRAMES + QUANTUM_FRAMES * 4;
        let samples = vec![value; frames * 2];
        engine.push_external_pcm(id, &samples);
    }

    #[test]
    fn tracks_split_channels_and_match_program_when_default() {
        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![
                plain_channel("mic", AudioChannelKind::Mic, 0b0000_0010),
                plain_channel("desktop", AudioChannelKind::Desktop, 0b0000_0001),
            ],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        feed(&mut engine, "mic", 0.4);
        feed(&mut engine, "desktop", 0.25);
        let mut tracks = TrackBuffers::new();
        tracks.mask = 0b0000_0011;
        let prog = run_quanta(&mut engine, &mut tracks, 4);

        let t1 = tracks.track(1);
        let t2 = tracks.track(2);
        assert!(
            t1.iter().all(|&s| (s - 0.25).abs() < 1e-4),
            "faixa 1 só tem o desktop"
        );
        assert!(
            t2.iter().all(|&s| (s - 0.4).abs() < 1e-4),
            "faixa 2 só tem o mic"
        );
        assert!(
            prog.iter().all(|&s| (s - 0.65).abs() < 1e-4),
            "program soma todos"
        );
        assert!(tracks.track(3).iter().all(|&s| s == 0.0));
    }

    #[test]
    fn default_track_one_is_bit_identical_to_program_bus() {
        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![
                plain_channel("mic", AudioChannelKind::Mic, 1),
                plain_channel("desktop", AudioChannelKind::Desktop, 1),
            ],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        feed(&mut engine, "mic", 0.3);
        feed(&mut engine, "desktop", -0.2);
        let mut tracks = TrackBuffers::new();
        tracks.mask = 0b0000_0001;
        let prog = run_quanta(&mut engine, &mut tracks, 4);
        assert_eq!(prog, tracks.track(1).to_vec());
    }

    #[test]
    fn muted_channel_reaches_no_track() {
        let mut muted = plain_channel("mic", AudioChannelKind::Mic, 0b0000_0111);
        muted.muted = true;
        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![muted],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        feed(&mut engine, "mic", 0.5);
        let mut tracks = TrackBuffers::new();
        tracks.mask = 0b0011_1111;
        run_quanta(&mut engine, &mut tracks, 4);
        for t in 1..=6u8 {
            assert!(
                tracks.track(t).iter().all(|&s| s == 0.0),
                "faixa {t} não deve ter canal mudo"
            );
        }
    }

    #[test]
    fn uncomputed_tracks_are_left_untouched() {
        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![plain_channel(
                "desktop",
                AudioChannelKind::Desktop,
                0b0000_0100,
            )],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        feed(&mut engine, "desktop", 0.3);
        let mut tracks = TrackBuffers::new();
        tracks.mask = 0b0000_0001;
        run_quanta(&mut engine, &mut tracks, 4);
        assert!(tracks.track(3).iter().all(|&s| s == 0.0));
    }

    fn feed_stereo(engine: &mut AudioMixerEngine, id: &str, l: f32, r: f32) {
        let frames = TARGET_RING_FRAMES + QUANTUM_FRAMES * 4;
        let mut samples = Vec::with_capacity(frames * 2);
        for _ in 0..frames {
            samples.push(l);
            samples.push(r);
        }
        engine.push_external_pcm(id, &samples);
    }

    /// Ganho de cada lado do balanço: centro é unitário, lado oposto cai até silêncio.
    #[test]
    fn balance_center_is_identity_and_extremes_silence_opposite_side() {
        let (l, r) = balance_gains(0.0);
        assert!(
            (l - 1.0).abs() < 1e-6 && (r - 1.0).abs() < 1e-6,
            "centro {l} {r}"
        );
        let (l, r) = balance_gains(-1.0);
        assert!((l - 1.0).abs() < 1e-6, "esquerda intacta em -1: {l}");
        assert!(r.abs() < 1e-6, "direita silenciada em -1: {r}");
        let (l, r) = balance_gains(1.0);
        assert!(l.abs() < 1e-6, "esquerda silenciada em +1: {l}");
        assert!((r - 1.0).abs() < 1e-6, "direita intacta em +1: {r}");
        // Nenhum lado passa de 1; o lado oposto ao balanço diminui monotonicamente.
        let mut prev_l = 1.0_f32;
        let mut prev_r = 0.0_f32;
        for i in 0..=20 {
            let b = -1.0 + i as f32 / 10.0;
            let (l, r) = balance_gains(b);
            assert!(l <= 1.0 + 1e-6 && r <= 1.0 + 1e-6, "sem ganho extra em {b}");
            if b <= 0.0 {
                assert!(r + 1e-6 >= prev_r, "direita cresce até o centro em {b}");
                prev_r = r;
            } else {
                assert!(l <= prev_l + 1e-6, "esquerda cai após o centro em {b}");
                prev_l = l;
            }
        }
    }

    #[test]
    fn mono_downmix_averages_channels() {
        assert_eq!(mono_downmix(1.0, 0.0), 0.5);
        assert_eq!(mono_downmix(-0.5, 0.5), 0.0);
    }

    #[test]
    fn mono_and_balance_apply_on_program_bus() {
        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![AudioChannel {
                mono: true,
                ..plain_channel("mic", AudioChannelKind::Mic, 0b0000_0001)
            }],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        feed_stereo(&mut engine, "mic", 1.0, 0.0);
        let mut tracks = TrackBuffers::new();
        let prog = run_quanta(&mut engine, &mut tracks, 4);
        assert!(
            prog.iter().all(|&s| (s - 0.5).abs() < 1e-4),
            "mono de (1,0) deve dar (0.5,0.5)"
        );

        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![AudioChannel {
                balance: -1.0,
                ..plain_channel("desk", AudioChannelKind::Desktop, 0b0000_0001)
            }],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        feed_stereo(&mut engine, "desk", 0.5, 0.5);
        let prog = run_quanta(&mut engine, &mut tracks, 4);
        assert!(prog
            .chunks(2)
            .all(|f| (f[0] - 0.5).abs() < 1e-4 && f[1].abs() < 1e-6));
    }

    /// Medidor de pico verdadeiro: seno de fs/4 defasado em 45° tem amostras em ±0,707 e pico
    /// contínuo de 1,0, cerca de +3 dB acima do pico de amostra.
    #[test]
    fn true_peak_exceeds_sample_peak_by_three_db_on_quarter_rate_sine() {
        let mut det = TruePeakDetector::new();
        let mut sample_peak = 0.0_f32;
        let mut true_peak = 0.0_f32;
        for n in 0..960 {
            let phase = std::f32::consts::FRAC_PI_2 * n as f32 + std::f32::consts::FRAC_PI_4;
            let v = phase.sin();
            sample_peak = sample_peak.max(v.abs());
            true_peak = true_peak.max(det.push(v, v));
        }
        let diff_db = linear_to_db(true_peak) - linear_to_db(sample_peak);
        assert!((diff_db - 3.0).abs() < 0.3, "diferença {diff_db} dB");
        assert!(
            true_peak <= 1.01,
            "pico verdadeiro não ultrapassa 1,0: {true_peak}"
        );
    }

    #[test]
    fn true_peak_of_silence_and_dc_is_not_inflated() {
        let mut det = TruePeakDetector::new();
        for _ in 0..100 {
            assert_eq!(det.push(0.0, 0.0), 0.0);
        }
        let mut last = 0.0;
        for _ in 0..100 {
            last = det.push(0.5, 0.5);
        }
        assert!(
            (last - 0.5).abs() < 1e-3,
            "CC mantém ganho unitário: {last}"
        );
    }

    /// Ballística do medidor: taxas do OBS por segundo.
    #[test]
    fn meter_decay_rates_match_obs_values() {
        assert!((meter_decay_db_per_s(MeterDecay::Fast) - 23.53).abs() < 1e-6);
        assert!((meter_decay_db_per_s(MeterDecay::Medium) - 11.76).abs() < 1e-6);
        assert!((meter_decay_db_per_s(MeterDecay::Slow) - 8.57).abs() < 1e-6);
    }

    #[test]
    fn true_peak_mode_reports_inter_sample_peak_in_levels() {
        let mut engine = AudioMixerEngine::new(AudioMixerSettings {
            channels: vec![plain_channel(
                "desk",
                AudioChannelKind::Desktop,
                0b0000_0001,
            )],
            party_voice_enabled: true,
            monitor_device_id: None,
        });
        // Seno de fs/4 defasado em 45° como fonte de 2 canais (amplitude 1,0 após ganho).
        let frames = TARGET_RING_FRAMES + QUANTUM_FRAMES * 8;
        let mut samples = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let v = (std::f32::consts::FRAC_PI_2 * n as f32 + std::f32::consts::FRAC_PI_4).sin();
            samples.push(v);
            samples.push(v);
        }
        engine.push_external_pcm("desk", &samples);
        engine.set_peak_meter(PeakMeter::TruePeak);
        let mut tracks = TrackBuffers::new();
        run_quanta(&mut engine, &mut tracks, 6);
        let lvl = engine
            .read_levels()
            .into_iter()
            .find(|l| l.id == "desk")
            .unwrap();
        assert!(
            lvl.peak_db > -0.6,
            "pico verdadeiro perto de 0 dBFS: {}",
            lvl.peak_db
        );
    }
}

#[cfg(test)]
mod sync_tests {
    use super::*;
    use crate::protocol::{AudioFilters, AudioMixerSettings};

    fn sync_channel(id: &str, offset_ms: i32) -> AudioChannel {
        let kind = AudioChannelKind::Desktop;
        let mut filters = AudioFilters::default_for(kind);
        filters.highpass_hz = 0.0;
        filters.gate.enabled = false;
        filters.compressor.enabled = false;
        filters.limiter.enabled = false;
        filters.ducking_enabled = false;
        AudioChannel {
            id: id.to_string(),
            kind,
            name: id.to_string(),
            filters,
            sync_offset_ms: offset_ms,
            ..Default::default()
        }
    }

    /// Devolve o índice (em frames) da primeira amostra não nula, alimentando um impulso no
    /// quadro 0 e silêncio depois.
    fn impulse_arrival(delay: &mut StereoDelayLine, total_frames: usize) -> Option<usize> {
        (0..total_frames).find(|&f| {
            let input = if f == 0 { 1.0 } else { 0.0 };
            let (l, _) = delay.process_frame(input, input);
            l != 0.0
        })
    }

    #[test]
    fn delay_of_15_seconds_is_exact() {
        let mut delay = StereoDelayLine::new();
        delay.set_delay_ms(15_000);
        let expected = 15 * SAMPLE_RATE_HZ; // 720 000 frames
        assert_eq!(impulse_arrival(&mut delay, expected + 10), Some(expected));
    }

    #[test]
    fn delay_clamps_to_max_and_frees_memory_at_zero() {
        let mut delay = StereoDelayLine::new();
        assert_eq!(delay.memory_bytes(), 0);
        delay.set_delay_ms(15_000);
        let mem_15s = delay.memory_bytes();
        assert!(mem_15s >= 15 * SAMPLE_RATE_HZ * CHANNELS * 4);
        delay.set_delay_ms(0);
        assert_eq!(
            delay.memory_bytes(),
            0,
            "memória deve ser liberada com atraso zero"
        );
        delay.set_delay_ms(i32::MAX);
        assert_eq!(delay.delay_frames, MAX_DELAY_FRAMES);
    }

    #[test]
    fn compensation_is_largest_negative_magnitude_capped_at_950() {
        assert_eq!(compensation_ms([0, 100, 20_000].into_iter()), 0);
        assert_eq!(compensation_ms([-500, 0, 200].into_iter()), 500);
        assert_eq!(compensation_ms([-950].into_iter()), 950);
        assert_eq!(compensation_ms(std::iter::empty()), 0);
    }

    #[test]
    fn negative_offset_advances_by_delaying_the_others() {
        // Canal A adiantado em 500 ms; canal B com +200 ms. Compensação = 500 ms, então A
        // não sofre atraso e B passa a ter 700 ms: a diferença relativa é de 700 ms.
        let mut engine = AudioMixerEngine::new(AudioMixerSettings::default());
        engine.apply_settings(AudioMixerSettings {
            channels: vec![sync_channel("a", -500), sync_channel("b", 200)],
            ..Default::default()
        });
        assert_eq!(engine.strips["a"].delay.delay_frames, 0);
        assert_eq!(
            engine.strips["b"].delay.delay_frames,
            700 * SAMPLE_RATE_HZ / 1000
        );
        let rel = engine.strips["b"].delay.delay_frames - engine.strips["a"].delay.delay_frames;
        assert_eq!(rel, 200 * 48 + 500 * 48);
    }

    #[test]
    fn engine_frees_delay_memory_when_offset_returns_to_zero() {
        let mut engine = AudioMixerEngine::new(AudioMixerSettings::default());
        engine.apply_settings(AudioMixerSettings {
            channels: vec![sync_channel("a", 15_000)],
            ..Default::default()
        });
        assert!(engine.strips["a"].delay.memory_bytes() > 0);
        engine.apply_settings(AudioMixerSettings {
            channels: vec![sync_channel("a", 0)],
            ..Default::default()
        });
        assert_eq!(engine.strips["a"].delay.memory_bytes(), 0);
    }
}

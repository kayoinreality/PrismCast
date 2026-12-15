//! Assistente de auto-configuração (paridade com o "Auto-Configuration Wizard" do OBS).
//!
//! Fluxo:
//! 1. **Hardware**: detecta threads de CPU e cronometra uma codificação curta de 1080p com o
//!    melhor encoder disponível (`speed=` do FFmpeg), para saber se 60 ou 30 fps são sustentáveis.
//! 2. **Largura de banda** (só transmissão): envia um teste sintético ao destino escolhido em
//!    degraus de bitrate. Para a Twitch a chave recebe `?bandwidthtest=true`, que não entra no
//!    ar; nas demais plataformas o teste pode aparecer brevemente ao vivo e exige confirmação.
//! 3. **Recomendação**: função pura ([`recommend`]) escolhe resolução, fps, encoder, controle de
//!    taxa, bitrate e preset. O usuário confere e aplica (`autoconfig.apply`).
//!
//! Nenhum teste roda sem ação explícita do usuário (`autoconfig.start`) e tudo é cancelável.

use crate::multistream::{build_endpoint, parse_progress_line, redact_secrets, FfmpegProgress};
use crate::protocol::{EncoderKind, EncoderPreset, PlatformId, RateControl};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_util::sync::CancellationToken;

/// Degraus de bitrate do teste (kbps). Começa em 6000; sobe (8000/10000) ou desce (4500/3000/2000).
pub const START_KBPS: u32 = 6000;
/// Duração de cada degrau do teste, em segundos.
pub const STEP_SECONDS: u32 = 8;
/// Segundos iniciais ignorados nas medições (aquecimento da conexão e do encoder).
const WARMUP_SECONDS: f64 = 1.0;
/// Limite de tempo extra por degrau (além da duração do teste) antes de matar o FFmpeg.
const STEP_GRACE: Duration = Duration::from_secs(20);
/// Limite do cronômetro de hardware.
const HW_TIMEOUT: Duration = Duration::from_secs(40);

/// Modo do assistente: transmitir (bitrate medido) ou só gravar (qualidade constante).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum AutoconfigMode {
    #[default]
    Stream,
    Record,
}

/// Preferência de fps informada pelo usuário.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FpsPreference {
    #[default]
    Sixty,
    Thirty,
}

/// Resultado do cronômetro de hardware.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HardwareProbe {
    pub cpu_threads: u32,
    /// Encoders que funcionaram no probe (nomes do FFmpeg).
    pub encoders: Vec<String>,
    /// Encoder usado no cronômetro e na recomendação (ex.: `h264_nvenc`, `libx264`).
    pub encoder_name: String,
    /// `true` quando o encoder escolhido é de hardware (NVENC, QSV, AMF, VideoToolbox).
    pub hardware: bool,
    /// `speed=` médio de 1080p60 (1.0 = tempo real). `None` se o cronômetro não rodou.
    pub speed_1080p60: Option<f32>,
}

/// Métricas de um degrau do teste de banda.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StepResult {
    pub target_kbps: u32,
    pub achieved_kbps: f32,
    pub speed: f32,
    pub dropped_ratio: f32,
    pub passed: bool,
}

/// Próximo passo do teste de banda.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NextStep {
    Try(u32),
    /// Teste concluído; `0` = nenhum degrau passou (conexão insuficiente).
    Done(u32),
}

/// Critério de aprovação de um degrau: entrega ≥ 95 % do alvo, `speed` ≥ 0.98, ≤ 2 % de frames perdidos.
pub fn step_passes(target_kbps: u32, achieved_kbps: f32, speed: f32, dropped_ratio: f32) -> bool {
    achieved_kbps >= 0.95 * target_kbps as f32 && speed >= 0.98 && dropped_ratio <= 0.02
}

/// Escolhe o próximo degrau a partir do histórico `(alvo, passou)`. Função pura.
pub fn next_target(history: &[(u32, bool)]) -> NextStep {
    let Some(&(last_t, last_pass)) = history.last() else {
        return NextStep::Try(START_KBPS);
    };
    let max_pass = history.iter().filter(|(_, p)| *p).map(|(t, _)| *t).max();
    if last_pass {
        return match last_t {
            6000 => NextStep::Try(8000),
            8000 => NextStep::Try(10000),
            t => NextStep::Done(t),
        };
    }
    match last_t {
        6000 => NextStep::Try(4500),
        8000 | 10000 => NextStep::Done(max_pass.unwrap_or(START_KBPS)),
        4500 => NextStep::Try(3000),
        3000 => NextStep::Try(2000),
        _ => NextStep::Done(max_pass.unwrap_or(0)),
    }
}

/// Teto de bitrate por plataforma (kbps), conforme os limites publicados de cada serviço.
/// Twitch: 6000 para a maioria dos canais. Kick e TikTok: valores conservadores (a confirmar).
pub fn platform_cap_kbps(platform: PlatformId) -> u32 {
    match platform {
        PlatformId::Twitch => 6000,
        PlatformId::Youtube => 51_000,
        PlatformId::Kick => 8000,
        PlatformId::Tiktok => 6000,
        PlatformId::Custom => 25_000,
    }
}

/// Mapeia o nome do FFmpeg para o [`EncoderKind`] da aplicação. `hardware` = aceleração por GPU.
pub fn encoder_kind_for(name: &str) -> (EncoderKind, bool) {
    match name {
        "h264_nvenc" => (EncoderKind::Nvenc, true),
        "h264_qsv" => (EncoderKind::Qsv, true),
        "h264_amf" => (EncoderKind::Amf, true),
        "h264_videotoolbox" => (EncoderKind::VideoToolbox, true),
        "h264_vaapi" => (EncoderKind::Vaapi, true),
        "libopenh264" => (EncoderKind::OpenH264, false),
        _ => (EncoderKind::X264, false),
    }
}

/// Escolhe o encoder H.264 preferido entre os disponíveis: GPU primeiro, depois x264.
/// VAAPI fica de fora porque exige dispositivo DRM configurado.
pub fn pick_encoder_name(available: &[String]) -> &'static str {
    for name in ["h264_nvenc", "h264_qsv", "h264_amf", "h264_videotoolbox"] {
        if available.iter().any(|a| a == name) {
            return name;
        }
    }
    // FFmpeg LGPL (o empacotado) não tem libx264, só libopenh264.
    let has = |n: &str| available.iter().any(|a| a == n);
    if !has("libx264") && has("libopenh264") {
        return "libopenh264";
    }
    "libx264"
}

/// Entrada da recomendação (pura e testável).
#[derive(Debug, Clone, PartialEq)]
pub struct RecommendInput {
    pub mode: AutoconfigMode,
    pub fps_pref: FpsPreference,
    pub platform: PlatformId,
    /// Bitrate sustentado medido (kbps). `None` ou `Some(0)` = sem medição confiável.
    pub measured_kbps: Option<u32>,
    pub hardware: HardwareProbe,
}

/// Observação que a interface explica ao usuário.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Note {
    /// Sem medição de banda: usou-se um valor conservador.
    NoMeasurement,
    /// A conexão não sustentou nem o menor degrau: bitrate reduzido ao mínimo seguro.
    UnstableConnection,
    /// O bitrate medido passou do teto da plataforma.
    PlatformCap,
    /// 60 fps pedidos, mas o hardware não sustenta: usando 30 fps.
    Fps30Hardware,
    /// Hardware não medido: 30 fps por segurança.
    HardwareUnknown,
    /// CPU lenta para o preset escolhido: preset mais rápido.
    SoftwareSlow,
    /// Gravação sem limite de rede: qualidade constante (CQP).
    RecordingCqp,
}

/// Configuração recomendada.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Recommendation {
    pub mode: AutoconfigMode,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub encoder: EncoderKind,
    pub encoder_name: String,
    pub rate_control: RateControl,
    /// Bitrate alvo da transmissão (kbps). `0` no modo gravação (CQP não usa alvo).
    pub bitrate_kbps: u32,
    /// Qualidade constante (CQ/CRF), usada no modo gravação.
    pub cq: u32,
    pub keyint_sec: u32,
    pub preset: EncoderPreset,
    pub notes: Vec<Note>,
}

fn res_for_bitrate(kbps: u32) -> (u32, u32) {
    if kbps >= 4500 {
        (1920, 1080)
    } else if kbps >= 2500 {
        (1600, 900)
    } else {
        (1280, 720)
    }
}

/// Recomendação pura: combina banda medida, teto da plataforma e cronômetro de hardware.
pub fn recommend(input: &RecommendInput) -> Recommendation {
    let mut notes = Vec::new();
    let hw = &input.hardware;
    let (encoder, _) = encoder_kind_for(&hw.encoder_name);
    let want60 = input.fps_pref == FpsPreference::Sixty;

    let (bitrate, base_res) = match input.mode {
        AutoconfigMode::Stream => {
            let cap = platform_cap_kbps(input.platform);
            let measured = match input.measured_kbps {
                Some(m) if m > 0 => m,
                Some(_) => {
                    notes.push(Note::UnstableConnection);
                    1500
                }
                None => {
                    notes.push(Note::NoMeasurement);
                    3000
                }
            };
            let usable = (measured as f32 * 0.8) as u32;
            if usable > cap {
                notes.push(Note::PlatformCap);
            }
            let bitrate = usable.min(cap).max(800);
            (bitrate, res_for_bitrate(bitrate))
        }
        AutoconfigMode::Record => (0, (1920, 1080)),
    };

    // Fps e resolução pelo cronômetro: custo de codificação escala com os pixels.
    let (width, height, fps) = match hw.speed_1080p60 {
        None => {
            notes.push(Note::HardwareUnknown);
            (base_res.0, base_res.1, 30)
        }
        Some(speed) => {
            let speed_1080_60 = speed.max(0.01);
            let scaled = |w: u32, h: u32| speed_1080_60 * (1920.0 * 1080.0) / (w as f32 * h as f32);
            let ladder: Vec<(u32, u32)> = [(1920, 1080), (1600, 900), (1280, 720)]
                .into_iter()
                .filter(|(w, _)| *w <= base_res.0)
                .collect();
            let mut picked = None;
            // Gravação não tem bitrate alvo: o fps depende só do hardware.
            let rate_ok = input.mode == AutoconfigMode::Record || bitrate >= 2500;
            if want60 && rate_ok {
                picked = ladder
                    .iter()
                    .find(|(w, h)| scaled(*w, *h) >= 1.1)
                    .map(|(w, h)| (*w, *h, 60));
                if picked.is_none() {
                    notes.push(Note::Fps30Hardware);
                }
            } else if want60 {
                notes.push(Note::Fps30Hardware);
            }
            picked.unwrap_or_else(|| {
                // 30 fps custa metade: a mesma conta com fator 2.
                let (w, h) = ladder
                    .iter()
                    .find(|(w, h)| 2.0 * scaled(*w, *h) >= 1.1)
                    .copied()
                    .unwrap_or((1280, 720));
                (w, h, 30)
            })
        }
    };

    let slow_cpu = matches!(hw.speed_1080p60, Some(s) if s < 1.0);
    let (rate_control, cq, preset) = match input.mode {
        AutoconfigMode::Stream => {
            if slow_cpu && !hw.hardware {
                notes.push(Note::SoftwareSlow);
            }
            let preset = if slow_cpu && !hw.hardware {
                EncoderPreset::Performance
            } else {
                EncoderPreset::Balanced
            };
            (RateControl::Cbr, 0, preset)
        }
        AutoconfigMode::Record => {
            notes.push(Note::RecordingCqp);
            let cq = if height >= 1080 { 20 } else { 22 };
            let preset = if hw.hardware {
                EncoderPreset::Balanced
            } else {
                EncoderPreset::Quality
            };
            (RateControl::Cqp, cq, preset)
        }
    };

    Recommendation {
        mode: input.mode,
        width,
        height,
        fps,
        encoder,
        encoder_name: hw.encoder_name.clone(),
        rate_control,
        bitrate_kbps: if input.mode == AutoconfigMode::Stream {
            bitrate
        } else {
            0
        },
        cq,
        keyint_sec: 2,
        preset,
        notes,
    }
}

/// Monta a URL do teste. Twitch: `?bandwidthtest=true` na chave (não entra no ar).
pub fn build_test_url(platform: PlatformId, server: &str, key: &str) -> Result<String, String> {
    let key_for_test = if platform == PlatformId::Twitch {
        format!("{}?bandwidthtest=true", key.trim())
    } else {
        key.trim().to_string()
    };
    build_endpoint(server, &key_for_test)
        .map(|e| e.url)
        .map_err(|e| redact_secrets(&e, &[key.trim()]))
}

/// Extrai `speed=1.02x` de uma linha do `-progress`.
pub fn parse_speed(line: &str) -> Option<f32> {
    line.trim()
        .strip_prefix("speed=")
        .map(|v| v.trim().trim_end_matches('x'))
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0)
}

/// Argumentos do FFmpeg para um degrau de teste (transmissão sintética em tempo real).
pub fn step_args(encoder: &str, target_kbps: u32, seconds: u32, url: &str) -> Vec<String> {
    let (w, h) = if target_kbps >= 4500 {
        (1920, 1080)
    } else {
        (1280, 720)
    };
    let mut args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostats",
        "-progress",
        "pipe:1",
        "-re",
        "-f",
        "lavfi",
        "-i",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    args.push(format!("testsrc2=size={w}x{h}:rate=30"));
    args.extend(["-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=48000"].map(String::from));
    args.extend(["-t".into(), seconds.to_string()]);
    args.extend(["-map", "0:v", "-map", "1:a", "-c:v", encoder].map(String::from));
    if encoder == "libx264" {
        args.extend(["-preset", "veryfast", "-tune", "zerolatency"].map(String::from));
    }
    args.extend(["-b:v".to_string(), format!("{target_kbps}k")]);
    args.extend(["-maxrate".to_string(), format!("{target_kbps}k")]);
    args.extend(["-bufsize".to_string(), format!("{}k", target_kbps * 2)]);
    args.extend(
        [
            "-g", "60", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k", "-f", "flv",
        ]
        .map(String::from),
    );
    args.push(url.to_string());
    args
}

fn ffmpeg_command(bin: &str, args: &[String]) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000u32);
    }
    cmd
}

/// Cronometra uma codificação de 2 s em 1080p60 com o melhor encoder disponível.
pub async fn probe_hardware(ffmpeg_bin: &str, encoders: Vec<String>) -> HardwareProbe {
    let encoder_name = pick_encoder_name(&encoders).to_string();
    let (_, hardware) = encoder_kind_for(&encoder_name);
    let cpu_threads = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1);
    let args: Vec<String> = [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostats",
        "-progress",
        "pipe:1",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=1920x1080:rate=60",
        "-t",
        "2",
        "-c:v",
        &encoder_name,
        "-f",
        "null",
        "-",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let speed = match tokio::time::timeout(HW_TIMEOUT, run_collect_speed(ffmpeg_bin, &args)).await {
        Ok(Ok(v)) => v,
        _ => None,
    };
    HardwareProbe {
        cpu_threads,
        encoders,
        encoder_name,
        hardware,
        speed_1080p60: speed,
    }
}

/// Roda um FFmpeg curto e devolve o `speed=` médio das amostras finais.
async fn run_collect_speed(bin: &str, args: &[String]) -> Result<Option<f32>, String> {
    let mut child = ffmpeg_command(bin, args)
        .spawn()
        .map_err(|e| format!("FFmpeg indisponível: {e}"))?;
    let stdout = child.stdout.take().ok_or("sem stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut speeds = Vec::new();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some(s) = parse_speed(&line) {
            speeds.push(s);
        }
    }
    let _ = child.wait().await;
    // Ignora a primeira amostra (inicialização do encoder).
    let tail: Vec<f32> = speeds.iter().skip(1).copied().collect();
    if tail.is_empty() {
        return Ok(speeds.last().copied());
    }
    Ok(Some(tail.iter().sum::<f32>() / tail.len() as f32))
}

/// Executa um degrau do teste de banda e devolve as métricas medidas.
///
/// Cancelável: o cancelamento mata o FFmpeg e retorna `Err("cancelado")`.
pub async fn run_step(
    ffmpeg_bin: &str,
    encoder: &str,
    url: &str,
    key_for_redaction: &str,
    target_kbps: u32,
    cancel: &CancellationToken,
) -> Result<StepResult, String> {
    let args = step_args(encoder, target_kbps, STEP_SECONDS, url);
    let mut child = ffmpeg_command(ffmpeg_bin, &args)
        .spawn()
        .map_err(|e| format!("Não foi possível iniciar o FFmpeg: {e}"))?;
    let stdout = child.stdout.take().ok_or("sem stdout")?;
    let stderr = child.stderr.take();
    let stderr_task = tokio::spawn(async move {
        let mut buf = VecDeque::new();
        if let Some(err) = stderr {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if buf.len() >= 8 {
                    buf.pop_front();
                }
                buf.push_back(line);
            }
        }
        buf
    });

    let started = Instant::now();
    let mut lines = BufReader::new(stdout).lines();
    let mut prog = FfmpegProgress::default();
    let mut speeds: Vec<f32> = Vec::new();
    let mut baseline: Option<(f64, u64)> = None;
    let mut last_size = 0u64;
    let mut last_t = 0.0f64;
    let mut frames = 0u64;
    let mut dropped = 0u64;
    let deadline = Instant::now() + Duration::from_secs((STEP_SECONDS + 5) as u64) + STEP_GRACE;

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err("cancelado".to_string());
            }
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
                return Err("O teste excedeu o tempo limite.".to_string());
            }
            line = lines.next_line() => {
                match line {
                    Ok(Some(line)) => {
                        let t = started.elapsed().as_secs_f64();
                        if let Some(s) = parse_speed(&line) {
                            if t >= WARMUP_SECONDS {
                                speeds.push(s);
                            }
                        }
                        if let Some(v) = line.trim().strip_prefix("frame=") {
                            frames = v.trim().parse().unwrap_or(frames);
                        }
                        parse_progress_line(&line, &mut prog);
                        dropped = prog.dropped_frames;
                        let is_block_end = matches!(line.trim(), "progress=continue" | "progress=end");
                        if is_block_end && t >= WARMUP_SECONDS {
                            if baseline.is_none() {
                                baseline = Some((t, prog.total_size_bytes));
                            }
                            last_size = prog.total_size_bytes;
                            last_t = t;
                        }
                    }
                    _ => break,
                }
            }
        }
    }

    let status = child.wait().await.map_err(|e| e.to_string())?;
    let err_lines = stderr_task.await.unwrap_or_default();
    if !status.success() && speeds.is_empty() {
        let last = err_lines
            .iter()
            .rev()
            .find(|l| !l.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| "o FFmpeg encerrou sem detalhes".to_string());
        return Err(redact_secrets(
            &format!("Falha no teste: {last}"),
            &[key_for_redaction],
        ));
    }

    let (t0, bytes0) = baseline.unwrap_or((0.0, 0));
    let elapsed = (last_t - t0).max(0.001);
    let achieved_kbps = if last_size > bytes0 {
        ((last_size - bytes0) as f64 * 8.0 / 1000.0 / elapsed) as f32
    } else {
        0.0
    };
    let speed = if speeds.is_empty() {
        0.0
    } else {
        speeds.iter().sum::<f32>() / speeds.len() as f32
    };
    let dropped_ratio = if frames > 0 {
        dropped as f32 / frames as f32
    } else {
        0.0
    };
    Ok(StepResult {
        target_kbps,
        achieved_kbps,
        speed,
        dropped_ratio,
        passed: step_passes(target_kbps, achieved_kbps, speed, dropped_ratio),
    })
}

/// Pedido de auto-configuração (a chave fica só aqui, nunca é serializada).
#[derive(Clone)]
pub struct AutoconfigRequest {
    pub mode: AutoconfigMode,
    pub fps_pref: FpsPreference,
    pub platform: PlatformId,
    pub destination_id: Option<String>,
    /// Servidor RTMP do destino (apenas modo transmissão).
    pub server: String,
    /// Chave do destino (apenas modo transmissão).
    pub key: String,
}

impl std::fmt::Debug for AutoconfigRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutoconfigRequest")
            .field("mode", &self.mode)
            .field("fps_pref", &self.fps_pref)
            .field("platform", &self.platform)
            .field("destination_id", &self.destination_id)
            .field("key", &"••••")
            .finish()
    }
}

/// Progresso enviado à interface (`autoconfig:progress`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoconfigProgress {
    /// `hardware` ou `bandwidth`.
    pub phase: String,
    pub step: u32,
    pub target_kbps: u32,
    pub achieved_kbps: f32,
    pub speed: f32,
    pub passed: bool,
}

/// Resultado completo (`autoconfig:result`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoconfigResult {
    pub mode: AutoconfigMode,
    pub platform: PlatformId,
    pub destination_id: Option<String>,
    pub hardware: HardwareProbe,
    pub steps: Vec<StepResult>,
    pub measured_kbps: Option<u32>,
    pub recommendation: Recommendation,
}

/// Executa o assistente inteiro. `on_progress` recebe cada marco; o cancelamento devolve `Err`.
pub async fn run_autoconfig(
    req: AutoconfigRequest,
    ffmpeg_bin: String,
    cancel: CancellationToken,
    on_progress: impl Fn(AutoconfigProgress) + Send,
) -> Result<AutoconfigResult, String> {
    let available = crate::encoder::probe_available_encoders(&ffmpeg_bin).await;
    if cancel.is_cancelled() {
        return Err("cancelado".into());
    }
    let hardware = probe_hardware(&ffmpeg_bin, available).await;
    on_progress(AutoconfigProgress {
        phase: "hardware".into(),
        step: 0,
        target_kbps: 0,
        achieved_kbps: 0.0,
        speed: hardware.speed_1080p60.unwrap_or(0.0),
        passed: hardware.speed_1080p60.is_some(),
    });

    let mut steps: Vec<StepResult> = Vec::new();
    let mut measured_kbps = None;
    if req.mode == AutoconfigMode::Stream {
        let url = build_test_url(req.platform, &req.server, &req.key)?;
        let mut history: Vec<(u32, bool)> = Vec::new();
        loop {
            let target = match next_target(&history) {
                NextStep::Try(t) => t,
                NextStep::Done(best) => {
                    measured_kbps = (best > 0).then_some(best);
                    break;
                }
            };
            if cancel.is_cancelled() {
                return Err("cancelado".into());
            }
            let step = run_step(
                &ffmpeg_bin,
                &hardware.encoder_name,
                &url,
                &req.key,
                target,
                &cancel,
            )
            .await?;
            on_progress(AutoconfigProgress {
                phase: "bandwidth".into(),
                step: steps.len() as u32 + 1,
                target_kbps: step.target_kbps,
                achieved_kbps: step.achieved_kbps,
                speed: step.speed,
                passed: step.passed,
            });
            history.push((target, step.passed));
            // Lembrete: o último degrau aprovado define a medição; reduções param no primeiro sucesso.
            steps.push(step);
            if steps.len() >= 6 {
                measured_kbps = history.iter().filter(|(_, p)| *p).map(|(t, _)| *t).max();
                break;
            }
        }
    }

    let recommendation = recommend(&RecommendInput {
        mode: req.mode,
        fps_pref: req.fps_pref,
        platform: req.platform,
        measured_kbps,
        hardware: hardware.clone(),
    });
    Ok(AutoconfigResult {
        mode: req.mode,
        platform: req.platform,
        destination_id: req.destination_id,
        hardware,
        steps,
        measured_kbps,
        recommendation,
    })
}

/// Estado do assistente visível ao motor (uma execução por vez).
#[derive(Default)]
struct RunnerState {
    running: bool,
    cancel: Option<CancellationToken>,
    last_progress: Option<AutoconfigProgress>,
    last_result: Option<AutoconfigResult>,
    last_error: Option<String>,
}

/// Controla a execução do assistente: início único, cancelamento e último resultado.
#[derive(Default)]
pub struct AutoconfigRunner {
    state: Mutex<RunnerState>,
}

fn runner() -> &'static AutoconfigRunner {
    static RUNNER: OnceLock<AutoconfigRunner> = OnceLock::new();
    RUNNER.get_or_init(AutoconfigRunner::default)
}

impl AutoconfigRunner {
    fn lock(&self) -> std::sync::MutexGuard<'_, RunnerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Marca o início de uma execução. Erro se já houver uma rodando.
    pub fn begin(&self) -> Result<CancellationToken, String> {
        let mut st = self.lock();
        if st.running {
            return Err("Já existe um teste de configuração em andamento.".into());
        }
        let token = CancellationToken::new();
        st.running = true;
        st.cancel = Some(token.clone());
        st.last_progress = None;
        st.last_error = None;
        Ok(token)
    }

    pub fn cancel(&self) {
        if let Some(token) = self.lock().cancel.as_ref() {
            token.cancel();
        }
    }

    pub fn set_progress(&self, p: AutoconfigProgress) {
        self.lock().last_progress = Some(p);
    }

    pub fn finish(&self, outcome: Result<AutoconfigResult, String>) {
        let mut st = self.lock();
        st.running = false;
        st.cancel = None;
        match outcome {
            Ok(res) => {
                st.last_result = Some(res);
                st.last_error = None;
            }
            Err(err) => st.last_error = Some(err),
        }
    }

    pub fn snapshot(&self) -> Value {
        let st = self.lock();
        json!({
            "ok": true,
            "running": st.running,
            "progress": st.last_progress,
            "result": st.last_result,
            "error": st.last_error,
        })
    }

    pub fn last_result(&self) -> Option<AutoconfigResult> {
        self.lock().last_result.clone()
    }
}

/// Acesso ao estado global do assistente (um por processo).
pub fn global_runner() -> &'static AutoconfigRunner {
    runner()
}

/// Converte a recomendação em patch de configurações (`autoconfig.apply`).
pub fn recommendation_patch(rec: &Recommendation) -> Value {
    let enc = serde_json::to_value(rec.encoder).unwrap_or(Value::Null);
    let preset = serde_json::to_value(rec.preset).unwrap_or(Value::Null);
    let rate = serde_json::to_value(rec.rate_control).unwrap_or(Value::Null);
    match rec.mode {
        AutoconfigMode::Stream => json!({
            "video": {
                "outputWidth": rec.width,
                "outputHeight": rec.height,
                "fpsNum": rec.fps,
                "fpsDen": 1
            },
            "quality": {
                "fps": rec.fps,
                "maxHeight": rec.height,
                "maxBitrateKbps": rec.bitrate_kbps
            },
            "streamEncoder": {
                "kind": enc,
                "rateControl": rate,
                "bitrateKbps": rec.bitrate_kbps,
                "maxBitrateKbps": rec.bitrate_kbps,
                "keyintSec": rec.keyint_sec,
                "preset": preset
            }
        }),
        AutoconfigMode::Record => json!({
            "recording": {
                "useStreamEncoder": false,
                "encoder": {
                    "kind": enc,
                    "rateControl": rate,
                    "cq": rec.cq,
                    "keyintSec": rec.keyint_sec,
                    "preset": preset
                }
            }
        }),
    }
}

// ------------------------------------------------------------------ Ações do motor (RPC)

use crate::rpc::AppEngine;
use std::sync::Arc;

/// Interpreta `mode` ("stream" | "record"). Padrão: transmissão.
fn parse_mode(params: &Value) -> AutoconfigMode {
    match params.get("mode").and_then(Value::as_str) {
        Some("record") => AutoconfigMode::Record,
        _ => AutoconfigMode::Stream,
    }
}

/// Interpreta `fpsPreference` ("60" | "30", também "sixty" | "thirty"). Padrão: 60.
fn parse_fps_pref(params: &Value) -> FpsPreference {
    match params
        .get("fpsPreference")
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_u64().map(|n| n.to_string()))
        })
        .as_deref()
    {
        Some("30") | Some("thirty") => FpsPreference::Thirty,
        _ => FpsPreference::Sixty,
    }
}

impl AppEngine {
    /// `autoconfig.start`: valida, reserva a execução e roda o assistente em segundo plano.
    pub(crate) async fn autoconfig_start(self: &Arc<Self>, params: Value) -> Value {
        let mode = parse_mode(&params);
        let fps_pref = parse_fps_pref(&params);
        let destination_id = params
            .get("destinationId")
            .and_then(Value::as_str)
            .map(str::to_string);
        let confirmed = params
            .get("confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let req = match mode {
            AutoconfigMode::Record => AutoconfigRequest {
                mode,
                fps_pref,
                platform: PlatformId::Custom,
                destination_id,
                server: String::new(),
                key: String::new(),
            },
            AutoconfigMode::Stream => {
                let settings = self.store.snapshot();
                let Some(dest) = destination_id
                    .as_deref()
                    .and_then(|id| settings.destinations.iter().find(|d| d.id == id))
                else {
                    return json!({ "ok": false, "error": "Escolha um destino para testar a conexão." });
                };
                let Some(key) = self.store.destination_stream_key(&dest.id) else {
                    return json!({ "ok": false, "error": "Este destino ainda não tem chave de transmissão." });
                };
                if dest.platform != PlatformId::Twitch && !confirmed {
                    return json!({
                        "ok": false,
                        "code": "confirm_required",
                        "error": "Este teste pode aparecer brevemente ao vivo nesta plataforma. Confirme para continuar."
                    });
                }
                AutoconfigRequest {
                    mode,
                    fps_pref,
                    platform: dest.platform,
                    destination_id: Some(dest.id.clone()),
                    server: dest.server.clone(),
                    key,
                }
            }
        };

        let token = match global_runner().begin() {
            Ok(t) => t,
            Err(e) => return json!({ "ok": false, "error": e }),
        };
        let bin = self.multistream.lock().await.ffmpeg_bin();
        let eng = self.clone();
        tokio::spawn(async move {
            let progress_eng = eng.clone();
            let outcome = run_autoconfig(req, bin, token, move |p| {
                global_runner().set_progress(p.clone());
                progress_eng.emit("autoconfig:progress", json!(p));
            })
            .await;
            match &outcome {
                Ok(res) => eng.emit("autoconfig:result", json!({ "ok": true, "result": res })),
                Err(err) => eng.emit("autoconfig:result", json!({ "ok": false, "error": err })),
            }
            global_runner().finish(outcome);
        });
        json!({ "ok": true, "started": true })
    }

    /// `autoconfig.apply`: grava a última recomendação nas configurações do motor.
    pub(crate) async fn autoconfig_apply(&self) -> Value {
        let Some(result) = global_runner().last_result() else {
            return json!({ "ok": false, "error": "Nenhum resultado para aplicar. Rode o teste primeiro." });
        };
        let patch = recommendation_patch(&result.recommendation);
        let (_prev, next) = self.apply_settings_patch_internal(patch).await;
        json!({ "ok": true, "settings": next })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw(speed: Option<f32>, name: &str) -> HardwareProbe {
        HardwareProbe {
            cpu_threads: 8,
            encoders: vec![name.to_string()],
            encoder_name: name.to_string(),
            hardware: encoder_kind_for(name).1,
            speed_1080p60: speed,
        }
    }

    fn stream_input(
        measured: Option<u32>,
        fps: FpsPreference,
        speed: Option<f32>,
    ) -> RecommendInput {
        RecommendInput {
            mode: AutoconfigMode::Stream,
            fps_pref: fps,
            platform: PlatformId::Twitch,
            measured_kbps: measured,
            hardware: hw(speed, "libx264"),
        }
    }

    #[test]
    fn ladder_goes_up_then_stops_and_down_then_stops() {
        assert_eq!(next_target(&[]), NextStep::Try(6000));
        assert_eq!(next_target(&[(6000, true)]), NextStep::Try(8000));
        assert_eq!(
            next_target(&[(6000, true), (8000, true)]),
            NextStep::Try(10000)
        );
        assert_eq!(
            next_target(&[(6000, true), (8000, true), (10000, true)]),
            NextStep::Done(10000)
        );
        assert_eq!(
            next_target(&[(6000, true), (8000, false)]),
            NextStep::Done(6000)
        );
        assert_eq!(next_target(&[(6000, false)]), NextStep::Try(4500));
        assert_eq!(
            next_target(&[(6000, false), (4500, true)]),
            NextStep::Done(4500)
        );
        assert_eq!(
            next_target(&[(6000, false), (4500, false), (3000, false)]),
            NextStep::Try(2000)
        );
        assert_eq!(
            next_target(&[(6000, false), (4500, false), (3000, false), (2000, false)]),
            NextStep::Done(0)
        );
    }

    #[test]
    fn step_pass_requires_throughput_speed_and_drops() {
        assert!(step_passes(6000, 5800.0, 1.0, 0.0));
        assert!(!step_passes(6000, 5600.0, 1.0, 0.0), "95 % do alvo");
        assert!(!step_passes(6000, 6000.0, 0.9, 0.0), "speed < 0.98");
        assert!(!step_passes(6000, 6000.0, 1.0, 0.05), "frames perdidos");
    }

    #[test]
    fn twitch_test_key_gets_bandwidth_flag_and_others_do_not() {
        let url = build_test_url(
            PlatformId::Twitch,
            "rtmp://live.twitch.tv/app",
            "live_123_abc",
        )
        .expect("url twitch");
        assert!(url.contains("bandwidthtest=true"), "{url}");
        let url = build_test_url(
            PlatformId::Youtube,
            "rtmp://a.rtmp.youtube.com/live2",
            "abcd-1234",
        )
        .expect("url youtube");
        assert!(!url.contains("bandwidthtest"), "{url}");
        let err = build_test_url(PlatformId::Twitch, "ftp://x", "live_123_abc").unwrap_err();
        assert!(!err.contains("live_123_abc"));
    }

    #[test]
    fn recommendation_uses_80_percent_capped_by_platform() {
        let rec = recommend(&stream_input(
            Some(10_000),
            FpsPreference::Thirty,
            Some(2.0),
        ));
        assert_eq!(rec.bitrate_kbps, 6000, "teto da Twitch");
        assert!(rec.notes.contains(&Note::PlatformCap));

        let rec = recommend(&stream_input(Some(5000), FpsPreference::Thirty, Some(2.0)));
        assert_eq!(rec.bitrate_kbps, 4000);
        assert_eq!(rec.rate_control, RateControl::Cbr);
        assert_eq!(rec.keyint_sec, 2);
        assert_eq!((rec.width, rec.height), (1600, 900));
        assert_eq!(rec.fps, 30);
    }

    #[test]
    fn sixty_fps_only_when_hardware_sustains_it() {
        let fast = recommend(&stream_input(Some(7000), FpsPreference::Sixty, Some(1.8)));
        assert_eq!(fast.fps, 60);
        assert_eq!((fast.width, fast.height), (1920, 1080));

        let slow = recommend(&stream_input(Some(7000), FpsPreference::Sixty, Some(0.4)));
        assert_eq!(slow.fps, 30);
        assert!(slow.notes.contains(&Note::Fps30Hardware));
        assert!(slow.notes.contains(&Note::SoftwareSlow));
        assert_eq!(slow.preset, EncoderPreset::Performance);
    }

    #[test]
    fn unknown_hardware_and_missing_bandwidth_are_conservative() {
        let rec = recommend(&stream_input(None, FpsPreference::Sixty, None));
        assert_eq!(rec.fps, 30);
        assert!(rec.notes.contains(&Note::NoMeasurement));
        assert!(rec.notes.contains(&Note::HardwareUnknown));

        let rec = recommend(&stream_input(Some(0), FpsPreference::Thirty, Some(2.0)));
        assert!(rec.notes.contains(&Note::UnstableConnection));
        assert_eq!(rec.bitrate_kbps, 1200);
    }

    #[test]
    fn low_bandwidth_drops_resolution() {
        let rec = recommend(&stream_input(Some(2000), FpsPreference::Thirty, Some(2.0)));
        assert_eq!((rec.width, rec.height), (1280, 720));
        assert_eq!(rec.bitrate_kbps, 1600);
    }

    #[test]
    fn record_mode_ignores_bandwidth_and_uses_cqp() {
        let input = RecommendInput {
            mode: AutoconfigMode::Record,
            fps_pref: FpsPreference::Sixty,
            platform: PlatformId::Custom,
            measured_kbps: Some(100),
            hardware: hw(Some(1.5), "h264_nvenc"),
        };
        let rec = recommend(&input);
        assert_eq!(rec.rate_control, RateControl::Cqp);
        assert_eq!(rec.cq, 20);
        assert_eq!(rec.bitrate_kbps, 0);
        assert_eq!(rec.encoder, EncoderKind::Nvenc);
        assert_eq!(rec.fps, 60);
        assert!(rec.notes.contains(&Note::RecordingCqp));
    }

    #[test]
    fn picks_gpu_encoder_before_software() {
        assert_eq!(
            pick_encoder_name(&["libx264".into(), "h264_qsv".into()]),
            "h264_qsv"
        );
        assert_eq!(
            pick_encoder_name(&["libx264".into(), "libx265".into()]),
            "libx264"
        );
        assert_eq!(pick_encoder_name(&[]), "libx264");
        assert_eq!(
            pick_encoder_name(&["libopenh264".into(), "libsvtav1".into()]),
            "libopenh264"
        );
    }

    #[test]
    fn parses_speed_lines() {
        assert_eq!(parse_speed("speed=1.02x"), Some(1.02));
        assert_eq!(parse_speed("speed=N/A"), None);
        assert_eq!(parse_speed("frame=12"), None);
    }

    #[test]
    fn step_args_pace_in_real_time_and_map_audio() {
        let args = step_args("libx264", 6000, 8, "rtmp://x/y/z");
        assert!(args.iter().any(|a| a == "-re"));
        assert!(args.windows(2).any(|w| w[0] == "-b:v" && w[1] == "6000k"));
        assert!(args.windows(2).any(|w| w[0] == "-t" && w[1] == "8"));
        assert_eq!(args.last().map(String::as_str), Some("rtmp://x/y/z"));
    }

    #[test]
    fn runner_allows_one_run_and_keeps_last_result() {
        let r = AutoconfigRunner::default();
        let token = r.begin().expect("primeira execução");
        assert!(r.begin().is_err());
        r.cancel();
        assert!(token.is_cancelled());
        r.finish(Err("cancelado".into()));
        assert!(r.begin().is_ok());
    }

    #[test]
    fn apply_patch_targets_stream_or_recording_fields() {
        let rec = recommend(&stream_input(Some(5000), FpsPreference::Thirty, Some(2.0)));
        let patch = recommendation_patch(&rec);
        assert_eq!(patch["streamEncoder"]["bitrateKbps"], json!(4000));
        assert!(patch.get("recording").is_none());
        let rec = recommend(&RecommendInput {
            mode: AutoconfigMode::Record,
            ..stream_input(None, FpsPreference::Thirty, Some(2.0))
        });
        let patch = recommendation_patch(&rec);
        assert_eq!(patch["recording"]["encoder"]["rateControl"], json!("cqp"));
        assert!(patch.get("streamEncoder").is_none());
    }
}

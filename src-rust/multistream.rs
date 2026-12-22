use crate::abr::{CongestionSample, DynamicBitrateController};
use crate::encoder::{
    audio_output_notes, av_encoder_args, av_encoder_args_video, needs_vaapi_device,
    probe_available_encoders, AudioCodec, AudioSink, AudioTarget,
};
use crate::media_feed::pcm_to_bytes;
use crate::protocol::{
    AbrDestinationTelemetry, AudioOutputSettings, CanvasOrientation, Destination,
    DestinationStatus, DynamicBitrateSettings, EncoderSettings, MultistreamEngineStatus,
    MultistreamStatus, MultistreamTarget, MultistreamTargetStatus, NetworkSettings, VideoSettings,
};
use crate::rtmp_publisher::{
    FlvDemuxer, FlvTag, PersistentRtmpSession, TimestampRebaser, FLV_TAG_SCRIPT_DATA, FLV_TAG_VIDEO,
};
use bytes::Bytes;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use url::Url;

/// Pacotes WebM em espera por grupo (poucos KB cada).
const CHUNK_QUEUE_CAP: usize = 64;
const CHUNK_STDIN_QUEUE_CAP: usize = 16;
/// Quadros BGRA crus em espera por grupo. Cada quadro 1080p ocupa ~8 MiB: as filas de antes
/// (64 + 16) deixavam um encoder atrasado segurar mais de 600 MiB e mandar imagem velha ao vivo.
const RAW_FRAME_QUEUE_CAP: usize = 6;
const RAW_FRAME_STDIN_QUEUE_CAP: usize = 3;
/// Blocos de 10 ms de áudio em espera (~2,5 s; ~4 KB cada). Áudio é barato de guardar e um bloco
/// perdido é um estalo, então a fila é bem mais longa que a de vídeo.
const AUDIO_QUEUE_CAP: usize = 256;
/// Blocos mantidos quando o FFmpeg conecta: o que se acumulou enquanto ele abria já é passado.
const AUDIO_START_BACKLOG: usize = 2;
/// `-thread_queue_size` do vídeo cru: o FFmpeg guarda os quadros inteiros, fora do PrismCast.
pub(crate) const VIDEO_INPUT_QUEUE: &str = "8";
/// `-thread_queue_size` do áudio PCM (blocos pequenos).
pub(crate) const AUDIO_INPUT_QUEUE: &str = "1024";
const FLV_TAG_QUEUE_CAP: usize = 128;
const STDERR_RING_CAP: usize = 60;
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
/// Prazo do probe de encoders: inicializar o driver da GPU na primeira vez é lento.
pub(crate) const HW_PROBE_TIMEOUT: Duration = Duration::from_secs(8);
/// Tempo de vídeo saindo sem falhas para a contagem de reconexões recomeçar.
const STABLE_AFTER: Duration = Duration::from_secs(5);
/// Prazo para o encoder entregar o primeiro quadro.
const FIRST_VIDEO_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_GRACE: Duration = Duration::from_millis(1500);
/// Teto de memória do atraso da transmissão. Acima disso as tags mais antigas saem antes do tempo.
const STREAM_DELAY_CAP_BYTES: usize = 1024 * 1024 * 1024;
const MUXER_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_CANVAS_H: (u32, u32) = (1920, 1080);
const DEFAULT_CANVAS_V: (u32, u32) = (1080, 1920);

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Valida e monta o endpoint RTMP/RTMPS com segurança estrita:
/// - Aceita apenas esquemas `rtmp://` ou `rtmps://` (bloqueia `file://`, paths locais, etc.)
/// - Bloqueia flags FFmpeg (`-*`), whitespace, quebras de linha e credenciais vazias.
pub fn validate_and_build_rtmp_endpoint(server: &str, key: &str) -> Result<String, String> {
    let base = server.trim();
    let key_clean = key.trim();

    if base.is_empty() {
        return Err("Endereço do servidor RTMP não informado.".to_string());
    }
    if key_clean.is_empty() {
        return Err("Chave de transmissão não informada.".to_string());
    }
    if base.starts_with('-') || key_clean.starts_with('-') {
        return Err("URL ou chave inválida (prefixo '-' não permitido).".to_string());
    }
    if base.chars().any(char::is_whitespace) || key_clean.chars().any(char::is_whitespace) {
        return Err("URL ou chave RTMP não pode conter espaços ou quebras de linha.".to_string());
    }

    let parsed = Url::parse(base).map_err(|e| format!("URL RTMP inválida: {e}"))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if scheme != "rtmp" && scheme != "rtmps" {
        return Err(format!(
            "Protocolo não permitido ({scheme}): use apenas rtmp:// ou rtmps://"
        ));
    }
    if parsed.host_str().map(str::is_empty).unwrap_or(true) {
        return Err("URL RTMP sem host válido.".to_string());
    }

    let clean_base = base.trim_end_matches('/');
    let clean_key = key_clean.trim_start_matches('/');
    if clean_key.is_empty() || clean_key.contains(['|', '"', '\'', '\\']) {
        return Err("Chave de transmissão contém caracteres inválidos.".to_string());
    }

    let full = format!("{clean_base}/{clean_key}");
    Url::parse(&full).map_err(|e| format!("Endpoint RTMP inválido: {e}"))?;
    Ok(full)
}

/// Protocolo de entrega de um destino. RTMP/RTMPS usa o FLV (com `tee` entre destinos iguais);
/// SRT, RIST, WHIP e HLS têm saída própria (um processo FFmpeg por destino).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum OutputProtocol {
    Rtmp,
    Srt,
    Rist,
    Whip,
    /// HLS gravado em uma pasta local (`hls+file://`).
    HlsFile,
    /// HLS enviado por HTTP PUT (`hls+https://`).
    HlsHttps,
}

impl OutputProtocol {
    pub fn label(self) -> &'static str {
        match self {
            OutputProtocol::Rtmp => "RTMP",
            OutputProtocol::Srt => "SRT",
            OutputProtocol::Rist => "RIST",
            OutputProtocol::Whip => "WHIP",
            OutputProtocol::HlsFile | OutputProtocol::HlsHttps => "HLS",
        }
    }
}

/// Endpoint validado e pronto para o FFmpeg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltEndpoint {
    pub protocol: OutputProtocol,
    /// URL de destino. No SRT e no RIST a chave vai como parâmetro de query (`streamid`/`secret`,
    /// já codificada). Em HLS é a pasta (`hls+file`) ou a URL-base com barra final (`hls+https`);
    /// `index.m3u8` e `seg_%05d.ts` são acrescentados ao montar os argumentos.
    pub url: String,
    /// Token de autorização (WHIP e HLS HTTPS). Fica fora da URL para não aparecer em logs de endpoint.
    pub token: Option<String>,
}

/// Escolhe o protocolo pelo esquema do servidor. Desconhecido cai em RTMP, que valida o próprio esquema.
pub fn output_protocol_for_server(server: &str) -> OutputProtocol {
    let lower = server.trim().to_ascii_lowercase();
    if lower.starts_with("srt://") {
        OutputProtocol::Srt
    } else if lower.starts_with("rist://") {
        OutputProtocol::Rist
    } else if lower.starts_with(HLS_FILE_PREFIX) {
        OutputProtocol::HlsFile
    } else if lower.starts_with("hls+") {
        // `hls+https://` e também `hls+http://`, que é recusado com mensagem própria.
        OutputProtocol::HlsHttps
    } else if lower.starts_with("whip://")
        || lower.starts_with("whips://")
        || lower.starts_with("https://")
        || lower.starts_with("http://")
    {
        OutputProtocol::Whip
    } else {
        OutputProtocol::Rtmp
    }
}

/// Só RTMP exige chave na URL; SRT, RIST, WHIP e HLS podem funcionar sem ela.
pub fn key_required(server: &str) -> bool {
    output_protocol_for_server(server) == OutputProtocol::Rtmp
}

/// Rótulo curto do protocolo para a UI (badge), ou `None` para RTMP.
pub fn destination_protocol_badge(server: &str) -> Option<&'static str> {
    match output_protocol_for_server(server) {
        OutputProtocol::Rtmp => None,
        other => Some(other.label()),
    }
}

const HLS_FILE_PREFIX: &str = "hls+file://";

/// Valida e monta o endpoint de qualquer destino suportado, conforme o esquema do servidor:
/// `rtmp(s)://` (chave na URL), `srt://host:porta` (chave vira `streamid`),
/// `rist://host:porta` (chave vira `secret`), `hls+file:///pasta` (grava localmente),
/// `hls+https://host/caminho/` (envia por HTTP PUT com a chave como Bearer) ou
/// `whip(s)://` / `https://` (endpoint WHIP; a chave é o token de autorização).
/// Erros passam por [`redact_secrets`] para nunca expor a chave.
pub fn build_endpoint(server: &str, key: &str) -> Result<BuiltEndpoint, String> {
    let key_clean = key.trim();
    let result = match output_protocol_for_server(server) {
        OutputProtocol::Rtmp => {
            validate_and_build_rtmp_endpoint(server, key).map(|url| BuiltEndpoint {
                protocol: OutputProtocol::Rtmp,
                url,
                token: None,
            })
        }
        OutputProtocol::Srt => build_srt_endpoint(server, key_clean),
        OutputProtocol::Rist => build_rist_endpoint(server, key_clean),
        OutputProtocol::Whip => build_whip_endpoint(server, key_clean),
        OutputProtocol::HlsFile => build_hls_file_endpoint(server),
        OutputProtocol::HlsHttps => build_hls_https_endpoint(server, key_clean),
    };
    result.map_err(|e| redact_secrets(&e, &[key_clean]))
}

/// Chave RIST com mais de 32 caracteres usa AES-256; as demais usam AES-128.
const RIST_LONG_SECRET: usize = 32;

fn build_rist_endpoint(server: &str, key: &str) -> Result<BuiltEndpoint, String> {
    let server = server.trim();
    check_endpoint_chars(server, key)?;
    let mut url = Url::parse(server).map_err(|e| format!("URL RIST inválida: {e}"))?;
    if url.host_str().map(str::is_empty).unwrap_or(true) {
        return Err("URL RIST sem host válido.".to_string());
    }
    if url.port().is_none() {
        return Err("URL RIST precisa de porta, por exemplo rist://servidor:5000.".to_string());
    }
    if !key.is_empty() {
        if url.query_pairs().any(|(k, _)| k == "secret") {
            return Err(
                "Informe a chave no campo de chave ou o secret na URL, não os dois.".to_string(),
            );
        }
        url.query_pairs_mut().append_pair("secret", key);
    }
    Ok(BuiltEndpoint {
        protocol: OutputProtocol::Rist,
        url: url.to_string(),
        token: None,
    })
}

/// `hls+file:///pasta/absoluta`: a pasta é criada na partida se não existir. Não recebe chave.
fn build_hls_file_endpoint(server: &str) -> Result<BuiltEndpoint, String> {
    let server = server.trim();
    let rest = &server[HLS_FILE_PREFIX.len()..];
    if rest.chars().any(char::is_control) {
        return Err("Caminho HLS contém caracteres inválidos.".to_string());
    }
    // O FFmpeg interpreta `%` no nome do segmento; uma pasta com `%` quebraria o padrão.
    if rest.contains('%') {
        return Err("Caminho HLS não pode conter '%'.".to_string());
    }
    let Some(folder) = hls_folder_path(rest) else {
        return Err(if cfg!(windows) {
            "Pasta HLS precisa de caminho absoluto, por exemplo hls+file:///C:/live.".to_string()
        } else {
            "Pasta HLS precisa de caminho absoluto, por exemplo hls+file:///var/www/live."
                .to_string()
        });
    };
    Ok(BuiltEndpoint {
        protocol: OutputProtocol::HlsFile,
        url: format!("{}/", folder.trim_end_matches(['/', '\\'])),
        token: None,
    })
}

/// Caminho da pasta a partir da parte após `hls+file://`, seguindo a convenção de URI de arquivo:
/// `/var/www/live` no Unix; `/C:/live` (ou `C:/live`, `C:\live`) no Windows. `None` se não for
/// um caminho absoluto no sistema atual.
fn hls_folder_path(rest: &str) -> Option<&str> {
    if cfg!(windows) {
        // `/C:/...` (forma de URI) → `C:/...`.
        let candidate = rest
            .strip_prefix('/')
            .filter(|r| has_drive_prefix(r))
            .unwrap_or(rest);
        (has_drive_prefix(candidate) || candidate.starts_with("\\\\")).then_some(candidate)
    } else {
        rest.starts_with('/').then_some(rest)
    }
}

/// `X:/` ou `X:\` no início (letra de drive do Windows).
fn has_drive_prefix(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

/// `hls+https://host/caminho`: a URL-base recebe barra final; a chave (se houver) vai como Bearer.
fn build_hls_https_endpoint(server: &str, token: &str) -> Result<BuiltEndpoint, String> {
    let server = server.trim();
    check_endpoint_chars(server, token)?;
    if server.to_ascii_lowercase().starts_with("hls+http://") {
        return Err("HLS por HTTP exige HTTPS: use hls+https://.".to_string());
    }
    let https = &server["hls+".len()..];
    let mut url = Url::parse(https).map_err(|e| format!("URL HLS inválida: {e}"))?;
    if url.scheme() != "https" {
        return Err("HLS por HTTP exige HTTPS: use hls+https://.".to_string());
    }
    if url.host_str().map(str::is_empty).unwrap_or(true) {
        return Err("URL HLS sem host válido.".to_string());
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err("URL HLS não pode ter query string nem fragmento.".to_string());
    }
    if !url.path().ends_with('/') {
        let with_slash = format!("{}/", url.path());
        url.set_path(&with_slash);
    }
    Ok(BuiltEndpoint {
        protocol: OutputProtocol::HlsHttps,
        url: url.to_string(),
        token: (!token.is_empty()).then(|| token.to_string()),
    })
}

/// Rejeita espaços, quebras de linha e prefixos `-` (que virariam flags do FFmpeg).
fn check_endpoint_chars(server: &str, key: &str) -> Result<(), String> {
    if server.is_empty() {
        return Err("Endereço do servidor não informado.".to_string());
    }
    if server.starts_with('-') || key.starts_with('-') {
        return Err("URL ou chave inválida (prefixo '-' não permitido).".to_string());
    }
    if server.chars().any(char::is_whitespace) || key.chars().any(char::is_whitespace) {
        return Err("URL ou chave não pode conter espaços ou quebras de linha.".to_string());
    }
    Ok(())
}

fn build_srt_endpoint(server: &str, key: &str) -> Result<BuiltEndpoint, String> {
    check_endpoint_chars(server, key)?;
    let mut url = Url::parse(server).map_err(|e| format!("URL SRT inválida: {e}"))?;
    if url.host_str().map(str::is_empty).unwrap_or(true) {
        return Err("URL SRT sem host válido.".to_string());
    }
    if url.port().is_none() {
        return Err("URL SRT precisa de porta, por exemplo srt://servidor:9000.".to_string());
    }
    if !key.is_empty() {
        if url.query_pairs().any(|(k, _)| k == "streamid") {
            return Err(
                "Informe a chave no campo de chave ou o streamid na URL, não os dois.".to_string(),
            );
        }
        url.query_pairs_mut().append_pair("streamid", key);
    }
    Ok(BuiltEndpoint {
        protocol: OutputProtocol::Srt,
        url: url.to_string(),
        token: None,
    })
}

fn build_whip_endpoint(server: &str, token: &str) -> Result<BuiltEndpoint, String> {
    check_endpoint_chars(server, token)?;
    let lower = server.to_ascii_lowercase();
    let https = if lower.starts_with("whip://") {
        format!("https://{}", &server["whip://".len()..])
    } else if lower.starts_with("whips://") {
        format!("https://{}", &server["whips://".len()..])
    } else if lower.starts_with("http://") {
        return Err("WHIP exige HTTPS: use https:// ou whip://.".to_string());
    } else {
        server.to_string()
    };
    let url = Url::parse(&https).map_err(|e| format!("URL WHIP inválida: {e}"))?;
    if url.host_str().map(str::is_empty).unwrap_or(true) {
        return Err("URL WHIP sem host válido.".to_string());
    }
    Ok(BuiltEndpoint {
        protocol: OutputProtocol::Whip,
        url: url.to_string(),
        token: (!token.is_empty()).then(|| token.to_string()),
    })
}

/// Confere se a lista de `ffmpeg -muxers` contém o muxer `name` (coluna logo após os flags).
pub fn muxer_list_contains(listing: &str, name: &str) -> bool {
    listing.lines().any(|line| {
        let mut cols = line.split_whitespace();
        matches!((cols.next(), cols.next()), (Some(flags), Some(n)) if flags.contains('E') && n == name)
    })
}

/// Confere se a saída `ffmpeg -protocols` tem o protocolo `name` na seção de saída (`Output:`).
/// O formato muda entre versões (uma linha ou uma por protocolo), então o teste é por palavra.
pub fn protocols_listing_has_output(listing: &str, name: &str) -> bool {
    let Some(pos) = listing.find("Output:") else {
        return false;
    };
    listing[pos + "Output:".len()..]
        .split_whitespace()
        .any(|word| word == name)
}

/// Cache do `-protocols` por binário: o probe roda uma vez por caminho de FFmpeg.
static PROTOCOL_CACHE: Mutex<BTreeMap<(String, String), bool>> = Mutex::new(BTreeMap::new());

/// Pergunta ao FFmpeg local se ele tem o protocolo de saída `name` (ex.: `rist`, que exige librist).
/// O resultado é guardado por (binário, protocolo); se o probe falhar, nada é guardado.
pub(crate) async fn ffmpeg_supports_protocol(bin: &str, name: &str) -> bool {
    let key = (bin.to_string(), name.to_string());
    if let Ok(cache) = PROTOCOL_CACHE.lock() {
        if let Some(found) = cache.get(&key) {
            return *found;
        }
    }
    let mut cmd = Command::new(bin);
    cmd.args(["-hide_banner", "-protocols"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    configure_no_window(&mut cmd);
    let Ok(child) = cmd.spawn() else {
        return false;
    };
    let Ok(Ok(out)) = tokio::time::timeout(MUXER_PROBE_TIMEOUT, child.wait_with_output()).await
    else {
        return false;
    };
    let found = protocols_listing_has_output(&String::from_utf8_lossy(&out.stdout), name);
    if let Ok(mut cache) = PROTOCOL_CACHE.lock() {
        cache.insert(key, found);
    }
    found
}

/// Pergunta ao FFmpeg local se ele tem o muxer `name` (ex.: `whip`, presente a partir do 7.1).
pub(crate) async fn ffmpeg_lists_muxer(bin: &str, name: &str) -> bool {
    let mut cmd = Command::new(bin);
    cmd.args(["-hide_banner", "-muxers"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    configure_no_window(&mut cmd);
    let Ok(child) = cmd.spawn() else {
        return false;
    };
    match tokio::time::timeout(MUXER_PROBE_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) => muxer_list_contains(&String::from_utf8_lossy(&out.stdout), name),
        _ => false,
    }
}

/// Redaciona todas as stream keys conhecidas de mensagens de log/erro antes de expor na UI.
pub fn redact_secrets(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        let s = secret.trim();
        if s.len() >= 3 {
            out = out.replace(s, "••••");
        }
    }
    out
}

/// Candidatos de binário FFmpeg empacotado junto ao executável, em ordem de preferência.
///
/// Função pura (recebe o caminho do executável e o SO alvo) para ser testável em qualquer plataforma:
/// - Windows e demais: `<dir do exe>/ffmpeg(.exe)`;
/// - macOS: também `<bundle>/Contents/Resources/ffmpeg` (a partir de `Contents/MacOS/`);
/// - Linux: também `<prefixo>/lib/prismcast/ffmpeg` (a partir de `<prefixo>/bin/`).
pub fn bundled_ffmpeg_candidates(exe_path: &Path, os: &str) -> Vec<std::path::PathBuf> {
    let Some(exe_dir) = exe_path.parent() else {
        return Vec::new();
    };
    let name = if os == "windows" {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let mut out = vec![exe_dir.join(name)];
    match os {
        "macos" => out.push(exe_dir.join("..").join("Resources").join(name)),
        "linux" => out.push(exe_dir.join("..").join("lib").join("prismcast").join(name)),
        _ => {}
    }
    out
}

/// Resolve o binário do FFmpeg: caminho customizado > binário empacotado ao lado do executável >
/// FFmpeg embutido no executável (extraído na primeira vez) > `"ffmpeg"` no PATH.
pub fn resolve_ffmpeg_bin(custom_path: Option<&str>) -> String {
    let exe = std::env::current_exe().ok();
    let resolved = resolve_ffmpeg_bin_with(custom_path, exe.as_deref(), std::env::consts::OS);
    prefer_embedded(resolved, crate::ffmpeg_embed::ensure_extracted)
}

/// Troca o fallback `"ffmpeg"` (PATH) pelo FFmpeg embutido, quando houver. Só consulta o
/// embutido quando nada melhor foi achado, para não extrair à toa.
pub fn prefer_embedded(
    resolved: String,
    embedded: impl FnOnce() -> Option<std::path::PathBuf>,
) -> String {
    if resolved != "ffmpeg" {
        return resolved;
    }
    embedded()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or(resolved)
}

/// Variante pura de [`resolve_ffmpeg_bin`] com executável e SO explícitos (para testes).
pub fn resolve_ffmpeg_bin_with(
    custom_path: Option<&str>,
    exe_path: Option<&Path>,
    os: &str,
) -> String {
    if let Some(p) = custom_path.map(str::trim).filter(|s| !s.is_empty()) {
        return p.to_string();
    }
    if let Some(exe) = exe_path {
        if let Some(found) = bundled_ffmpeg_candidates(exe, os)
            .into_iter()
            .find(|c| c.is_file())
        {
            return found.to_string_lossy().into_owned();
        }
    }
    "ffmpeg".to_string()
}

fn configure_no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Resultado do probe real de FFmpeg e encoders H.264 disponíveis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeResult {
    pub ffmpeg_found: bool,
    pub encoder: String,
}

/// Executa um comando FFmpeg com timeout estrito, sem vazar processo em caso de timeout.
pub(crate) async fn run_ffmpeg_probe(
    bin: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<bool, String> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    configure_no_window(&mut cmd);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("FFmpeg não encontrado".to_string());
        }
        Err(e) => return Err(e.to_string()),
    };

    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => Ok(status.success()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Ok(false)
        }
    }
}

/// Resultado de um teste rápido do FFmpeg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FfmpegCheck {
    Ok,
    /// Terminou com erro: linhas relevantes do stderr.
    Failed(String),
    TimedOut,
}

/// Como [`run_ffmpeg_probe`], mas guarda o motivo da falha.
pub(crate) async fn run_ffmpeg_check(bin: &str, args: &[String], timeout: Duration) -> FfmpegCheck {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true);
    configure_no_window(&mut cmd);
    let only_err = crate::child_pipes::Pipes {
        stderr: true,
        ..Default::default()
    };
    let run = async {
        let (mut child, pipes) = crate::child_pipes::spawn(&mut cmd, only_err).await?;
        let mut stderr = Vec::new();
        if let Some(mut pipe) = pipes.stderr {
            // Fim do pipe pode chegar como erro no Windows; o que já foi lido basta.
            let _ = pipe.read_to_end(&mut stderr).await;
        }
        Ok::<_, std::io::Error>((child.wait().await?, stderr))
    };
    match tokio::time::timeout(timeout, run).await {
        Err(_) => FfmpegCheck::TimedOut,
        Ok(Err(e)) => FfmpegCheck::Failed(e.to_string()),
        Ok(Ok((status, _))) if status.success() => FfmpegCheck::Ok,
        Ok(Ok((_, stderr))) => {
            let text = String::from_utf8_lossy(&stderr);
            let lines: Vec<&str> = text
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .take(3)
                .collect();
            FfmpegCheck::Failed(lines.join(" | "))
        }
    }
}

/// Testa o FFmpeg e cada encoder H.264 codificando 1 frame `nullsrc` real com os flags
/// equivalentes aos da live. Nunca cacheia `ffmpeg_found = false` para permitir instalação em runtime.
pub async fn probe_encoder(ffmpeg_path: Option<&str>) -> ProbeResult {
    let bin = resolve_ffmpeg_bin(ffmpeg_path);
    if !Path::new(&bin).exists() && bin != "ffmpeg" {
        return ProbeResult {
            ffmpeg_found: false,
            encoder: "nenhum".to_string(),
        };
    }

    match run_ffmpeg_probe(&bin, &["-hide_banner", "-version"], PROBE_TIMEOUT).await {
        Ok(true) => {}
        _ => {
            return ProbeResult {
                ffmpeg_found: false,
                encoder: "nenhum".to_string(),
            };
        }
    }

    #[cfg(target_os = "linux")]
    let candidates: &[(&str, &[&str])] = &[
        (
            "h264_nvenc",
            &[
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=320x240:r=30",
                "-frames:v",
                "1",
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p5",
                "-tune",
                "ll",
                "-rc",
                "cbr",
                "-f",
                "null",
                "-",
            ],
        ),
        (
            "h264_qsv",
            &[
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=320x240:r=30",
                "-frames:v",
                "1",
                "-c:v",
                "h264_qsv",
                "-preset",
                "veryfast",
                "-f",
                "null",
                "-",
            ],
        ),
        (
            "h264_vaapi",
            &[
                "-hide_banner",
                "-loglevel",
                "error",
                "-vaapi_device",
                "/dev/dri/renderD128",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=320x240:r=30",
                "-vf",
                "format=nv12,hwupload",
                "-frames:v",
                "1",
                "-c:v",
                "h264_vaapi",
                "-f",
                "null",
                "-",
            ],
        ),
    ];

    #[cfg(not(target_os = "linux"))]
    let candidates: &[(&str, &[&str])] = &[
        (
            "h264_nvenc",
            &[
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=320x240:r=30",
                "-frames:v",
                "1",
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p5",
                "-tune",
                "ll",
                "-rc",
                "cbr",
                "-f",
                "null",
                "-",
            ],
        ),
        (
            "h264_amf",
            &[
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=320x240:r=30",
                "-frames:v",
                "1",
                "-c:v",
                "h264_amf",
                "-quality",
                "balanced",
                "-rc",
                "cbr",
                "-f",
                "null",
                "-",
            ],
        ),
        (
            "h264_qsv",
            &[
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=320x240:r=30",
                "-frames:v",
                "1",
                "-c:v",
                "h264_qsv",
                "-preset",
                "veryfast",
                "-f",
                "null",
                "-",
            ],
        ),
    ];

    // Hardware em paralelo e com prazo maior: a primeira inicialização do driver (QSV/AMF/NVENC)
    // pode passar de 2 s com o compositor GPU ocupado, e um prazo curto derrubava para software.
    let mut set = tokio::task::JoinSet::new();
    for (idx, (enc, args)) in candidates.iter().enumerate() {
        let bin = bin.clone();
        let enc: &'static str = enc;
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        set.spawn(async move {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let ok = matches!(
                run_ffmpeg_probe(&bin, &refs, HW_PROBE_TIMEOUT).await,
                Ok(true)
            );
            (idx, enc, ok)
        });
    }
    let mut hw_hits: Vec<(usize, &'static str)> = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok((idx, enc, true)) = res {
            hw_hits.push((idx, enc));
        }
    }
    hw_hits.sort_by_key(|(idx, _)| *idx);
    if let Some((_, enc)) = hw_hits.first() {
        log_probe(&bin, enc);
        return ProbeResult {
            ffmpeg_found: true,
            encoder: (*enc).to_string(),
        };
    }

    // Sem GPU: testa o software de verdade. O FFmpeg LGPL empacotado não traz libx264
    // (GPL), só libopenh264; assumir libx264 fazia a gravação falhar com "Unknown encoder".
    for enc in SOFTWARE_H264_FALLBACKS {
        let args = [
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=320x240:r=30",
            "-frames:v",
            "1",
            "-c:v",
            enc,
            "-f",
            "null",
            "-",
        ];
        if matches!(
            run_ffmpeg_probe(&bin, &args, HW_PROBE_TIMEOUT).await,
            Ok(true)
        ) {
            log_probe(&bin, enc);
            return ProbeResult {
                ffmpeg_found: true,
                encoder: enc.to_string(),
            };
        }
    }

    log_probe(&bin, "nenhum");
    ProbeResult {
        ffmpeg_found: true,
        encoder: "nenhum".to_string(),
    }
}

/// Encoders H.264 de software, em ordem de preferência, testados quando não há GPU.
pub(crate) const SOFTWARE_H264_FALLBACKS: &[&str] = &["libx264", "libopenh264"];

fn log_probe(bin: &str, encoder: &str) {
    crate::startup_log::log_line(
        "ffmpeg",
        &format!("Probe de encoder: ffmpeg='{bin}' encoder H.264 escolhido='{encoder}'"),
    );
}

/// Separa os sinais de um intervalo do ABR no caminho Zero-Disconnect (o app escreve no socket).
///
/// Só sinais de **rede** (fila de tags FLV esperando o socket e latência de escrita) entram na
/// amostra do controlador: baixar o bitrate resolve congestionamento de upload. Fila de entrada
/// do encoder cheia e quadros descartados por ele indicam **encoder lento** (CPU/GPU): reduzir o
/// bitrate não alivia isso e só piorava a imagem, até o mínimo, mesmo em rede local.
/// A vazão observada também só conta quando o socket está atrasado: com a fila vazia e a escrita
/// rápida, a rede leva tudo o que o encoder produz, e vazão baixa é o encoder gerando pouco (tela
/// parada). Antes isso contava como déficit de rede, baixava até o mínimo e nunca subia de novo.
/// Devolve a amostra e se o encoder está sobrecarregado.
pub(crate) fn split_congestion(
    encoder_queue_occupancy: f32,
    socket_queue_occupancy: f32,
    write_latency_ms: f32,
    encoder_dropped_frames: u64,
    observed_bitrate_kbps: u32,
) -> (CongestionSample, bool) {
    let overloaded = encoder_queue_occupancy > 0.65 || encoder_dropped_frames > 0;
    let socket_backlogged = socket_queue_occupancy > 0.35 || write_latency_ms > 60.0;
    (
        CongestionSample {
            queue_occupancy: socket_queue_occupancy,
            write_latency_ms,
            dropped_frames_delta: 0,
            observed_bitrate_kbps: if socket_backlogged {
                observed_bitrate_kbps
            } else {
                0
            },
        },
        overloaded,
    )
}

/// Saída de vídeo de um grupo de destinos. `video` descreve o canvas horizontal (16:9); o
/// vertical (9:16) usa o próprio canvas como base e a mesma escala da saída horizontal, com as
/// dimensões trocadas. Antes os dois grupos recebiam a saída 16:9 e o 9:16 saía achatado em
/// 1920x1080.
pub fn video_for_orientation(
    video: &VideoSettings,
    orientation: CanvasOrientation,
    canvas: (u32, u32),
) -> VideoSettings {
    if orientation == CanvasOrientation::Horizontal {
        return video.clone();
    }
    let base_h = video.base_height.max(1) as f64;
    let scale = (video.output_height.max(1) as f64 / base_h).clamp(0.05, 4.0);
    let even = |v: f64| ((v.round() as u32).max(2)) & !1;
    VideoSettings {
        base_width: canvas.0,
        base_height: canvas.1,
        output_width: even(canvas.0 as f64 * scale),
        output_height: even(canvas.1 as f64 * scale),
        ..video.clone()
    }
}

/// Escapa caracteres especiais da sintaxe de muxer `tee` do FFmpeg (`\`, `'`, `:`, `[`, `]`, `|`).
fn escape_tee_target(url: &str) -> String {
    let mut out = String::with_capacity(url.len() + 8);
    for ch in url.chars() {
        if matches!(ch, '\\' | '\'' | ':' | '[' | ']' | '|') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Anexa os argumentos de vídeo + áudio do encoder final (ver [`av_encoder_args`]).
/// `encoder` é o H.264 detectado pelo probe; `settings` escolhe o encoder final e os ajustes.
fn append_video_and_audio_encoder_args(
    args: &mut Vec<String>,
    encoder: &str,
    settings: &EncoderSettings,
    fps_clamped: u32,
    kbps: u32,
    audio: AudioTarget<'_>,
) {
    args.extend(av_encoder_args(settings, encoder, fps_clamped, kbps, audio));
}

/// Como [`append_video_and_audio_encoder_args`], mas com a saída completa de `VideoSettings`
/// (FPS fracionário, escala, cor). Usado pelo modo nativo.
fn append_native_video_and_audio_encoder_args(
    args: &mut Vec<String>,
    encoder: &str,
    settings: &EncoderSettings,
    video: &VideoSettings,
    kbps: u32,
    audio: AudioTarget<'_>,
) {
    args.extend(av_encoder_args_video(settings, encoder, video, kbps, audio));
}

/// Codec do áudio conforme o destino: WHIP exige Opus; RTMP/FLV e SRT seguem com AAC.
fn stream_audio_codec(tail: &OutputTail<'_>) -> AudioCodec {
    match tail {
        OutputTail::Protocol(out) if out.protocol == OutputProtocol::Whip => AudioCodec::Opus,
        _ => AudioCodec::Aac,
    }
}

/// Destino de áudio de transmissão: sempre estéreo no máximo (ver [`AudioSink::Stream`]).
fn stream_audio_target<'a>(
    output: &'a AudioOutputSettings,
    tail: &OutputTail<'_>,
) -> AudioTarget<'a> {
    AudioTarget {
        output,
        codec: stream_audio_codec(tail),
        sink: AudioSink::Stream,
        prefilter: None,
    }
}

/// Destino de saída que não é RTMP (SRT, RIST, WHIP ou HLS). Cada um tem o próprio processo FFmpeg,
/// porque não cabe no muxer `tee`/FLV compartilhado pelos destinos RTMP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolOutput {
    pub protocol: OutputProtocol,
    pub url: String,
    /// Token de autorização: WHIP (`-authorization`) ou HLS HTTPS (`Authorization: Bearer`).
    pub token: Option<String>,
}

/// Como a saída do FFmpeg é entregue: ao `tee`/FLV dos destinos RTMP ou a um destino próprio (não RTMP).
#[derive(Debug, Clone, Copy)]
enum OutputTail<'a> {
    Rtmp {
        flv_stdout: bool,
        endpoints: &'a [String],
    },
    Protocol(&'a ProtocolOutput),
}

fn append_rtmp_or_flv_output_args(args: &mut Vec<String>, flv_stdout: bool, endpoints: &[String]) {
    if flv_stdout {
        args.extend([
            "-flush_packets".to_string(),
            "1".to_string(),
            "-flvflags".to_string(),
            "no_duration_filesize".to_string(),
            "-f".to_string(),
            "flv".to_string(),
            "pipe:1".to_string(),
        ]);
    } else if endpoints.len() <= 1 {
        args.extend([
            "-f".to_string(),
            "flv".to_string(),
            endpoints.first().cloned().unwrap_or_default(),
        ]);
    } else {
        // Muxer `tee` exige flags de stream global antes do muxer.
        args.extend(["-flags".to_string(), "+global_header".to_string()]);
        let tee_spec = endpoints
            .iter()
            .map(|ep| format!("[f=flv:onfail=ignore]{}", escape_tee_target(ep)))
            .collect::<Vec<_>>()
            .join("|");
        args.extend(["-f".to_string(), "tee".to_string(), tee_spec]);
    }
}

/// Criptografia do RIST a partir do `secret` na URL: AES-256 para chaves longas, AES-128 nas demais.
/// `None` quando o destino não tem chave (RIST aberto, sem criptografia).
fn rist_encryption_bits(url: &str) -> Option<u32> {
    let parsed = Url::parse(url).ok()?;
    let (_, secret) = parsed.query_pairs().find(|(k, _)| k == "secret")?;
    Some(if secret.len() > RIST_LONG_SECRET {
        256
    } else {
        128
    })
}

/// Argumentos do muxer HLS. Em `hls+https` o token vai como `Authorization: Bearer` e a
/// gravação é feita por HTTP PUT; em `hls+file` a saída é a própria pasta.
fn append_hls_output_args(args: &mut Vec<String>, out: &ProtocolOutput) {
    if out.protocol == OutputProtocol::HlsHttps {
        if let Some(token) = &out.token {
            args.extend([
                "-headers".to_string(),
                format!("Authorization: Bearer {token}\r\n"),
            ]);
        }
        args.extend([
            "-method".to_string(),
            "PUT".to_string(),
            "-http_persistent".to_string(),
            "1".to_string(),
        ]);
    }
    args.extend([
        "-f".to_string(),
        "hls".to_string(),
        "-hls_time".to_string(),
        "2".to_string(),
        "-hls_list_size".to_string(),
        "6".to_string(),
        "-hls_flags".to_string(),
        "delete_segments+independent_segments+program_date_time".to_string(),
        "-hls_segment_type".to_string(),
        "mpegts".to_string(),
        "-hls_segment_filename".to_string(),
        format!("{}seg_%05d.ts", out.url),
        format!("{}index.m3u8", out.url),
    ]);
}

/// Anexa a saída final. SRT e RIST usam MPEG-TS (RIST com `-encryption` quando há chave);
/// WHIP passa o token por `-authorization` (o áudio já sai em Opus, ver [`stream_audio_codec`]);
/// HLS usa o muxer `hls` (ver [`append_hls_output_args`]).
fn append_output_tail(args: &mut Vec<String>, tail: OutputTail<'_>) {
    match tail {
        OutputTail::Rtmp {
            flv_stdout,
            endpoints,
        } => append_rtmp_or_flv_output_args(args, flv_stdout, endpoints),
        OutputTail::Protocol(out) => match out.protocol {
            OutputProtocol::Rtmp | OutputProtocol::Srt => {
                args.extend(["-f".to_string(), "mpegts".to_string(), out.url.clone()]);
            }
            OutputProtocol::Rist => {
                if let Some(bits) = rist_encryption_bits(&out.url) {
                    args.extend(["-encryption".to_string(), bits.to_string()]);
                }
                args.extend(["-f".to_string(), "mpegts".to_string(), out.url.clone()]);
            }
            OutputProtocol::Whip => {
                if let Some(token) = &out.token {
                    args.extend(["-authorization".to_string(), token.clone()]);
                }
                args.extend(["-f".to_string(), "whip".to_string(), out.url.clone()]);
            }
            OutputProtocol::HlsFile | OutputProtocol::HlsHttps => {
                append_hls_output_args(args, out);
            }
        },
    }
}

/// Cabeçalho e entrada WebM (`pipe:0`) comuns aos modos de chunks. Termina antes da saída.
fn build_webm_input_args(
    encoder: &str,
    settings: &EncoderSettings,
    fps: u32,
    bitrate_kbps: u32,
    tail: OutputTail<'_>,
    audio_output: &AudioOutputSettings,
) -> Vec<String> {
    let kbps = bitrate_kbps.clamp(500, 25_000);
    let fps_clamped = fps.clamp(15, 60);

    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "warning".to_string(),
        "-progress".to_string(),
        "pipe:2".to_string(),
        "-probesize".to_string(),
        "2M".to_string(),
        "-analyzeduration".to_string(),
        "1000000".to_string(),
        "-fflags".to_string(),
        "+genpts".to_string(),
    ];

    if needs_vaapi_device(settings, encoder) {
        args.extend([
            "-vaapi_device".to_string(),
            "/dev/dri/renderD128".to_string(),
        ]);
    }

    args.extend([
        "-i".to_string(),
        "pipe:0".to_string(),
        "-map".to_string(),
        "0:v:0".to_string(),
        "-map".to_string(),
        "0:a:0?".to_string(),
    ]);

    let audio = stream_audio_target(audio_output, &tail);
    append_video_and_audio_encoder_args(&mut args, encoder, settings, fps_clamped, kbps, audio);
    append_output_tail(&mut args, tail);
    args
}

/// Monta os argumentos FFmpeg para um grupo de destinos com mesma orientação e mesmo bitrate.
/// Quando há 2+ destinos no mesmo grupo, usa o muxer `tee` para evitar codificação H.264/AAC duplicada.
pub fn build_ffmpeg_args(
    encoder: &str,
    settings: &EncoderSettings,
    endpoints: &[String],
    fps: u32,
    bitrate_kbps: u32,
    audio_output: &AudioOutputSettings,
) -> Vec<String> {
    build_webm_input_args(
        encoder,
        settings,
        fps,
        bitrate_kbps,
        OutputTail::Rtmp {
            flv_stdout: false,
            endpoints,
        },
        audio_output,
    )
}

/// Monta argumentos FFmpeg para um destino SRT ou WHIP (uma saída por processo).
pub fn build_ffmpeg_protocol_args(
    encoder: &str,
    settings: &EncoderSettings,
    fps: u32,
    bitrate_kbps: u32,
    output: &ProtocolOutput,
    audio_output: &AudioOutputSettings,
) -> Vec<String> {
    build_webm_input_args(
        encoder,
        settings,
        fps,
        bitrate_kbps,
        OutputTail::Protocol(output),
        audio_output,
    )
}

/// Monta argumentos FFmpeg para o modo **Zero-Disconnect ABR**:
/// recebe WebM/Matroska via `pipe:0` e emite tags FLV contínuos em `pipe:1` (`-f flv pipe:1`)
/// para publicação pela sessão RTMP/RTMPS persistente em Rust.
pub fn build_ffmpeg_flv_pipe_args(
    encoder: &str,
    settings: &EncoderSettings,
    fps: u32,
    bitrate_kbps: u32,
    audio_output: &AudioOutputSettings,
) -> Vec<String> {
    build_webm_input_args(
        encoder,
        settings,
        fps,
        bitrate_kbps,
        OutputTail::Rtmp {
            flv_stdout: true,
            endpoints: &[],
        },
        audio_output,
    )
}

/// Entrada de vídeo BGRA cru + áudio (PCM ou `anullsrc`). Termina antes da saída.
#[allow(clippy::too_many_arguments)]
fn build_native_input_args(
    encoder: &str,
    settings: &EncoderSettings,
    width: u32,
    height: u32,
    video: &VideoSettings,
    bitrate_kbps: u32,
    audio_input: Option<&str>,
    tail: OutputTail<'_>,
    audio_output: &AudioOutputSettings,
) -> Vec<String> {
    let w = width.clamp(160, 7680) & !1;
    let h = height.clamp(160, 4320) & !1;
    let kbps = bitrate_kbps.clamp(500, 25_000);

    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "warning".to_string(),
        "-progress".to_string(),
        "pipe:2".to_string(),
        "-fflags".to_string(),
        "+genpts".to_string(),
    ];

    if needs_vaapi_device(settings, encoder) {
        args.extend([
            "-vaapi_device".to_string(),
            "/dev/dri/renderD128".to_string(),
        ]);
    }

    // Entrada 0: vídeo BGRA cru vindo do compositor Rust em pipe:0 (no tamanho do canvas base).
    // Carimbo de relógio de parede, como na gravação: o compositor entrega os quadros no ritmo
    // que consegue. Sem isso cada quadro valia 1/fps, e num PC que compõe a 17 fps com a saída
    // em 60 a transmissão andava a ~0,3x do tempo real (2 min viravam 33 s), travando no player.
    args.extend([
        "-thread_queue_size".to_string(),
        VIDEO_INPUT_QUEUE.to_string(),
        "-use_wallclock_as_timestamps".to_string(),
        "1".to_string(),
        "-f".to_string(),
        "rawvideo".to_string(),
        "-pix_fmt".to_string(),
        "bgra".to_string(),
        "-video_size".to_string(),
        format!("{w}x{h}"),
        "-framerate".to_string(),
        crate::encoder::fps_string(video.fps_num, video.fps_den),
        "-i".to_string(),
        "pipe:0".to_string(),
    ]);

    // Entrada 1: áudio PCM f32le 48kHz estéreo (ou anullsrc se não houver fonte PCM externa)
    let pcm_input = audio_input.map(str::trim).filter(|s| !s.is_empty());
    if let Some(src) = pcm_input {
        args.extend([
            "-thread_queue_size".to_string(),
            AUDIO_INPUT_QUEUE.to_string(),
            "-use_wallclock_as_timestamps".to_string(),
            "1".to_string(),
            "-f".to_string(),
            "f32le".to_string(),
            "-ar".to_string(),
            "48000".to_string(),
            "-ac".to_string(),
            "2".to_string(),
            "-i".to_string(),
            src.to_string(),
        ]);
    } else {
        args.extend([
            "-f".to_string(),
            "lavfi".to_string(),
            "-i".to_string(),
            "anullsrc=channel_layout=stereo:sample_rate=48000".to_string(),
        ]);
    }

    args.extend([
        "-map".to_string(),
        "0:v:0".to_string(),
        "-map".to_string(),
        "1:a:0".to_string(),
    ]);

    // Saída CFR: quando o compositor não acompanha o fps, os quadros que faltam viram duplicatas
    // e a linha do tempo segue o relógio.
    args.extend(["-fps_mode".to_string(), "cfr".to_string()]);

    let mut audio = stream_audio_target(audio_output, &tail);
    if pcm_input.is_some() {
        // Mesma reamostragem da gravação: acompanha o vídeo e começa em zero.
        audio.prefilter = Some(crate::native_recorder::AUDIO_RESAMPLE_FILTER);
    }
    append_native_video_and_audio_encoder_args(&mut args, encoder, settings, video, kbps, audio);
    append_output_tail(&mut args, tail);
    args
}

/// Monta argumentos FFmpeg para o modo **Nativo (Raw BGRA + PCM f32le 48kHz estéreo)**:
/// alimenta frames crus do compositor GPU/CPU diretamente em `pipe:0` e áudio PCM via socket
/// loopback/pipe (`audio_input`), dispensando completamente `MediaRecorder` do WebView.
#[allow(clippy::too_many_arguments)]
pub fn build_ffmpeg_native_args(
    encoder: &str,
    settings: &EncoderSettings,
    width: u32,
    height: u32,
    video: &VideoSettings,
    bitrate_kbps: u32,
    audio_input: Option<&str>,
    flv_stdout: bool,
    endpoints: &[String],
    audio_output: &AudioOutputSettings,
) -> Vec<String> {
    build_native_input_args(
        encoder,
        settings,
        width,
        height,
        video,
        bitrate_kbps,
        audio_input,
        OutputTail::Rtmp {
            flv_stdout,
            endpoints,
        },
        audio_output,
    )
}

/// Métricas extraídas das linhas `-progress pipe:2` do FFmpeg.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FfmpegProgress {
    pub fps: f32,
    pub bitrate_kbps: u32,
    pub dropped_frames: u64,
    pub total_size_bytes: u64,
}

/// Faz o parsing incremental de uma linha vinda do `-progress pipe:2` (ou `stderr`).
/// Retorna `true` se a linha pertencia ao bloco `-progress` (não devendo poluir o log de erros).
pub fn parse_progress_line(line: &str, prog: &mut FfmpegProgress) -> bool {
    let trimmed = line.trim();
    let Some((key, val)) = trimmed.split_once('=') else {
        return false;
    };
    let k = key.trim();
    let v = val.trim();

    match k {
        "frame" | "dup_frames" | "out_time_us" | "out_time_ms" | "out_time" | "speed"
        | "elapsed" => true,
        // `stream_0_0_q=28.0`: qualidade por fluxo.
        _ if k.starts_with("stream_") && k.ends_with("_q") => true,
        "fps" => {
            if let Ok(parsed) = v.parse::<f32>() {
                prog.fps = parsed.max(0.0);
            }
            true
        }
        "bitrate" => {
            if let Some(num) = v.strip_suffix("kbits/s") {
                if let Ok(kbps) = num.trim().parse::<f32>() {
                    prog.bitrate_kbps = kbps.max(0.0).round() as u32;
                }
            }
            true
        }
        "drop_frames" => {
            if let Ok(d) = v.parse::<u64>() {
                prog.dropped_frames = d;
            }
            true
        }
        "total_size" => {
            if let Ok(sz) = v.parse::<u64>() {
                prog.total_size_bytes = sz;
            }
            true
        }
        "progress" => true,
        _ => false,
    }
}

fn explain_ffmpeg_error(log: &VecDeque<String>, names: &str, rtmp_urls: &[String]) -> String {
    let text: String = log.iter().cloned().collect::<Vec<_>>().join("\n");
    let lower = text.to_ascii_lowercase();
    // Antes dos erros de rede: um encoder que não abre também gera "broken pipe" na sequência.
    if lower.contains("error while opening encoder")
        || lower.contains("could not open encoder")
        || lower.contains("unknown encoder")
        || lower.contains("no capable devices found")
        || lower.contains("openencodesessionex failed")
    {
        let cause = log
            .iter()
            .map(|l| l.trim())
            .find(|l| !l.is_empty())
            // Tira o prefixo `[h264_nvenc @ 0x55…]`.
            .and_then(|l| l.rsplit("] ").next())
            .unwrap_or_default();
        return format!(
            "O encoder de vídeo não abriu. Em Saída, escolha o encoder Automático. Detalhe: {cause}"
        );
    }
    if lower.contains("input/output error")
        || lower.contains("connection reset")
        || lower.contains("broken pipe")
        || lower.contains("end of file")
        || lower.contains("-10053")
        || lower.contains("-10054")
        || lower.contains("error closing file")
        || lower.contains("av_interleaved_write_frame")
    {
        return format!(
            "{names} fechou a conexão. Quase sempre é chave errada ou expirada: cole a chave de novo."
        );
    }
    if lower.contains("connection refused")
        || lower.contains("connection timed out")
        || lower.contains("no route")
        || lower.contains("failed to resolve")
        || lower.contains("getaddrinfo")
    {
        return format!(
            "Não deu para alcançar o servidor de {names}. Confira a internet e o endereço do servidor."
        );
    }
    if lower.contains("protocol not found") && rtmp_urls.iter().any(|u| u.starts_with("srt://")) {
        return "Este FFmpeg não tem suporte a SRT (libsrt). Instale uma versão \"full\" do FFmpeg."
            .to_string();
    }
    if lower.contains("protocol not found") && rtmp_urls.iter().any(|u| u.starts_with("rist://")) {
        return "Este FFmpeg não tem suporte a RIST (librist). Instale uma versão \"full\" do FFmpeg."
            .to_string();
    }
    if (lower.contains("protocol not found") || lower.contains("rtmps"))
        && rtmp_urls.iter().any(|u| u.starts_with("rtmps://"))
    {
        return "Este FFmpeg não tem suporte a RTMPS. Instale uma versão \"full\" (ex.: gyan.dev)."
            .to_string();
    }
    log.iter()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map(|l| format!("FFmpeg: {}", l.trim()))
        .unwrap_or_else(|| format!("A transmissão para {names} parou."))
}

/// Política de reconexão de um grupo, derivada de [`NetworkSettings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconnectPolicy {
    pub enabled: bool,
    /// Espera entre uma tentativa e a próxima.
    pub delay: Duration,
    /// Máximo de tentativas após a queda (0 = sem limite).
    pub max_retries: u32,
}

impl ReconnectPolicy {
    pub fn from_settings(net: &NetworkSettings) -> Self {
        Self {
            enabled: net.reconnect_enabled,
            delay: Duration::from_secs(u64::from(net.reconnect_delay_sec.max(1))),
            max_retries: net.reconnect_max_retries,
        }
    }
}

/// Decisão após uma falha do grupo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectDecision {
    /// Tenta de novo depois de `delay`; `attempt` é o número da tentativa (1-based).
    Retry { attempt: u32, delay: Duration },
    /// Desiste: a transmissão do grupo vira erro. `attempts` são as tentativas de reconexão feitas.
    GiveUp { attempts: u32 },
}

/// Máquina de decisão pura. `failures` é o número de falhas seguidas desde a última vez em que o
/// grupo esteve no ar (contando a falha atual). Cada falha gera uma tentativa de reconexão
/// até `max_retries`; a seguinte desiste. Com reconexão desligada, a primeira falha já desiste.
pub fn reconnect_decision(policy: &ReconnectPolicy, failures: u32) -> ReconnectDecision {
    if !policy.enabled {
        return ReconnectDecision::GiveUp { attempts: 0 };
    }
    if policy.max_retries > 0 && failures > policy.max_retries {
        return ReconnectDecision::GiveUp {
            attempts: policy.max_retries,
        };
    }
    ReconnectDecision::Retry {
        attempt: failures,
        delay: policy.delay,
    }
}

/// Texto de estado para "reconectando" (exibido na UI).
pub fn reconnect_label(attempt: u32, max_retries: u32) -> String {
    if max_retries == 0 {
        format!("Reconectando (tentativa {attempt}, sem limite)…")
    } else {
        format!("Reconectando (tentativa {attempt} de {max_retries})…")
    }
}

/// Fila de atraso da transmissão: segura itens por `delay` e os libera na mesma ordem em que
/// chegaram. Recebe o relógio como parâmetro, então é testável sem esperar tempo real.
///
/// Limite de memória: quando os bytes em espera passam de `cap_bytes`, as entradas mais antigas
/// saem antes da hora (o atraso encurta, a ordem é preservada) e um aviso é registrado uma vez.
#[derive(Debug)]
pub struct DelayQueue<T> {
    delay: Duration,
    cap_bytes: usize,
    items: VecDeque<(Instant, usize, T)>,
    bytes: usize,
    cap_warned: bool,
}

impl<T> DelayQueue<T> {
    pub fn new(delay: Duration, cap_bytes: usize) -> Self {
        Self {
            delay,
            cap_bytes,
            items: VecDeque::new(),
            bytes: 0,
            cap_warned: false,
        }
    }

    pub fn delay(&self) -> Duration {
        self.delay
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn buffered_bytes(&self) -> usize {
        self.bytes
    }

    /// Enfileira `item` (de `size` bytes) recebido em `now`. Devolve os itens que estouraram o
    /// limite de memória e precisam sair antes da hora, na ordem em que devem ser enviados.
    pub fn push(&mut self, now: Instant, item: T, size: usize) -> Vec<T> {
        self.items.push_back((now, size, item));
        self.bytes = self.bytes.saturating_add(size);
        let mut early = Vec::new();
        while self.bytes > self.cap_bytes && self.items.len() > 1 {
            if let Some((_, sz, it)) = self.items.pop_front() {
                self.bytes = self.bytes.saturating_sub(sz);
                early.push(it);
            }
        }
        if !early.is_empty() && !self.cap_warned {
            self.cap_warned = true;
            log::warn!(
                "[multistream] atraso da transmissão passou de {} MiB em memória; liberando tags antes do tempo configurado",
                self.cap_bytes / (1024 * 1024)
            );
        }
        early
    }

    /// Tira o item mais antigo se ele já venceu o atraso em `now`.
    pub fn pop_ready(&mut self, now: Instant) -> Option<T> {
        match self.items.front() {
            Some((t, _, _)) if *t + self.delay <= now => {}
            _ => return None,
        }
        let (_, sz, it) = self.items.pop_front()?;
        self.bytes = self.bytes.saturating_sub(sz);
        Some(it)
    }

    /// Instante em que o item mais antigo fica pronto para sair.
    pub fn next_release(&self) -> Option<Instant> {
        self.items.front().map(|(t, _, _)| *t + self.delay)
    }

    /// Esvazia a fila inteira, na ordem de chegada (usado ao trocar de encoder).
    pub fn drain_all(&mut self) -> Vec<T> {
        self.bytes = 0;
        self.items.drain(..).map(|(_, _, it)| it).collect()
    }
}

/// Espera até `at` (ou para sempre, se não há item pendente). Usado como braço de `select!`.
async fn sleep_until_opt(at: Option<Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(tokio::time::Instant::from_std(t)).await,
        None => std::future::pending().await,
    }
}

/// Modo de alimentação de mídia do pipeline `MultistreamEngine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MultistreamInputMode {
    /// Fluxo WebM/Matroska muxado pelo MediaRecorder (compatibilidade padrão).
    #[default]
    WebmChunks,
    /// Frames BGRA crus do compositor Rust + PCM f32le 48kHz estéreo do AudioRuntime nativo.
    NativeRaw,
}

/// Estado interno compartilhado entre a task supervisora do pipeline e `MultistreamEngine`.
#[derive(Debug, Clone)]
struct GroupRuntimeState {
    dest_ids: Vec<String>,
    orientation: CanvasOrientation,
    state: String, // "connecting" | "live" | "reconnecting" | "error" | "idle"
    started_at: Option<Instant>,
    bytes_sent: u64,
    dropped_input_chunks: u64,
    progress: FfmpegProgress,
    abr: AbrDestinationTelemetry,
    error: Option<String>,
    /// Tentativa de reconexão em curso (0 = conectado ou sem reconexão pendente).
    reconnect_attempt: u32,
    /// Máximo de tentativas configurado (0 = sem limite).
    reconnect_max: u32,
    /// Destinos fora do ar enquanto o resto do grupo transmite.
    down: HashMap<String, DownDestination>,
}

/// Destino que caiu (ou não conectou) enquanto outros do mesmo grupo seguem no ar.
#[derive(Debug, Clone)]
struct DownDestination {
    error: String,
    /// Tentativa de volta em curso (0 = desistiu).
    attempt: u32,
}

#[derive(Debug, Clone)]
struct ResolvedTarget {
    id: String,
    name: String,
    provider: crate::protocol::StreamProvider,
    orientation: CanvasOrientation,
    bitrate_kbps: u32,
    protocol: OutputProtocol,
    endpoint: String,
    token: Option<String>,
    secret: String,
}

/// Opções de um grupo que não mudam durante a transmissão, fixadas no início.
#[derive(Debug, Clone)]
struct GroupOptions {
    reconnect: ReconnectPolicy,
    /// Atraso proposital aplicado só no caminho de publicação Zero-Disconnect (RTMP persistente).
    stream_delay: Duration,
    /// Saída própria (SRT/WHIP). `None` para grupos RTMP, que usam `tee`/FLV.
    protocol_output: Option<ProtocolOutput>,
}

struct PipelineGroup {
    orientation: CanvasOrientation,
    input_mode: MultistreamInputMode,
    canvas_size: (u32, u32),
    tx: mpsc::Sender<Bytes>,
    audio_tx: Option<mpsc::Sender<Bytes>>,
    abr_settings_tx: watch::Sender<DynamicBitrateSettings>,
    stop_tx: watch::Sender<bool>,
    task: JoinHandle<()>,
    runtime: Arc<Mutex<GroupRuntimeState>>,
}

/// Destino de quadros e áudio de um grupo ativo. Guarda só referências fracas: quem mantém o
/// pipeline vivo é o [`PipelineGroup`].
struct StreamSink {
    orientation: CanvasOrientation,
    canvas_size: (u32, u32),
    video: mpsc::WeakSender<Bytes>,
    audio: Option<mpsc::WeakSender<Bytes>>,
    runtime: Arc<Mutex<GroupRuntimeState>>,
}

/// Entrada de quadros e áudio da transmissão nativa, para as threads de tempo real.
///
/// O motor fica atrás de um mutex assíncrono, segurado por segundos quando a transmissão inicia
/// ou para e por instantes a cada consulta de status. O compositor e o mixer usavam `try_lock` e
/// perdiam o quadro ou os 10 ms de áudio quando ele estava ocupado. Por aqui não disputam esse lock.
#[derive(Clone, Default)]
pub struct StreamTap(Arc<Mutex<Vec<StreamSink>>>);

impl StreamTap {
    fn sinks(&self) -> std::sync::MutexGuard<'_, Vec<StreamSink>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add(&self, group: &PipelineGroup) {
        if group.input_mode != MultistreamInputMode::NativeRaw {
            return;
        }
        self.sinks().push(StreamSink {
            orientation: group.orientation,
            canvas_size: group.canvas_size,
            video: group.tx.downgrade(),
            audio: group.audio_tx.as_ref().map(mpsc::Sender::downgrade),
            runtime: group.runtime.clone(),
        });
    }

    fn clear(&self) {
        self.sinks().clear();
    }

    /// `(horizontal, vertical)`: quais canvas têm grupo no ar esperando quadros.
    pub fn wants_frames(&self) -> (bool, bool) {
        let mut wants = (false, false);
        for sink in self.sinks().iter() {
            // Grupo que desistiu (erro definitivo) fecha o canal.
            if sink.video.upgrade().is_none_or(|tx| tx.is_closed()) {
                continue;
            }
            match sink.orientation {
                CanvasOrientation::Horizontal => wants.0 = true,
                CanvasOrientation::Vertical => wants.1 = true,
            }
        }
        wants
    }

    /// Enfileira um quadro BGRA cru do canvas `orientation` em todos os grupos dele. Nunca
    /// bloqueia: com a fila cheia, descarta e conta.
    pub fn push_frame(&self, orientation: CanvasOrientation, bgra: &Bytes) {
        if bgra.is_empty() {
            return;
        }
        for sink in self.sinks().iter() {
            if sink.orientation != orientation {
                continue;
            }
            let (w, h) = sink.canvas_size;
            let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
            if expected > 0 && bgra.len() != expected {
                log::warn!(
                    "[multistream] frame nativo BGRA ignorado ({orientation:?}): recebido {} bytes, esperado {expected} ({w}x{h})",
                    bgra.len(),
                );
                continue;
            }
            let Some(tx) = sink.video.upgrade() else {
                continue;
            };
            if let Err(mpsc::error::TrySendError::Full(_)) = tx.try_send(bgra.clone()) {
                if let Ok(mut rt) = sink.runtime.lock() {
                    rt.dropped_input_chunks = rt.dropped_input_chunks.saturating_add(1);
                }
            }
        }
    }

    /// Enfileira PCM `f32le` 48 kHz estéreo (ver [`pcm_to_bytes`]) em todos os grupos nativos.
    pub fn push_audio(&self, pcm: &Bytes) {
        if pcm.is_empty() {
            return;
        }
        for sink in self.sinks().iter() {
            if let Some(tx) = sink.audio.as_ref().and_then(mpsc::WeakSender::upgrade) {
                let _ = tx.try_send(pcm.clone());
            }
        }
    }
}

/// Motor de Multistreaming + Dual Output (16:9 + 9:16) em Rust.
///
/// Características:
/// - Agrupa destinos da mesma orientação + bitrate usando muxer `tee` ou sessão RTMP persistente.
/// - Bitrate Dinâmico (ABR AIMD) com hot-swap do encoder local e Zero-Disconnect via `PersistentRtmpSession`.
/// - Suporte a alimentação nativa (Raw BGRA + PCM f32le 48kHz estéreo) além de chunks WebM.
/// - Backpressure real via canais limitados sem travar `Mutex` durante I/O.
/// - Reconexão automática com backoff exponencial por grupo em quedas transitórias.
/// - Leitura de `-progress pipe:2` e `stderr` em ring buffer com redação de `streamKey`.
/// - `impl Drop` garantindo encerramento limpo de processos filhos sem órfãos.
pub struct MultistreamEngine {
    encoder: String,
    encoder_settings: EncoderSettings,
    /// Taxa e layout do áudio de saída (transmissão fica em estéreo no máximo).
    audio_output: AudioOutputSettings,
    /// Cache do teste de encoders disponíveis (só guardado quando o probe achou algum).
    available_encoders: Option<Vec<String>>,
    ffmpeg_found: bool,
    ffmpeg_path: Option<String>,
    dynamic_bitrate: DynamicBitrateSettings,
    input_mode: MultistreamInputMode,
    horizontal_size: (u32, u32),
    vertical_size: (u32, u32),
    active: bool,
    groups: Vec<PipelineGroup>,
    tap: StreamTap,
    targets: Vec<ResolvedTarget>,
    failed: HashMap<String, String>,
    init_segments: [Option<Vec<u8>>; 2],
    /// Aviso do último início, quando o encoder pedido não abriu e outro foi usado.
    encoder_notice: Option<String>,
    /// Rede (reconexão e atraso). Valem a partir da próxima transmissão iniciada.
    network: NetworkSettings,
}

impl MultistreamEngine {
    pub fn new() -> Self {
        Self {
            // Vazio até o primeiro probe: a gravação só faz o probe quando isto está vazio, e um
            // "libx264" aqui fazia gravar com um encoder que o FFmpeg LGPL empacotado não tem.
            encoder: String::new(),
            encoder_settings: EncoderSettings::default(),
            audio_output: AudioOutputSettings::default(),
            available_encoders: None,
            ffmpeg_found: true,
            ffmpeg_path: None,
            dynamic_bitrate: DynamicBitrateSettings::default(),
            input_mode: MultistreamInputMode::WebmChunks,
            horizontal_size: DEFAULT_CANVAS_H,
            vertical_size: DEFAULT_CANVAS_V,
            active: false,
            groups: Vec::new(),
            tap: StreamTap::default(),
            targets: Vec::new(),
            failed: HashMap::new(),
            init_segments: [None, None],
            encoder_notice: None,
            network: NetworkSettings::default(),
        }
    }

    /// Retira o aviso de troca de encoder do último início.
    pub fn take_encoder_notice(&mut self) -> Option<String> {
        self.encoder_notice.take()
    }

    pub fn detected_encoder(&self) -> &str {
        &self.encoder
    }

    pub fn set_ffmpeg_path(&mut self, path: Option<String>) {
        let next = path.filter(|s| !s.trim().is_empty());
        if next != self.ffmpeg_path {
            self.available_encoders = None;
            // Outro binário, outros encoders: força novo probe.
            self.encoder.clear();
        }
        self.ffmpeg_path = next;
    }

    /// Configura os ajustes do encoder de transmissão (tipo, codec, controle de taxa, preset, perfil…).
    pub fn set_encoder_settings(&mut self, mut settings: EncoderSettings) {
        settings.normalize();
        self.encoder_settings = settings;
    }

    /// Áudio de saída (taxa e layout). Vale a partir da próxima transmissão iniciada.
    pub fn set_audio_output(&mut self, mut settings: AudioOutputSettings) {
        settings.normalize();
        self.audio_output = settings;
    }

    pub fn encoder_settings(&self) -> &EncoderSettings {
        &self.encoder_settings
    }

    /// Encoders já detectados (cache), sem rodar o FFmpeg.
    pub fn cached_encoders(&self) -> Option<Vec<String>> {
        self.available_encoders.clone()
    }

    /// Binário do FFmpeg em uso (caminho configurado, empacotado ou do PATH).
    pub fn ffmpeg_bin(&self) -> String {
        resolve_ffmpeg_bin(self.ffmpeg_path.as_deref())
    }

    /// Guarda o resultado da detecção, se ainda valer para o mesmo binário do FFmpeg.
    pub fn store_available_encoders(&mut self, bin: &str, found: Vec<String>) {
        if !found.is_empty() && self.ffmpeg_bin() == bin {
            self.available_encoders = Some(found);
        }
    }

    /// Encoders disponíveis no FFmpeg atual. O teste roda uma vez e fica em cache.
    /// Quem segura o lock do motor deve preferir `cached_encoders` + `probe_available_encoders`
    /// fora do lock + `store_available_encoders`, porque a detecção pode levar segundos.
    pub async fn available_encoders(&mut self) -> Vec<String> {
        if let Some(cached) = &self.available_encoders {
            return cached.clone();
        }
        let bin = self.ffmpeg_bin();
        let found = probe_available_encoders(&bin).await;
        self.store_available_encoders(&bin, found.clone());
        found
    }

    /// Configura reconexão automática e atraso da transmissão. Vale na próxima transmissão iniciada.
    pub fn set_network_settings(&mut self, mut settings: NetworkSettings) {
        settings.normalize();
        self.network = settings;
    }

    pub fn network_settings(&self) -> &NetworkSettings {
        &self.network
    }

    /// Configura a política de Bitrate Dinâmico (ABR) e propaga alterações ao vivo aos grupos ativos.
    pub fn set_dynamic_bitrate(&mut self, mut settings: DynamicBitrateSettings) {
        settings.normalize();
        self.dynamic_bitrate = settings.clone();
        for group in &self.groups {
            let _ = group.abr_settings_tx.send(settings.clone());
        }
    }

    pub fn dynamic_bitrate(&self) -> &DynamicBitrateSettings {
        &self.dynamic_bitrate
    }

    /// Ativa ou desativa o modo de pipe nativo (Raw BGRA + PCM f32le 48kHz estéreo).
    pub fn set_native_mode(&mut self, enabled: bool) {
        self.input_mode = if enabled {
            MultistreamInputMode::NativeRaw
        } else {
            MultistreamInputMode::WebmChunks
        };
    }

    pub fn is_native_mode(&self) -> bool {
        self.input_mode == MultistreamInputMode::NativeRaw
    }

    /// Define dimensões de canvas usadas no modo nativo (padrão: 1920x1080 e 1080x1920). Deve
    /// acompanhar o tamanho do compositor: o modo nativo valida cada frame contra ele.
    pub fn set_canvas_dimensions(&mut self, horizontal: (u32, u32), vertical: (u32, u32)) {
        self.horizontal_size = (
            horizontal.0.clamp(160, 7680) & !1,
            horizontal.1.clamp(160, 4320) & !1,
        );
        self.vertical_size = (
            vertical.0.clamp(160, 7680) & !1,
            vertical.1.clamp(160, 4320) & !1,
        );
    }

    /// Retorna telemetria ABR por destino ativo.
    pub fn abr_telemetry(&self) -> Vec<AbrDestinationTelemetry> {
        let mut out = Vec::new();
        for group in &self.groups {
            if let Ok(rt) = group.runtime.lock() {
                for id in &rt.dest_ids {
                    let mut item = rt.abr.clone();
                    item.id = id.clone();
                    out.push(item);
                }
            }
        }
        out
    }

    /// Resumo agregado de ABR para `TelemetryStats`: `(abr_active, current_target_kbps, max_congestion_level)`.
    pub fn abr_summary(&self) -> (bool, u32, f32) {
        if !self.active || self.groups.is_empty() {
            return (false, 0, 0.0);
        }
        let mut target_kbps: u32 = 0;
        let mut max_congestion: f32 = 0.0;
        let mut any_running = false;
        for group in &self.groups {
            if let Ok(rt) = group.runtime.lock() {
                if matches!(rt.state.as_str(), "connecting" | "live" | "reconnecting") {
                    any_running = true;
                    target_kbps = target_kbps.saturating_add(rt.abr.current_bitrate_kbps);
                    max_congestion = max_congestion.max(rt.abr.congestion_level);
                }
            }
        }
        (
            any_running && self.dynamic_bitrate.enabled,
            target_kbps,
            max_congestion,
        )
    }

    /// Executa probe real do FFmpeg e encoders HW. Seguro para chamar a cada `start`.
    pub async fn refresh_probe(&mut self) -> ProbeResult {
        let res = probe_encoder(self.ffmpeg_path.as_deref()).await;
        self.ffmpeg_found = res.ffmpeg_found;
        self.encoder = res.encoder.clone();
        res
    }

    /// Inicia transmissão usando a lista moderna de `Destination` + segredos do cofre.
    pub async fn start_destinations(
        &mut self,
        destinations: &[(Destination, Option<String>)],
        video: VideoSettings,
        ffmpeg_path: Option<String>,
    ) -> Result<MultistreamEngineStatus, String> {
        let mut converted = Vec::new();
        let mut pre_failed = HashMap::new();

        for (dest, key_opt) in destinations {
            if !dest.enabled {
                continue;
            }
            let key = key_opt.as_deref().unwrap_or("").trim();
            if key.is_empty() && key_required(&dest.server) {
                pre_failed.insert(
                    dest.id.clone(),
                    format!("{} está sem chave de transmissão.", dest.name),
                );
                continue;
            }
            converted.push(MultistreamTarget {
                id: dest.id.clone(),
                provider: dest.platform,
                name: dest.name.clone(),
                enabled: true,
                rtmpUrl: dest.server.clone(),
                streamKey: key.to_string(),
                orientation: dest.orientation,
                bitrateKbps: dest.bitrate_kbps,
            });
        }

        let res = self
            .start_internal(converted, pre_failed, video, ffmpeg_path)
            .await;
        if let Err(ref msg) = res {
            if !self.ffmpeg_found {
                return Err(msg.clone());
            }
        }
        res
    }

    /// Inicia transmissão no formato `MultistreamTarget` (usado pelo RPC atual).
    pub async fn start_async(
        &mut self,
        targets: Vec<MultistreamTarget>,
        video: VideoSettings,
        ffmpeg_path: Option<String>,
    ) -> Result<MultistreamStatus, String> {
        let _ = self
            .start_internal(targets, HashMap::new(), video, ffmpeg_path)
            .await?;
        Ok(self.status())
    }

    async fn start_internal(
        &mut self,
        targets: Vec<MultistreamTarget>,
        mut pre_failed: HashMap<String, String>,
        video: VideoSettings,
        ffmpeg_path: Option<String>,
    ) -> Result<MultistreamEngineStatus, String> {
        self.stop_async().await;
        if let Some(p) = ffmpeg_path {
            self.set_ffmpeg_path(Some(p));
        }

        let probe = self.refresh_probe().await;
        if !probe.ffmpeg_found {
            return Err(
                "FFmpeg não encontrado. Instale o FFmpeg ou configure o caminho nas Configurações."
                    .to_string(),
            );
        }

        let enabled: Vec<MultistreamTarget> = targets.into_iter().filter(|t| t.enabled).collect();
        if enabled.is_empty() && pre_failed.is_empty() {
            return Err(
                "Nenhum destino ligado. Conecte a Twitch (ou outra plataforma) em Destinos."
                    .to_string(),
            );
        }

        let bin = resolve_ffmpeg_bin(self.ffmpeg_path.as_deref());
        // Muxer `whip` só existe no FFmpeg 7.1+. Checado uma vez, e só se algum destino usa WHIP.
        let has_whip = enabled
            .iter()
            .any(|t| output_protocol_for_server(&t.rtmpUrl) == OutputProtocol::Whip);
        let whip_muxer = !has_whip || ffmpeg_lists_muxer(&bin, "whip").await;
        // RIST depende de o FFmpeg ter sido compilado com librist. Mesmo padrão do WHIP: checado uma vez.
        let has_rist = enabled
            .iter()
            .any(|t| output_protocol_for_server(&t.rtmpUrl) == OutputProtocol::Rist);
        let rist_supported = !has_rist || ffmpeg_supports_protocol(&bin, "rist").await;

        let mut resolved = Vec::new();
        for t in enabled {
            match build_endpoint(&t.rtmpUrl, &t.streamKey) {
                Ok(built) if built.protocol == OutputProtocol::Whip && !whip_muxer => {
                    pre_failed.insert(
                        t.id,
                        format!(
                            "{}: Este FFmpeg não suporta WHIP; atualize para a versão 7.1 ou mais nova.",
                            t.name
                        ),
                    );
                }
                Ok(built) if built.protocol == OutputProtocol::Rist && !rist_supported => {
                    pre_failed.insert(
                        t.id,
                        format!("{}: Este FFmpeg não tem suporte a RIST (librist).", t.name),
                    );
                }
                Ok(built) => {
                    if built.protocol == OutputProtocol::HlsFile {
                        if let Err(e) = tokio::fs::create_dir_all(&built.url).await {
                            pre_failed.insert(
                                t.id,
                                format!("{}: Não foi possível criar a pasta HLS: {e}", t.name),
                            );
                            continue;
                        }
                    }
                    resolved.push(ResolvedTarget {
                        id: t.id,
                        name: t.name,
                        provider: t.provider,
                        orientation: t.orientation,
                        bitrate_kbps: t.bitrateKbps.clamp(1000, 20_000),
                        protocol: built.protocol,
                        endpoint: built.url,
                        token: built.token,
                        secret: t.streamKey.trim().to_string(),
                    });
                }
                Err(err) => {
                    pre_failed.insert(t.id, format!("{}: {err}", t.name));
                }
            }
        }

        self.encoder_notice = None;
        self.failed = pre_failed;
        self.targets = resolved.clone();
        self.init_segments = [None, None];

        if resolved.is_empty() {
            self.active = false;
            let first_err = self
                .failed
                .values()
                .next()
                .cloned()
                .unwrap_or_else(|| "Nada válido para transmitir.".to_string());
            return Err(first_err);
        }

        // Agrupa por (orientação, bitrate) para usar `tee` sem re-encode duplicado. Destinos
        // SRT/WHIP ficam sozinhos no grupo (slot único), pois não cabem no `tee` FLV.
        let mut grouped: BTreeMap<(u8, u32, usize), Vec<ResolvedTarget>> = BTreeMap::new();
        for (idx, t) in resolved.into_iter().enumerate() {
            let ori_key = match t.orientation {
                CanvasOrientation::Horizontal => 0u8,
                CanvasOrientation::Vertical => 1u8,
            };
            let slot = if t.protocol == OutputProtocol::Rtmp {
                0
            } else {
                idx + 1
            };
            grouped
                .entry((ori_key, t.bitrate_kbps, slot))
                .or_default()
                .push(t);
        }

        let encoder = self.encoder.clone();
        let encoder_settings = self.encoder_settings.clone();
        let audio_output = self.audio_output.clone();
        let reconnect = ReconnectPolicy::from_settings(&self.network);
        let stream_delay = Duration::from_secs(u64::from(self.network.stream_delay_sec));

        for ((ori_key, bitrate_kbps, _), group_targets) in grouped {
            let orientation = if ori_key == 0 {
                CanvasOrientation::Horizontal
            } else {
                CanvasOrientation::Vertical
            };
            let canvas_size = match orientation {
                CanvasOrientation::Horizontal => self.horizontal_size,
                CanvasOrientation::Vertical => self.vertical_size,
            };
            let dest_ids: Vec<String> = group_targets.iter().map(|t| t.id.clone()).collect();
            let initial_abr = AbrDestinationTelemetry {
                id: dest_ids.first().cloned().unwrap_or_default(),
                configured_bitrate_kbps: bitrate_kbps,
                current_bitrate_kbps: bitrate_kbps,
                observed_bitrate_kbps: 0,
                congestion_level: 0.0,
                write_latency_ms: 0.0,
                adjustments: 0,
                state: "nominal".to_string(),
            };

            let runtime = Arc::new(Mutex::new(GroupRuntimeState {
                dest_ids,
                orientation,
                state: "connecting".to_string(),
                started_at: Some(Instant::now()),
                bytes_sent: 0,
                dropped_input_chunks: 0,
                progress: FfmpegProgress::default(),
                abr: initial_abr,
                error: None,
                reconnect_attempt: 0,
                reconnect_max: reconnect.max_retries,
                down: HashMap::new(),
            }));
            let options = GroupOptions {
                reconnect,
                stream_delay,
                protocol_output: group_targets
                    .first()
                    .filter(|t| t.protocol != OutputProtocol::Rtmp)
                    .map(|t| ProtocolOutput {
                        protocol: t.protocol,
                        url: t.endpoint.clone(),
                        token: t.token.clone(),
                    }),
            };

            let queue_cap = match self.input_mode {
                MultistreamInputMode::NativeRaw => RAW_FRAME_QUEUE_CAP,
                MultistreamInputMode::WebmChunks => CHUNK_QUEUE_CAP,
            };
            let (tx, rx) = mpsc::channel::<Bytes>(queue_cap);
            let (audio_tx, audio_rx) = if self.input_mode == MultistreamInputMode::NativeRaw {
                let (atx, arx) = mpsc::channel::<Bytes>(AUDIO_QUEUE_CAP);
                (Some(atx), Some(arx))
            } else {
                (None, None)
            };
            let group_video = video_for_orientation(&video, orientation, canvas_size);
            let choice = if self.input_mode == MultistreamInputMode::NativeRaw {
                let choice = crate::encoder::choose_working_encoder(
                    &bin,
                    &encoder_settings,
                    &encoder,
                    canvas_size,
                    &group_video,
                    bitrate_kbps,
                )
                .await;
                if choice.notice.is_some() {
                    self.encoder_notice = choice.notice.clone();
                }
                choice
            } else {
                crate::encoder::EncoderChoice {
                    settings: encoder_settings.clone(),
                    detected: encoder.clone(),
                    notice: None,
                }
            };
            let (abr_settings_tx, abr_settings_rx) = watch::channel(self.dynamic_bitrate.clone());
            let (stop_tx, stop_rx) = watch::channel(false);

            let task = tokio::spawn(run_pipeline_supervisor(
                bin.clone(),
                choice.detected,
                choice.settings,
                audio_output.clone(),
                group_video,
                bitrate_kbps,
                canvas_size,
                self.input_mode,
                group_targets,
                options,
                runtime.clone(),
                rx,
                audio_rx,
                abr_settings_rx,
                stop_rx,
            ));

            let group = PipelineGroup {
                orientation,
                input_mode: self.input_mode,
                canvas_size,
                tx,
                audio_tx,
                abr_settings_tx,
                stop_tx,
                task,
                runtime,
            };
            self.tap.add(&group);
            self.groups.push(group);
        }

        self.active = !self.groups.is_empty();
        if !self.active {
            // Sem nenhum destino utilizável não há transmissão: diz o motivo em vez de "ao vivo".
            let mut reasons: Vec<&str> = self.failed.values().map(String::as_str).collect();
            reasons.sort_unstable();
            return Err(reasons.join(" "));
        }
        Ok(self.engine_status())
    }

    /// Enfileira um chunk WebM/Matroska de forma não-bloqueante com backpressure real.
    /// Se a fila do grupo estiver cheia (rede travada), descarta o chunk em vez de bloquear o lock ou causar OOM.
    pub fn push_chunk(&mut self, orientation: CanvasOrientation, chunk: &[u8]) {
        if !self.active || chunk.is_empty() {
            return;
        }
        // Preserva o primeiro segmento (EBML init segment) para permitir reconexão transparente.
        let slot = match orientation {
            CanvasOrientation::Horizontal => 0,
            CanvasOrientation::Vertical => 1,
        };
        if self.init_segments[slot].is_none() {
            self.init_segments[slot] = Some(chunk.to_vec());
        }

        let payload = Bytes::copy_from_slice(chunk);
        for group in &self.groups {
            if group.orientation != orientation
                || group.input_mode != MultistreamInputMode::WebmChunks
            {
                continue;
            }
            if let Err(err) = group.tx.try_send(payload.clone()) {
                match err {
                    mpsc::error::TrySendError::Full(_) => {
                        if let Ok(mut rt) = group.runtime.lock() {
                            rt.dropped_input_chunks = rt.dropped_input_chunks.saturating_add(1);
                        }
                        log::warn!(
                            "[multistream] fila cheia ({:?}): chunk de {} bytes descartado por backpressure",
                            orientation,
                            chunk.len()
                        );
                    }
                    mpsc::error::TrySendError::Closed(_) => {}
                }
            }
        }
    }

    /// Entrada de quadros e áudio que não depende do lock deste motor.
    pub fn tap(&self) -> StreamTap {
        self.tap.clone()
    }

    /// Enfileira um frame BGRA cru (o compositor usa [`StreamTap::push_frame`], sem cópia).
    pub fn push_native_frame(&mut self, orientation: CanvasOrientation, bgra: &[u8]) {
        if self.active {
            self.tap
                .push_frame(orientation, &Bytes::copy_from_slice(bgra));
        }
    }

    /// Enfileira PCM f32 (48 kHz estéreo intercalado) em todos os grupos nativos ativos.
    pub fn push_native_audio_pcm(&mut self, pcm_f32: &[f32]) {
        if self.active {
            self.tap.push_audio(&pcm_to_bytes(pcm_f32));
        }
    }

    pub fn init_segment(&self, orientation: CanvasOrientation) -> Option<&[u8]> {
        let slot = match orientation {
            CanvasOrientation::Horizontal => 0,
            CanvasOrientation::Vertical => 1,
        };
        self.init_segments[slot].as_deref()
    }

    /// Encerra todos os pipelines de forma assíncrona, aguardando fechamento gracioso antes de dar `kill`.
    pub async fn stop_async(&mut self) -> MultistreamStatus {
        self.tap.clear();
        let groups = std::mem::take(&mut self.groups);
        for g in &groups {
            let _ = g.stop_tx.send(true);
        }
        for g in groups {
            drop(g.tx);
            drop(g.audio_tx);
            let _ = tokio::time::timeout(STOP_GRACE + Duration::from_millis(500), g.task).await;
        }
        self.active = false;
        self.init_segments = [None, None];
        self.status()
    }

    /// Versão síncrona de `stop` (para compatibilidade com callers síncronos).
    pub fn stop(&mut self) -> MultistreamStatus {
        self.tap.clear();
        let groups = std::mem::take(&mut self.groups);
        for g in groups {
            let _ = g.stop_tx.send(true);
            drop(g.tx);
            g.task.abort();
        }
        self.active = false;
        self.init_segments = [None, None];
        self.status()
    }

    /// Retorna o status rico (protocolo v3: `MultistreamEngineStatus`) incluindo `bitrate_kbps` e `ffmpeg_found`.
    pub fn engine_status(&self) -> MultistreamEngineStatus {
        let mut by_dest: HashMap<String, DestinationStatus> = HashMap::new();
        let mut horiz_live = false;
        let mut vert_live = false;
        let mut any_running = false;

        for group in &self.groups {
            if let Ok(rt) = group.runtime.lock() {
                let running = matches!(rt.state.as_str(), "connecting" | "live" | "reconnecting");
                if running {
                    any_running = true;
                    match rt.orientation {
                        CanvasOrientation::Horizontal => horiz_live = true,
                        CanvasOrientation::Vertical => vert_live = true,
                    }
                }
                let uptime = if running {
                    rt.started_at.map(|s| s.elapsed().as_secs()).unwrap_or(0)
                } else {
                    0
                };
                for id in &rt.dest_ids {
                    let mut status = DestinationStatus {
                        id: id.clone(),
                        state: rt.state.clone(),
                        uptime_sec: uptime,
                        bytes_sent: rt.bytes_sent,
                        bitrate_kbps: rt.progress.bitrate_kbps,
                        error: rt.error.clone(),
                        reconnect_attempt: rt.reconnect_attempt,
                        reconnect_max_retries: rt.reconnect_max,
                    };
                    if let (true, Some(down)) = (rt.state == "live", rt.down.get(id)) {
                        let retrying = down.attempt > 0;
                        status.state = if retrying { "reconnecting" } else { "error" }.to_string();
                        status.uptime_sec = 0;
                        status.bitrate_kbps = 0;
                        status.error = Some(down.error.clone());
                        status.reconnect_attempt = down.attempt;
                    }
                    by_dest.insert(id.clone(), status);
                }
            }
        }

        for (id, err) in &self.failed {
            by_dest
                .entry(id.clone())
                .or_insert_with(|| DestinationStatus {
                    id: id.clone(),
                    state: "error".to_string(),
                    uptime_sec: 0,
                    bytes_sent: 0,
                    bitrate_kbps: 0,
                    error: Some(err.clone()),
                    reconnect_attempt: 0,
                    reconnect_max_retries: 0,
                });
        }

        MultistreamEngineStatus {
            active: self.active && any_running,
            encoder: self.encoder.clone(),
            ffmpeg_found: self.ffmpeg_found,
            horizontal_live: horiz_live,
            vertical_live: vert_live,
            destinations: by_dest.into_values().collect(),
        }
    }

    /// Telemetria agregada para o compositor/UI (FPS/bitrate/drops).
    pub fn telemetry_snapshot(&self) -> FfmpegProgress {
        let mut total = FfmpegProgress::default();
        for g in &self.groups {
            if let Ok(rt) = g.runtime.lock() {
                total.fps = total.fps.max(rt.progress.fps);
                total.bitrate_kbps = total.bitrate_kbps.saturating_add(rt.progress.bitrate_kbps);
                total.dropped_frames = total
                    .dropped_frames
                    .saturating_add(rt.progress.dropped_frames);
                total.total_size_bytes = total.total_size_bytes.saturating_add(rt.bytes_sent);
            }
        }
        total
    }

    /// Status compatível com `MultistreamStatus` legado.
    pub fn status(&self) -> MultistreamStatus {
        let eng = self.engine_status();
        let by_id: HashMap<&str, &DestinationStatus> = eng
            .destinations
            .iter()
            .map(|d| (d.id.as_str(), d))
            .collect();

        let mut targets = Vec::with_capacity(self.targets.len() + self.failed.len());
        for t in &self.targets {
            let ds = by_id.get(t.id.as_str());
            targets.push(MultistreamTargetStatus {
                id: t.id.clone(),
                provider: t.provider,
                name: t.name.clone(),
                orientation: t.orientation,
                state: ds
                    .map(|d| d.state.clone())
                    .unwrap_or_else(|| "idle".to_string()),
                uptimeSec: ds.map(|d| d.uptime_sec).unwrap_or(0),
                bytesSent: ds.map(|d| d.bytes_sent).unwrap_or(0),
                lastError: ds.and_then(|d| d.error.clone()),
                reconnectAttempt: ds.map(|d| d.reconnect_attempt).unwrap_or(0),
                reconnectMaxRetries: ds.map(|d| d.reconnect_max_retries).unwrap_or(0),
            });
        }

        MultistreamStatus {
            active: eng.active,
            encoder: eng.encoder,
            horizontalLive: eng.horizontal_live,
            verticalLive: eng.vertical_live,
            targets,
        }
    }
}

impl Default for MultistreamEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for MultistreamEngine {
    fn drop(&mut self) {
        let groups = std::mem::take(&mut self.groups);
        for g in groups {
            let _ = g.stop_tx.send(true);
            g.task.abort();
        }
    }
}

async fn terminate_child(child: &mut Child) {
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.shutdown().await;
    }
    match tokio::time::timeout(STOP_GRACE, child.wait()).await {
        Ok(_) => {}
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
    }
}

struct SupervisorConfig {
    bin: String,
    encoder: String,
    encoder_settings: EncoderSettings,
    audio_output: AudioOutputSettings,
    video: VideoSettings,
    canvas_size: (u32, u32),
    input_mode: MultistreamInputMode,
    targets: Vec<ResolvedTarget>,
    endpoints: Vec<String>,
    secrets: Vec<String>,
    names: String,
    primary_dest_id: String,
    protocol_output: Option<ProtocolOutput>,
    stream_delay: Duration,
    reconnect: ReconnectPolicy,
}

enum PersistentCycleOutcome {
    Stop,
    HotSwap(u32),
    TransportError(String),
    EncoderFailed(String),
}

enum PersistentGroupOutcome {
    Stopped,
    FallbackClassic(String),
    Reconnect(String),
}

enum ClassicCycleOutcome {
    Stop,
    HotSwap(u32),
    Reconnect(String),
    Fatal(String),
}

/// Descarta o que ficou na fila, mantendo os `keep` itens mais novos.
fn drain_stale(rx: &mut mpsc::Receiver<Bytes>, keep: usize) {
    while rx.len() > keep && rx.try_recv().is_ok() {}
}

/// Antes de abrir um encoder: em modo nativo, quadros e áudio guardados durante a espera (conexão,
/// troca de encoder, nova tentativa) já passaram. Enviá-los em rajada atrasaria a transmissão.
/// Pacotes WebM ficam: descartar um deles corrompe o fluxo.
fn drop_stale_input(
    mode: MultistreamInputMode,
    rx: &mut mpsc::Receiver<Bytes>,
    audio_rx: &mut Option<mpsc::Receiver<Bytes>>,
) {
    if mode == MultistreamInputMode::NativeRaw {
        drain_stale(rx, 1);
        if let Some(audio) = audio_rx {
            drain_stale(audio, AUDIO_START_BACKLOG);
        }
    }
}

/// Encaminha o áudio do grupo para a bridge do encoder atual. Nunca termina: roda ao lado do laço
/// principal, e uma escrita lenta na rede ou no encoder de vídeo não atrasa nem derruba o áudio.
async fn forward_audio(
    audio_rx: &mut Option<mpsc::Receiver<Bytes>>,
    bridge: &Option<mpsc::Sender<Bytes>>,
) {
    if let Some(rx) = audio_rx {
        while let Some(pcm) = rx.recv().await {
            if let Some(tx) = bridge {
                let _ = tx.try_send(pcm);
            }
        }
    }
    *audio_rx = None;
    std::future::pending::<()>().await;
}

/// Ocupação (0 a 1) de um canal, pelo lado de quem envia.
fn sender_occupancy<T>(tx: &mpsc::Sender<T>) -> f32 {
    let max = tx.max_capacity().max(1);
    (1.0 - tx.capacity() as f32 / max as f32).clamp(0.0, 1.0)
}

/// Número `f32` trocado entre futuros do mesmo grupo.
#[derive(Default)]
struct AtomicF32(AtomicU32);

impl AtomicF32 {
    fn set(&self, v: f32) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }

    fn get(&self) -> f32 {
        f32::from_bits(self.0.load(Ordering::Relaxed))
    }

    fn raise_to(&self, v: f32) {
        if v > self.get() {
            self.set(v);
        }
    }
}

/// Abre um socket TCP loopback efêmero (`127.0.0.1:0`) para alimentar áudio PCM f32le 48kHz
/// diretamente ao FFmpeg de forma 100% portável entre Windows e Linux.
pub async fn start_native_audio_bridge(
    input_mode: MultistreamInputMode,
) -> (
    Option<String>,
    Option<mpsc::Sender<Bytes>>,
    Option<JoinHandle<()>>,
) {
    if input_mode != MultistreamInputMode::NativeRaw {
        return (None, None, None);
    }

    let listener = match TcpListener::bind("127.0.0.1:0").await {
        Ok(l) => l,
        Err(e) => {
            log::warn!("[multistream] falha ao abrir bridge TCP de áudio nativo: {e}");
            return (None, None, None);
        }
    };
    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(_) => return (None, None, None),
    };

    let (tx, mut rx) = mpsc::channel::<Bytes>(AUDIO_QUEUE_CAP);
    let task = tokio::spawn(async move {
        let Ok(Ok((mut stream, _))) =
            tokio::time::timeout(Duration::from_secs(10), listener.accept()).await
        else {
            return;
        };
        let _ = stream.set_nodelay(true);
        // O FFmpeg abre o áudio depois do vídeo: o que esperou por ele sairia em rajada, com o
        // carimbo de agora, e o som ficaria atrás da imagem.
        drain_stale(&mut rx, AUDIO_START_BACKLOG);
        while let Some(pcm_bytes) = rx.recv().await {
            if stream.write_all(&pcm_bytes).await.is_err() {
                break;
            }
        }
        let _ = stream.shutdown().await;
    });

    (
        Some(format!("tcp://127.0.0.1:{port}")),
        Some(tx),
        Some(task),
    )
}

fn spawn_stderr_reader(
    stderr: crate::child_pipes::PipeReader,
    log_ring: Arc<Mutex<VecDeque<String>>>,
    runtime_ref: Arc<Mutex<GroupRuntimeState>>,
    secrets_owned: Vec<String>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        let mut prog = FfmpegProgress::default();
        while let Ok(Some(line)) = lines.next_line().await {
            if parse_progress_line(&line, &mut prog) {
                if let Ok(mut rt) = runtime_ref.lock() {
                    rt.progress = prog.clone();
                }
                continue;
            }
            let secret_slices: Vec<&str> = secrets_owned.iter().map(String::as_str).collect();
            let safe = redact_secrets(&line, &secret_slices);
            if let Ok(mut ring) = log_ring.lock() {
                if ring.len() >= STDERR_RING_CAP {
                    ring.pop_front();
                }
                ring.push_back(safe);
            }
        }
    })
}

fn sync_abr_runtime(
    runtime: &Arc<Mutex<GroupRuntimeState>>,
    abr: &DynamicBitrateController,
    primary_dest_id: &str,
    observed_override_kbps: Option<u32>,
) {
    if let Ok(mut rt) = runtime.lock() {
        rt.abr = abr.telemetry(primary_dest_id);
        if let Some(obs) = observed_override_kbps {
            if obs > 0 && rt.progress.bitrate_kbps == 0 {
                rt.progress.bitrate_kbps = obs;
            }
        }
    }
}

/// Termina quando a transmissão deve parar.
async fn wait_for_stop(stop_rx: &mut watch::Receiver<bool>) {
    // Se o motor sumiu, ninguém mais pode pedir para parar: encerra.
    let _ = stop_rx.wait_for(|stop| *stop).await;
}

/// Uma conexão RTMP no ar.
struct LiveSession {
    /// Posição em `SupervisorConfig::targets`.
    target: usize,
    rtmp: PersistentRtmpSession,
    /// Entrou com a transmissão em andamento: espera o próximo quadro-chave.
    awaiting_keyframe: bool,
}

/// Metadados e cabeçalhos de sequência já enviados: quem (re)conecta no meio da live precisa
/// deles antes do primeiro quadro.
#[derive(Default)]
struct HeaderCache {
    metadata: Option<FlvTag>,
    video: Option<FlvTag>,
    audio: Option<FlvTag>,
}

impl HeaderCache {
    fn remember(&mut self, tag: &FlvTag) {
        let slot = match tag.tag_type {
            FLV_TAG_SCRIPT_DATA => &mut self.metadata,
            FLV_TAG_VIDEO if tag.is_sequence_header => &mut self.video,
            _ if tag.is_sequence_header => &mut self.audio,
            _ => return,
        };
        *slot = Some(tag.clone());
    }

    fn tags(&self) -> impl Iterator<Item = &FlvTag> {
        [&self.metadata, &self.video, &self.audio]
            .into_iter()
            .flatten()
    }
}

/// Destinos de um grupo RTMP persistente: os que estão no ar e os que estão voltando.
struct SessionPool<'a> {
    cfg: &'a SupervisorConfig,
    live: Vec<LiveSession>,
    /// Reconexões em andamento, fora do caminho dos destinos saudáveis.
    joining: tokio::task::JoinSet<(usize, Result<PersistentRtmpSession, String>)>,
    attempts: Vec<u32>,
    headers: HeaderCache,
    /// Instante da última tag enviada; com atraso ligado, fica atrás do que sai do encoder.
    last_sent_ms: u32,
    runtime: &'a Arc<Mutex<GroupRuntimeState>>,
}

impl<'a> SessionPool<'a> {
    fn new(cfg: &'a SupervisorConfig, runtime: &'a Arc<Mutex<GroupRuntimeState>>) -> Self {
        if let Ok(mut rt) = runtime.lock() {
            rt.down.clear();
        }
        Self {
            cfg,
            live: Vec::new(),
            joining: tokio::task::JoinSet::new(),
            attempts: vec![0; cfg.targets.len()],
            headers: HeaderCache::default(),
            last_sent_ms: 0,
            runtime,
        }
    }

    fn redact(&self, text: &str) -> String {
        let refs: Vec<&str> = self.cfg.secrets.iter().map(String::as_str).collect();
        redact_secrets(text, &refs)
    }

    fn spawn_connect(&mut self, target: usize, delay: Duration) {
        let endpoint = self.cfg.targets[target].endpoint.clone();
        self.joining.spawn(async move {
            tokio::time::sleep(delay).await;
            (target, PersistentRtmpSession::connect(&endpoint).await)
        });
    }

    /// Conecta a todos os destinos ao mesmo tempo. Devolve o último erro se nenhum conectou.
    async fn connect_all(&mut self) -> Result<(), String> {
        for target in 0..self.cfg.targets.len() {
            self.spawn_connect(target, Duration::ZERO);
        }
        let mut failed = Vec::new();
        while let Some(joined) = self.joining.join_next().await {
            match joined {
                Ok((target, Ok(rtmp))) => self.live.push(LiveSession {
                    target,
                    rtmp,
                    awaiting_keyframe: false,
                }),
                Ok((target, Err(err))) => failed.push((target, self.redact(&err))),
                Err(e) => log::warn!("[rtmp_publisher] conexão interrompida: {e}"),
            }
        }
        if self.live.is_empty() {
            return Err(failed
                .pop()
                .map(|(_, err)| err)
                .unwrap_or_else(|| "Nenhum destino conectou.".to_string()));
        }
        for (target, err) in failed {
            self.schedule_retry(target, err);
        }
        Ok(())
    }

    /// Um destino saiu do ar e os outros seguem: agenda a volta dele, na mesma política do grupo.
    fn schedule_retry(&mut self, target: usize, error: String) {
        let dest = &self.cfg.targets[target];
        let (id, name) = (dest.id.clone(), dest.name.clone());
        log::warn!("[rtmp_publisher] {name} fora do ar: {error}");
        self.attempts[target] = self.attempts[target].saturating_add(1);
        let attempt = match reconnect_decision(&self.cfg.reconnect, self.attempts[target]) {
            ReconnectDecision::Retry { attempt, delay } => {
                self.spawn_connect(target, delay);
                attempt
            }
            ReconnectDecision::GiveUp { .. } => 0,
        };
        if let Ok(mut rt) = self.runtime.lock() {
            rt.down.insert(id, DownDestination { error, attempt });
        }
    }

    /// Recebe o resultado de uma reconexão e põe o destino de volta no ar.
    async fn finish_join(
        &mut self,
        joined: Result<(usize, Result<PersistentRtmpSession, String>), tokio::task::JoinError>,
    ) {
        let (target, result) = match joined {
            Ok(done) => done,
            Err(_) => return,
        };
        let mut rtmp = match result {
            Ok(rtmp) => rtmp,
            Err(err) => {
                let err = self.redact(&err);
                return self.schedule_retry(target, err);
            }
        };
        let headers: Vec<FlvTag> = self.headers.tags().cloned().collect();
        for mut tag in headers {
            tag.timestamp_ms = self.last_sent_ms;
            if let Err(err) = rtmp.send_flv_tag(&tag).await {
                let err = self.redact(&err);
                return self.schedule_retry(target, err);
            }
        }
        log::info!(
            "[rtmp_publisher] {} voltou ao ar",
            self.cfg.targets[target].name
        );
        self.live.push(LiveSession {
            target,
            rtmp,
            awaiting_keyframe: true,
        });
        if let Ok(mut rt) = self.runtime.lock() {
            rt.down.remove(&self.cfg.targets[target].id);
        }
    }

    /// Envia uma tag a todos os destinos no ar. Quem falha sai e entra na fila de reconexão.
    /// Devolve `Err` com o último erro quando não sobra nenhum.
    async fn send(
        &mut self,
        tag: &FlvTag,
        write_lat_max_ms: &mut f32,
        bytes_sent: &mut u64,
    ) -> Result<(), String> {
        self.headers.remember(tag);
        self.last_sent_ms = tag.timestamp_ms;
        let header = tag.is_sequence_header || tag.tag_type == FLV_TAG_SCRIPT_DATA;
        let mut dead = Vec::new();
        for (idx, session) in self.live.iter_mut().enumerate() {
            if session.awaiting_keyframe && !header {
                if tag.tag_type != FLV_TAG_VIDEO || !tag.is_video_keyframe {
                    continue;
                }
                session.awaiting_keyframe = false;
            }
            let before = session.rtmp.bytes_sent();
            match session.rtmp.send_flv_tag(tag).await {
                Ok(write_dur) => {
                    *write_lat_max_ms = write_lat_max_ms.max(write_dur.as_secs_f32() * 1000.0);
                    let delta = session.rtmp.bytes_sent().saturating_sub(before);
                    *bytes_sent = bytes_sent.saturating_add(delta);
                    if let Ok(mut rt) = self.runtime.lock() {
                        rt.bytes_sent = rt.bytes_sent.saturating_add(delta);
                    }
                }
                Err(err) => dead.push((idx, err)),
            }
        }

        let mut last_err = None;
        for (idx, err) in dead.into_iter().rev() {
            let mut session = self.live.remove(idx);
            let err = self.redact(&err);
            session.rtmp.close().await;
            if self.live.is_empty() {
                last_err = Some(err);
            } else {
                self.schedule_retry(session.target, err);
            }
        }
        match last_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    async fn close(&mut self) {
        self.joining.abort_all();
        for session in &mut self.live {
            session.rtmp.close().await;
        }
        self.live.clear();
        if let Ok(mut rt) = self.runtime.lock() {
            rt.down.clear();
        }
    }
}

/// Registra a queda de um grupo e decide o próximo passo pela política de reconexão.
/// Devolve `true` quando vai tentar de novo (com `pending` com a espera) e `false` quando desiste.
fn register_failure(
    failures: &mut u32,
    reason: String,
    policy: &ReconnectPolicy,
    runtime: &Arc<Mutex<GroupRuntimeState>>,
    pending: &mut Option<Duration>,
) -> bool {
    *failures = failures.saturating_add(1);
    let decision = reconnect_decision(policy, *failures);
    match decision {
        ReconnectDecision::Retry { attempt, delay } => {
            log::info!(
                "[multistream] queda ({reason}); reconectando em {}s (tentativa {attempt})",
                delay.as_secs()
            );
            *pending = Some(delay);
            if let Ok(mut rt) = runtime.lock() {
                rt.error = Some(reason);
                rt.state = "reconnecting".to_string();
                rt.reconnect_attempt = attempt;
            }
            true
        }
        ReconnectDecision::GiveUp { attempts } => {
            *pending = None;
            let message = if attempts > 0 {
                format!("{reason} Desistimos após {attempts} tentativas de reconexão.")
            } else {
                reason
            };
            if let Ok(mut rt) = runtime.lock() {
                rt.error = Some(message);
                rt.state = "error".to_string();
                rt.reconnect_attempt = 0;
            }
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_persistent_rtmp_group(
    cfg: &SupervisorConfig,
    current_bitrate_kbps: &mut u32,
    abr: &mut DynamicBitrateController,
    runtime: &Arc<Mutex<GroupRuntimeState>>,
    cached_init: &mut Option<Bytes>,
    rx: &mut mpsc::Receiver<Bytes>,
    audio_rx: &mut Option<mpsc::Receiver<Bytes>>,
    abr_rx: &mut watch::Receiver<DynamicBitrateSettings>,
    stop_rx: &mut watch::Receiver<bool>,
    had_ever_published: &mut bool,
    failures: &mut u32,
) -> PersistentGroupOutcome {
    let mut sessions = SessionPool::new(cfg, runtime);
    let connected = tokio::select! {
        res = sessions.connect_all() => res,
        _ = wait_for_stop(stop_rx) => {
            sessions.close().await;
            return PersistentGroupOutcome::Stopped;
        }
    };
    if let Err(err) = connected {
        log::warn!(
            "[rtmp_publisher] nenhum destino de {} conectou: {err}",
            cfg.names
        );
        return if !*had_ever_published {
            PersistentGroupOutcome::FallbackClassic(err)
        } else {
            PersistentGroupOutcome::Reconnect(err)
        };
    }

    *had_ever_published = true;
    // O grupo só fica "ao vivo", e a contagem de falhas só recomeça, quando a mídia sai: conectar
    // ao servidor não quer dizer que o encoder abriu.
    let mut on_air = false;
    let mut on_air_since: Option<Instant> = None;
    sync_abr_runtime(runtime, abr, &cfg.primary_dest_id, None);

    let mut rebaser = TimestampRebaser::new();
    let mut local_encoder_failures: usize = 0;
    // Atraso proposital: tags de mídia esperam `stream_delay` antes de sair. Metadados e
    // sequence headers saem na hora enquanto nenhuma mídia foi enviada, para a sessão iniciar.
    let mut delay_queue: DelayQueue<FlvTag> =
        DelayQueue::new(cfg.stream_delay, STREAM_DELAY_CAP_BYTES);
    let delay_on = !cfg.stream_delay.is_zero();
    let mut media_started = false;

    loop {
        if *stop_rx.borrow() {
            sessions.close().await;
            return PersistentGroupOutcome::Stopped;
        }

        let (audio_addr, audio_pipe_tx, audio_bridge_task) =
            start_native_audio_bridge(cfg.input_mode).await;

        let args = match cfg.input_mode {
            MultistreamInputMode::WebmChunks => build_ffmpeg_flv_pipe_args(
                &cfg.encoder,
                &cfg.encoder_settings,
                cfg.video.fps().round() as u32,
                *current_bitrate_kbps,
                &cfg.audio_output,
            ),
            MultistreamInputMode::NativeRaw => build_ffmpeg_native_args(
                &cfg.encoder,
                &cfg.encoder_settings,
                cfg.canvas_size.0,
                cfg.canvas_size.1,
                &cfg.video,
                *current_bitrate_kbps,
                audio_addr.as_deref(),
                true,
                &[],
                &cfg.audio_output,
            ),
        };

        let mut cmd = Command::new(&cfg.bin);
        cmd.args(&args).kill_on_drop(true);
        configure_no_window(&mut cmd);

        let all_pipes = crate::child_pipes::Pipes {
            stdin: true,
            stdout: true,
            stderr: true,
        };
        let (mut child, pipes) = match crate::child_pipes::spawn(&mut cmd, all_pipes).await {
            Ok(c) => c,
            Err(e) => {
                sessions.close().await;
                return PersistentGroupOutcome::Reconnect(format!("Falha ao abrir FFmpeg: {e}"));
            }
        };

        let child_stdin = pipes.stdin;
        let child_stdout = pipes.stdout;
        let child_stderr = pipes.stderr;
        let log_ring = Arc::new(Mutex::new(VecDeque::<String>::with_capacity(
            STDERR_RING_CAP,
        )));

        let stderr_task = child_stderr.map(|err_pipe| {
            spawn_stderr_reader(
                err_pipe,
                log_ring.clone(),
                runtime.clone(),
                cfg.secrets.clone(),
            )
        });

        // Writer dedicado para stdin do FFmpeg local (desacoplado da rede RTMP para evitar deadlock).
        let (enc_in_tx, mut enc_in_rx) = mpsc::channel::<Bytes>(match cfg.input_mode {
            MultistreamInputMode::NativeRaw => RAW_FRAME_STDIN_QUEUE_CAP,
            MultistreamInputMode::WebmChunks => CHUNK_STDIN_QUEUE_CAP,
        });
        let init_for_encoder =
            if cfg.input_mode == MultistreamInputMode::WebmChunks && rebaser.segment_count() > 0 {
                cached_init.clone()
            } else {
                None
            };
        let stdin_task = tokio::spawn(async move {
            let Some(mut w) = child_stdin else {
                return;
            };
            if let Some(init) = init_for_encoder {
                if w.write_all(&init).await.is_err() {
                    return;
                }
            }
            while let Some(chunk) = enc_in_rx.recv().await {
                if w.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            let _ = w.shutdown().await;
        });

        // Demuxer FLV dedicado lendo stdout (`-f flv pipe:1`) do FFmpeg local.
        let (flv_tx, mut flv_rx) = mpsc::channel::<FlvTag>(FLV_TAG_QUEUE_CAP);
        let stdout_task = tokio::spawn(async move {
            let Some(mut out) = child_stdout else {
                return;
            };
            let mut demuxer = FlvDemuxer::new();
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match out.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => match demuxer.push(&buf[..n]) {
                        Ok(tags) => {
                            for tag in tags {
                                if flv_tx.send(tag).await.is_err() {
                                    return;
                                }
                            }
                        }
                        Err(e) => {
                            log::warn!("[rtmp_publisher] erro no FlvDemuxer local: {e}");
                            break;
                        }
                    },
                    Err(_) => break,
                }
            }
        });

        let mut awaiting_keyframe = rebaser.segment_count() > 0;
        let mut interval_write_lat_max_ms: f32 = 0.0;
        let mut interval_bytes_sent: u64 = 0;
        let interval_local_drops = AtomicU64::new(0);
        let mut last_overload_warn: Option<Instant> = None;
        let mut last_runtime_drops: u64 = runtime
            .lock()
            .map(|rt| {
                rt.progress
                    .dropped_frames
                    .saturating_add(rt.dropped_input_chunks)
            })
            .unwrap_or(0);
        let mut interval_started = Instant::now();

        let mut abr_tick = tokio::time::interval(Duration::from_secs(1));
        abr_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consome o primeiro tick imediato do `tokio::time::interval`.
        abr_tick.tick().await;

        let mut cycle_has_video = false;
        let first_video_deadline = tokio::time::sleep(FIRST_VIDEO_TIMEOUT);
        tokio::pin!(first_video_deadline);

        drop_stale_input(cfg.input_mode, rx, audio_rx);
        // As entradas são encaminhadas ao lado do laço principal: enquanto ele espera uma escrita
        // na rede, quadros e áudio continuam chegando ao encoder.
        let forward_video = async {
            while let Some(chunk) = rx.recv().await {
                if cfg.input_mode == MultistreamInputMode::WebmChunks && cached_init.is_none() {
                    *cached_init = Some(chunk.clone());
                }
                if let Err(mpsc::error::TrySendError::Full(_)) = enc_in_tx.try_send(chunk) {
                    interval_local_drops.fetch_add(1, Ordering::Relaxed);
                }
            }
        };

        let publish = async {
            loop {
                tokio::select! {
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break PersistentCycleOutcome::Stop;
                        }
                    }
                    Ok(()) = abr_rx.changed() => {
                        let next_settings = abr_rx.borrow().clone();
                        abr.update_settings(next_settings);
                        sync_abr_runtime(runtime, abr, &cfg.primary_dest_id, None);
                    }
                    maybe_tag = flv_rx.recv() => {
                        match maybe_tag {
                            Some(mut tag) => {
                                if awaiting_keyframe {
                                    if tag.is_sequence_header || tag.tag_type == FLV_TAG_SCRIPT_DATA {
                                        // Headers de sequência e metadados sempre passam no hot-swap.
                                    } else if tag.tag_type == FLV_TAG_VIDEO && tag.is_video_keyframe {
                                        awaiting_keyframe = false;
                                    } else {
                                        continue;
                                    }
                                }

                                rebaser.rebase_tag(&mut tag);
                                let is_picture =
                                    tag.tag_type == FLV_TAG_VIDEO && !tag.is_sequence_header;

                                let outgoing: Vec<FlvTag> = if !delay_on
                                    || (!media_started
                                        && (tag.is_sequence_header || tag.tag_type == FLV_TAG_SCRIPT_DATA))
                                {
                                    vec![tag]
                                } else {
                                    media_started = true;
                                    let size = tag.data.len();
                                    let mut due = delay_queue.push(Instant::now(), tag, size);
                                    while let Some(ready) = delay_queue.pop_ready(Instant::now()) {
                                        due.push(ready);
                                    }
                                    due
                                };

                                let mut transport_err = None;
                                for out_tag in &outgoing {
                                    if let Err(e) = sessions.send(out_tag, &mut interval_write_lat_max_ms, &mut interval_bytes_sent)
                                    .await
                                    {
                                        transport_err = Some(e);
                                        break;
                                    }
                                }
                                if let Some(e) = transport_err {
                                    break PersistentCycleOutcome::TransportError(e);
                                }
                                if is_picture {
                                    cycle_has_video = true;
                                    if !on_air {
                                        on_air = true;
                                        on_air_since = Some(Instant::now());
                                        if let Ok(mut rt) = runtime.lock() {
                                            rt.state = "live".to_string();
                                            rt.error = None;
                                            rt.reconnect_attempt = 0;
                                        }
                                    }
                                    if on_air_since.is_some_and(|t| t.elapsed() >= STABLE_AFTER) {
                                        on_air_since = None;
                                        *failures = 0;
                                        local_encoder_failures = 0;
                                    }
                                }
                            }
                            None => {
                                // O motivo sai depois, com o stderr lido até o fim.
                                break PersistentCycleOutcome::EncoderFailed(String::new());
                            }
                        }
                    }
                    _ = sleep_until_opt(delay_queue.next_release()), if delay_on && !delay_queue.is_empty() => {
                        let mut due = Vec::new();
                        while let Some(ready) = delay_queue.pop_ready(Instant::now()) {
                            due.push(ready);
                        }
                        let mut transport_err = None;
                        for out_tag in &due {
                            if let Err(e) = sessions.send(out_tag, &mut interval_write_lat_max_ms, &mut interval_bytes_sent)
                            .await
                            {
                                transport_err = Some(e);
                                break;
                            }
                        }
                        if let Some(e) = transport_err {
                            break PersistentCycleOutcome::TransportError(e);
                        }
                    }
                    Some(joined) = sessions.joining.join_next(), if !sessions.joining.is_empty() => {
                        sessions.finish_join(joined).await;
                    }
                    _ = &mut first_video_deadline,
                        if !cycle_has_video && cfg.input_mode == MultistreamInputMode::NativeRaw => {
                        break PersistentCycleOutcome::EncoderFailed(
                            "O encoder abriu, mas não produziu vídeo. Em Saída, escolha outro encoder."
                                .to_string(),
                        );
                    }
                    _ = abr_tick.tick() => {
                        let dt_secs = interval_started.elapsed().as_secs_f32().max(0.25);
                        let target_count = sessions.live.len().max(1) as f64;
                        let measured_kbps = ((interval_bytes_sent as f64 / target_count) * 8.0
                            / 1000.0
                            / dt_secs as f64)
                            .round() as u32;

                        let (ffmpeg_kbps, total_runtime_drops) = runtime
                            .lock()
                            .map(|rt| {
                                (
                                    rt.progress.bitrate_kbps,
                                    rt.progress.dropped_frames.saturating_add(rt.dropped_input_chunks),
                                )
                            })
                            .unwrap_or((0, last_runtime_drops));
                        let observed_kbps = if measured_kbps > 0 { measured_kbps } else { ffmpeg_kbps };
                        let runtime_drop_delta = total_runtime_drops.saturating_sub(last_runtime_drops);
                        last_runtime_drops = total_runtime_drops;

                        let enc_occ = sender_occupancy(&enc_in_tx);
                        let flv_occ = (flv_rx.len() as f32 / FLV_TAG_QUEUE_CAP as f32).clamp(0.0, 1.0);

                        let (sample, encoder_overloaded) = split_congestion(
                            enc_occ,
                            flv_occ,
                            interval_write_lat_max_ms,
                            runtime_drop_delta
                                .saturating_add(interval_local_drops.swap(0, Ordering::Relaxed)),
                            observed_kbps,
                        );
                        if encoder_overloaded
                            && last_overload_warn.is_none_or(|t: Instant| t.elapsed() >= Duration::from_secs(30))
                        {
                            last_overload_warn = Some(Instant::now());
                            log::warn!(
                                "[abr] encoder sobrecarregado ({}): fila do encoder cheia ou quadros descartados; \
                                 o bitrate não é reduzido (isso não alivia o encoder). Use um preset mais rápido, \
                                 menos fps ou outra resolução.",
                                cfg.primary_dest_id
                            );
                        }

                        let decision = abr.evaluate(sample, Instant::now());
                        sync_abr_runtime(runtime, abr, &cfg.primary_dest_id, Some(observed_kbps));

                        interval_write_lat_max_ms = 0.0;
                        interval_bytes_sent = 0;
                        interval_started = Instant::now();

                        if let Some(new_kbps) = decision {
                            log::info!(
                                "[abr] hot-swap zero-disconnect ({}): {} -> {} kbps",
                                cfg.names,
                                *current_bitrate_kbps,
                                new_kbps
                            );
                            break PersistentCycleOutcome::HotSwap(new_kbps);
                        }
                    }
                }
            }
        };
        let outcome = tokio::select! {
            outcome = publish => outcome,
            _ = forward_video => PersistentCycleOutcome::Stop,
            _ = forward_audio(audio_rx, &audio_pipe_tx) => PersistentCycleOutcome::Stop,
        };

        // Encerra APENAS o encoder FFmpeg local mantendo `sessions` RTMP vivas!
        drop(enc_in_tx);
        drop(audio_pipe_tx);
        terminate_child(&mut child).await;
        let _ = stdin_task.await;
        let _ = stdout_task.await;
        if let Some(t) = stderr_task {
            let _ = t.await;
        }
        if let Some(t) = audio_bridge_task {
            t.abort();
        }

        // Troca de encoder (hot-swap) ou falha do local: o que já estava na fila de atraso
        // sai agora, em ordem, para não criar um buraco na transmissão.
        if matches!(
            outcome,
            PersistentCycleOutcome::HotSwap(_) | PersistentCycleOutcome::EncoderFailed(_)
        ) {
            for pending_tag in delay_queue.drain_all() {
                if sessions
                    .send(
                        &pending_tag,
                        &mut interval_write_lat_max_ms,
                        &mut interval_bytes_sent,
                    )
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }

        match outcome {
            PersistentCycleOutcome::Stop => {
                sessions.close().await;
                return PersistentGroupOutcome::Stopped;
            }
            PersistentCycleOutcome::HotSwap(new_kbps) => {
                *current_bitrate_kbps = new_kbps;
                rebaser.begin_new_segment();
                local_encoder_failures = 0;
                continue;
            }
            PersistentCycleOutcome::TransportError(err) => {
                sessions.close().await;
                // Aceitar a conexão e fechá-la em segundos é como as plataformas recusam a chave.
                let err = if on_air && on_air_since.is_none() {
                    err
                } else {
                    format!(
                        "{} fechou a conexão logo no início. Quase sempre é chave errada ou expirada: cole a chave de novo. ({err})",
                        cfg.names
                    )
                };
                return PersistentGroupOutcome::Reconnect(err);
            }
            PersistentCycleOutcome::EncoderFailed(mut err) => {
                if err.is_empty() {
                    err = log_ring
                        .lock()
                        .map(|r| explain_ffmpeg_error(&r, &cfg.names, &cfg.endpoints))
                        .unwrap_or_else(|_| "O encoder local parou.".to_string());
                }
                local_encoder_failures += 1;
                on_air_since = on_air.then(Instant::now);
                log::warn!("[multistream] encoder de {} parou: {err}", cfg.names);
                if local_encoder_failures <= 3 && !sessions.live.is_empty() {
                    rebaser.begin_new_segment();
                    continue;
                }
                sessions.close().await;
                return PersistentGroupOutcome::Reconnect(err);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_classic_ffmpeg_cycle(
    cfg: &SupervisorConfig,
    current_bitrate_kbps: u32,
    abr: &mut DynamicBitrateController,
    runtime: &Arc<Mutex<GroupRuntimeState>>,
    cached_init: &mut Option<Bytes>,
    replay_init: bool,
    rx: &mut mpsc::Receiver<Bytes>,
    audio_rx: &mut Option<mpsc::Receiver<Bytes>>,
    abr_rx: &mut watch::Receiver<DynamicBitrateSettings>,
    stop_rx: &mut watch::Receiver<bool>,
    failures: &mut u32,
) -> ClassicCycleOutcome {
    let secret_refs: Vec<&str> = cfg.secrets.iter().map(String::as_str).collect();
    let (audio_addr, audio_pipe_tx, audio_bridge_task) =
        start_native_audio_bridge(cfg.input_mode).await;

    let tail = match &cfg.protocol_output {
        Some(out) => OutputTail::Protocol(out),
        None => OutputTail::Rtmp {
            flv_stdout: false,
            endpoints: &cfg.endpoints,
        },
    };
    let args = match cfg.input_mode {
        MultistreamInputMode::WebmChunks => build_webm_input_args(
            &cfg.encoder,
            &cfg.encoder_settings,
            cfg.video.fps().round() as u32,
            current_bitrate_kbps,
            tail,
            &cfg.audio_output,
        ),
        MultistreamInputMode::NativeRaw => build_native_input_args(
            &cfg.encoder,
            &cfg.encoder_settings,
            cfg.canvas_size.0,
            cfg.canvas_size.1,
            &cfg.video,
            current_bitrate_kbps,
            audio_addr.as_deref(),
            tail,
            &cfg.audio_output,
        ),
    };

    let mut cmd = Command::new(&cfg.bin);
    cmd.args(&args).stdout(Stdio::null()).kill_on_drop(true);
    configure_no_window(&mut cmd);

    let in_and_err = crate::child_pipes::Pipes {
        stdin: true,
        stdout: false,
        stderr: true,
    };
    let (mut child, pipes) = match crate::child_pipes::spawn(&mut cmd, in_and_err).await {
        Ok(c) => c,
        Err(e) => {
            if let Some(t) = audio_bridge_task {
                t.abort();
            }
            return ClassicCycleOutcome::Fatal(format!("Falha ao abrir FFmpeg: {e}"));
        }
    };

    let mut stdin = pipes.stdin;
    drop_stale_input(cfg.input_mode, rx, audio_rx);
    let stderr = pipes.stderr;
    let log_ring = Arc::new(Mutex::new(VecDeque::<String>::with_capacity(
        STDERR_RING_CAP,
    )));
    let stderr_task = stderr.map(|err_pipe| {
        spawn_stderr_reader(
            err_pipe,
            log_ring.clone(),
            runtime.clone(),
            cfg.secrets.clone(),
        )
    });

    if replay_init && cfg.input_mode == MultistreamInputMode::WebmChunks {
        if let (Some(ref init), Some(ref mut w)) = (&cached_init, &mut stdin) {
            let _ = w.write_all(init).await;
        }
    }

    let live_timer = tokio::time::sleep(Duration::from_secs(4));
    tokio::pin!(live_timer);
    let mut live_promoted = false;

    let mut abr_tick = tokio::time::interval(Duration::from_secs(1));
    abr_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    abr_tick.tick().await;

    // Enviado pelos processos anteriores deste grupo; o FFmpeg conta do zero a cada início.
    let sent_before = runtime
        .lock()
        .map(|mut rt| {
            rt.progress.total_size_bytes = 0;
            rt.progress.fps = 0.0;
            rt.bytes_sent
        })
        .unwrap_or(0);
    let write_lat_max_ms = AtomicF32::default();
    let queue_occupancy = AtomicF32::default();
    let mut last_runtime_drops: u64 = runtime
        .lock()
        .map(|rt| {
            rt.progress
                .dropped_frames
                .saturating_add(rt.dropped_input_chunks)
        })
        .unwrap_or(0);

    // Escrita no FFmpeg ao lado do laço principal: com o encoder atrasado, o áudio, o botão de
    // parar e a medição de congestionamento continuam respondendo.
    let forward_video = async {
        while let Some(chunk) = rx.recv().await {
            if cfg.input_mode == MultistreamInputMode::WebmChunks && cached_init.is_none() {
                *cached_init = Some(chunk.clone());
            }
            let Some(w) = stdin.as_mut() else {
                continue;
            };
            let started = Instant::now();
            let mut poll = tokio::time::interval(Duration::from_millis(100));
            let write = w.write_all(&chunk);
            tokio::pin!(write);
            let written = loop {
                tokio::select! {
                    biased;
                    res = &mut write => break res,
                    _ = poll.tick() => {
                        queue_occupancy.raise_to(rx.len() as f32 / rx.max_capacity().max(1) as f32);
                        write_lat_max_ms.raise_to(started.elapsed().as_secs_f32() * 1000.0);
                    }
                }
            };
            if let Err(e) = written {
                return ClassicCycleOutcome::Reconnect(redact_secrets(
                    &e.to_string(),
                    &secret_refs,
                ));
            }
            write_lat_max_ms.raise_to(started.elapsed().as_secs_f32() * 1000.0);
            if cfg.input_mode == MultistreamInputMode::WebmChunks {
                if let Ok(mut rt) = runtime.lock() {
                    rt.bytes_sent = rt.bytes_sent.saturating_add(chunk.len() as u64);
                }
            }
        }
        ClassicCycleOutcome::Stop
    };

    let supervise = async {
        loop {
            tokio::select! {
                _ = &mut live_timer, if !live_promoted => {
                    // Sem nenhum quadro codificado, o FFmpeg ainda está conectando: não é "ao vivo".
                    let flowing = cfg.input_mode == MultistreamInputMode::WebmChunks
                        || runtime.lock().is_ok_and(|rt| rt.progress.fps > 0.0);
                    if !flowing {
                        live_timer.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(1));
                        continue;
                    }
                    live_promoted = true;
                    *failures = 0;
                    if let Ok(mut rt) = runtime.lock() {
                        rt.state = "live".to_string();
                        rt.error = None;
                        rt.reconnect_attempt = 0;
                    }
                }
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break ClassicCycleOutcome::Stop;
                    }
                }
                Ok(()) = abr_rx.changed() => {
                    abr.update_settings(abr_rx.borrow().clone());
                    sync_abr_runtime(runtime, abr, &cfg.primary_dest_id, None);
                }
                _ = abr_tick.tick() => {
                    if cfg.input_mode == MultistreamInputMode::NativeRaw {
                        // Quadros crus: o que sai para a rede é o que o FFmpeg conta, não a
                        // entrada. E a fila deles cheia é encoder lento, que baixar o bitrate não
                        // resolve; aqui cada troca de bitrate derruba e refaz a conexão, então a
                        // live caía a cada poucos segundos. Sem ajuste dinâmico neste caminho.
                        if let Ok(mut rt) = runtime.lock() {
                            rt.bytes_sent = sent_before.saturating_add(rt.progress.total_size_bytes);
                        }
                        continue;
                    }
                    let (observed_kbps, total_drops) = runtime
                        .lock()
                        .map(|rt| {
                            (
                                rt.progress.bitrate_kbps,
                                rt.progress.dropped_frames.saturating_add(rt.dropped_input_chunks),
                            )
                        })
                        .unwrap_or((0, last_runtime_drops));
                    let drop_delta = total_drops.saturating_sub(last_runtime_drops);
                    last_runtime_drops = total_drops;

                    let sample = CongestionSample {
                        queue_occupancy: queue_occupancy.get().clamp(0.0, 1.0),
                        write_latency_ms: write_lat_max_ms.get(),
                        dropped_frames_delta: drop_delta,
                        observed_bitrate_kbps: observed_kbps,
                    };
                    queue_occupancy.set(0.0);
                    write_lat_max_ms.set(0.0);

                    let decision = abr.evaluate(sample, Instant::now());
                    sync_abr_runtime(runtime, abr, &cfg.primary_dest_id, None);
                    if let Some(new_kbps) = decision {
                        log::info!(
                            "[abr] ajuste de bitrate em modo FFmpeg clássico ({}): {} -> {} kbps",
                            cfg.names,
                            current_bitrate_kbps,
                            new_kbps
                        );
                        break ClassicCycleOutcome::HotSwap(new_kbps);
                    }
                }
                status = child.wait() => {
                    let reason = match status {
                        Ok(st) if st.success() => format!("A transmissão para {} encerrou.", cfg.names),
                        Ok(st) => format!("FFmpeg encerrou (código {:?})", st.code()),
                        Err(e) => e.to_string(),
                    };
                    break ClassicCycleOutcome::Reconnect(reason);
                }
            }
        }
    };
    let outcome = tokio::select! {
        outcome = supervise => outcome,
        outcome = forward_video => outcome,
        _ = forward_audio(audio_rx, &audio_pipe_tx) => ClassicCycleOutcome::Stop,
    };

    drop(stdin);
    drop(audio_pipe_tx);
    terminate_child(&mut child).await;
    if let Some(t) = stderr_task {
        let _ = t.await;
    }
    if let Some(t) = audio_bridge_task {
        t.abort();
    }

    match outcome {
        ClassicCycleOutcome::Reconnect(_) => {
            let friendly = log_ring
                .lock()
                .map(|r| explain_ffmpeg_error(&r, &cfg.names, &cfg.endpoints))
                .unwrap_or_else(|_| format!("A transmissão para {} caiu.", cfg.names));
            ClassicCycleOutcome::Reconnect(friendly)
        }
        other => other,
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_pipeline_supervisor(
    bin: String,
    encoder: String,
    encoder_settings: EncoderSettings,
    audio_output: AudioOutputSettings,
    video: VideoSettings,
    configured_bitrate_kbps: u32,
    canvas_size: (u32, u32),
    input_mode: MultistreamInputMode,
    targets: Vec<ResolvedTarget>,
    options: GroupOptions,
    runtime: Arc<Mutex<GroupRuntimeState>>,
    mut rx: mpsc::Receiver<Bytes>,
    mut audio_rx: Option<mpsc::Receiver<Bytes>>,
    mut abr_rx: watch::Receiver<DynamicBitrateSettings>,
    mut stop_rx: watch::Receiver<bool>,
) {
    let endpoints: Vec<String> = targets.iter().map(|t| t.endpoint.clone()).collect();
    // Segredos redigidos de logs: a chave crua e a versão codificada (SRT coloca a chave na URL).
    let secrets: Vec<String> = targets
        .iter()
        .flat_map(|t| {
            let encoded: String =
                url::form_urlencoded::byte_serialize(t.secret.as_bytes()).collect();
            [t.secret.clone(), encoded]
        })
        .filter(|s| !s.is_empty())
        .collect();
    let names = targets
        .iter()
        .map(|t| t.name.as_str())
        .collect::<Vec<_>>()
        .join(" + ");
    let primary_dest_id = targets.first().map(|t| t.id.clone()).unwrap_or_default();
    let codec = if targets.iter().any(|t| t.protocol == OutputProtocol::Whip) {
        AudioCodec::Opus
    } else {
        AudioCodec::Aac
    };
    for note in audio_output_notes(&audio_output, codec, AudioSink::Stream) {
        log::info!("[multistream] {note}");
    }

    let cfg = SupervisorConfig {
        bin,
        encoder,
        encoder_settings,
        audio_output,
        video,
        canvas_size,
        input_mode,
        targets,
        endpoints,
        secrets,
        names,
        primary_dest_id,
        protocol_output: options.protocol_output.clone(),
        stream_delay: options.stream_delay,
        reconnect: options.reconnect,
    };
    let policy = options.reconnect;

    let mut abr = DynamicBitrateController::new(configured_bitrate_kbps, abr_rx.borrow().clone());
    sync_abr_runtime(&runtime, &abr, &cfg.primary_dest_id, None);

    let mut current_bitrate_kbps = configured_bitrate_kbps;
    // Falhas seguidas desde a última vez em que o grupo esteve no ar.
    let mut failures: u32 = 0;
    let mut pending_delay: Option<Duration> = None;
    let mut cached_init: Option<Bytes> = None;
    let mut replay_init_next = false;
    let mut persistent_rtmp_disabled = false;
    let mut had_ever_published_persistent = false;
    let mut delay_ignored_warned = false;

    loop {
        if *stop_rx.borrow() {
            break;
        }

        // Espera entre tentativas. Parar a transmissão cancela a espera na hora.
        if let Some(delay) = pending_delay.take() {
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() { break; }
                }
            }
        }

        let settings_now = abr_rx.borrow().clone();
        abr.update_settings(settings_now.clone());

        if settings_now.enabled
            && settings_now.use_persistent_rtmp
            && !persistent_rtmp_disabled
            && cfg.protocol_output.is_none()
        {
            match run_persistent_rtmp_group(
                &cfg,
                &mut current_bitrate_kbps,
                &mut abr,
                &runtime,
                &mut cached_init,
                &mut rx,
                &mut audio_rx,
                &mut abr_rx,
                &mut stop_rx,
                &mut had_ever_published_persistent,
                &mut failures,
            )
            .await
            {
                PersistentGroupOutcome::Stopped => break,
                PersistentGroupOutcome::FallbackClassic(reason) => {
                    log::warn!(
                        "[multistream] RTMP persistente indisponível para {} ({reason}); usando FFmpeg direto com ABR.",
                        cfg.names
                    );
                    persistent_rtmp_disabled = true;
                    replay_init_next = cached_init.is_some();
                    continue;
                }
                PersistentGroupOutcome::Reconnect(reason) => {
                    if !register_failure(
                        &mut failures,
                        reason,
                        &policy,
                        &runtime,
                        &mut pending_delay,
                    ) {
                        break;
                    }
                    continue;
                }
            }
        }

        if !cfg.stream_delay.is_zero() && !delay_ignored_warned {
            delay_ignored_warned = true;
            log::warn!(
                "[multistream] atraso de {} s não aplicado a {}: vale só na publicação Zero-Disconnect (RTMP persistente).",
                cfg.stream_delay.as_secs(),
                cfg.names
            );
        }

        let cycle = run_classic_ffmpeg_cycle(
            &cfg,
            current_bitrate_kbps,
            &mut abr,
            &runtime,
            &mut cached_init,
            failures > 0 || replay_init_next,
            &mut rx,
            &mut audio_rx,
            &mut abr_rx,
            &mut stop_rx,
            &mut failures,
        )
        .await;
        replay_init_next = false;

        match cycle {
            ClassicCycleOutcome::Stop => break,
            ClassicCycleOutcome::HotSwap(new_kbps) => {
                current_bitrate_kbps = new_kbps;
                replay_init_next = true;
                failures = 0;
            }
            ClassicCycleOutcome::Fatal(err) => {
                if let Ok(mut rt) = runtime.lock() {
                    rt.state = "error".to_string();
                    rt.error = Some(err);
                }
                break;
            }
            ClassicCycleOutcome::Reconnect(friendly) => {
                if !register_failure(
                    &mut failures,
                    friendly,
                    &policy,
                    &runtime,
                    &mut pending_delay,
                ) {
                    break;
                }
                // Um servidor fora do ar no início não condena a live inteira ao modo direto (sem
                // bitrate dinâmico nem atraso): a próxima tentativa começa pela conexão persistente.
                persistent_rtmp_disabled = false;
            }
        }
    }

    if let Ok(mut rt) = runtime.lock() {
        if rt.state != "error" {
            rt.state = "idle".to_string();
            rt.reconnect_attempt = 0;
        }
    }
}

pub type SharedMultistreamEngine = Arc<AsyncMutex<MultistreamEngine>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoder_failure_is_not_blamed_on_the_stream_key() {
        let log: VecDeque<String> = [
            "[h264_nvenc @ 0x55aa] Temporal AQ not supported",
            "[vost#0:0/h264_nvenc @ 0x55bb] Error while opening encoder",
            "av_interleaved_write_frame(): Broken pipe",
        ]
        .map(String::from)
        .into();
        let text = explain_ffmpeg_error(&log, "Twitch", &[]);
        assert!(text.contains("encoder de vídeo não abriu"), "{text}");
        assert!(
            text.ends_with("Detalhe: Temporal AQ not supported"),
            "{text}"
        );
        assert!(!text.contains("chave"), "{text}");
    }

    #[test]
    fn new_engine_has_no_encoder_until_probe() {
        // A gravação só faz probe com o encoder vazio; um padrão "libx264" pulava o probe e
        // gravava com um encoder que o FFmpeg LGPL não tem ("Unknown encoder 'libx264'").
        let mut ms = MultistreamEngine::new();
        assert_eq!(ms.detected_encoder(), "");
        ms.encoder = "h264_qsv".to_string();
        ms.set_ffmpeg_path(Some("C:/outro/ffmpeg.exe".to_string()));
        assert_eq!(ms.detected_encoder(), "");
    }

    #[test]
    fn test_validate_rtmp_endpoint_security() {
        assert_eq!(
            validate_and_build_rtmp_endpoint("rtmp://live.twitch.tv/app/", "live_123_abc").unwrap(),
            "rtmp://live.twitch.tv/app/live_123_abc"
        );
        assert_eq!(
            validate_and_build_rtmp_endpoint("rtmps://a.rtmp.youtube.com/live2", "/key-xyz")
                .unwrap(),
            "rtmps://a.rtmp.youtube.com/live2/key-xyz"
        );

        assert!(validate_and_build_rtmp_endpoint("file:///C:/secret.txt", "abc").is_err());
        assert!(validate_and_build_rtmp_endpoint("http://example.com/live", "abc").is_err());
        assert!(validate_and_build_rtmp_endpoint("-y", "abc").is_err());
        assert!(validate_and_build_rtmp_endpoint("rtmp://host/app", "-flag").is_err());
        assert!(validate_and_build_rtmp_endpoint("rtmp://host/app", "key|evil").is_err());
        assert!(validate_and_build_rtmp_endpoint("rtmp://host/app", "key with space").is_err());
    }

    #[test]
    fn test_build_ffmpeg_args_tee_and_single() {
        let single = build_ffmpeg_args(
            "h264_nvenc",
            &EncoderSettings::default(),
            &["rtmp://live.twitch.tv/app/secret".to_string()],
            60,
            6000,
            &AudioOutputSettings::default(),
        );
        assert!(single.contains(&"-f".to_string()));
        assert!(single.contains(&"flv".to_string()));
        assert!(!single.contains(&"tee".to_string()));
        assert!(single.contains(&"pipe:2".to_string()));

        let multi = build_ffmpeg_args(
            "libx264",
            &EncoderSettings::default(),
            &[
                "rtmp://live.twitch.tv/app/k1".to_string(),
                "rtmps://a.rtmp.youtube.com/live2/k2".to_string(),
            ],
            60,
            6000,
            &AudioOutputSettings::default(),
        );
        let tee_pos = multi.iter().position(|a| a == "tee").expect("tee muxer");
        let tee_spec = &multi[tee_pos + 1];
        assert!(tee_spec.contains("[f=flv:onfail=ignore]rtmp\\://live.twitch.tv/app/k1"));
        assert!(tee_spec.contains("|[f=flv:onfail=ignore]rtmps\\://a.rtmp.youtube.com/live2/k2"));
        assert!(multi.contains(&"+global_header".to_string()));
    }

    #[test]
    fn test_build_ffmpeg_flv_pipe_args() {
        let args = build_ffmpeg_flv_pipe_args(
            "h264_nvenc",
            &EncoderSettings::default(),
            60,
            4500,
            &AudioOutputSettings::default(),
        );
        assert!(args.contains(&"pipe:0".to_string()));
        assert!(args.contains(&"pipe:1".to_string()));
        assert!(args.contains(&"pipe:2".to_string()));
        assert!(args.contains(&"no_duration_filesize".to_string()));
        assert!(args.contains(&"-flush_packets".to_string()));
        assert!(args.contains(&"4500k".to_string()));
        assert!(args.contains(&"9000k".to_string()));
        assert!(!args.contains(&"tee".to_string()));
    }

    #[test]
    fn test_build_ffmpeg_args_respects_encoder_settings() {
        let settings = EncoderSettings {
            kind: crate::protocol::EncoderKind::X264,
            codec: crate::protocol::EncoderCodec::Hevc,
            ..EncoderSettings::default()
        };
        let args = build_ffmpeg_args(
            "h264_nvenc",
            &settings,
            &["rtmp://live.twitch.tv/app/secret".to_string()],
            60,
            5000,
            &AudioOutputSettings::default(),
        );
        let cv = args.iter().position(|a| a == "-c:v").expect("-c:v");
        assert_eq!(args[cv + 1], "libx265");
        assert!(!args.contains(&"h264_nvenc".to_string()));
        assert!(!args.contains(&"-crf".to_string()));
        assert!(args.contains(&"5000k".to_string()));
        assert!(args.contains(&"120".to_string()));
    }

    #[test]
    fn test_build_ffmpeg_native_args() {
        let v60 = VideoSettings {
            fps_num: 60,
            ..VideoSettings::default()
        };
        let flv_args = build_ffmpeg_native_args(
            "libx264",
            &EncoderSettings::default(),
            1920,
            1080,
            &v60,
            6000,
            Some("tcp://127.0.0.1:45555"),
            true,
            &[],
            &AudioOutputSettings::default(),
        );
        assert!(flv_args.contains(&"rawvideo".to_string()));
        assert!(flv_args.contains(&"bgra".to_string()));
        assert!(flv_args.contains(&"1920x1080".to_string()));
        assert!(flv_args.contains(&"f32le".to_string()));
        assert!(flv_args.contains(&"tcp://127.0.0.1:45555".to_string()));
        assert!(flv_args.contains(&"pipe:1".to_string()));
        assert!(flv_args.contains(&"1:a:0".to_string()));
        // Vídeo e áudio carimbados pelo relógio, saída CFR e áudio reamostrado.
        let wallclock = flv_args
            .windows(2)
            .filter(|w| w[0] == "-use_wallclock_as_timestamps" && w[1] == "1")
            .count();
        assert_eq!(wallclock, 2);
        assert!(flv_args
            .windows(2)
            .any(|w| w[0] == "-fps_mode" && w[1] == "cfr"));
        assert!(flv_args
            .iter()
            .any(|a| a.contains(crate::native_recorder::AUDIO_RESAMPLE_FILTER)));

        let v30 = VideoSettings {
            base_width: 1080,
            base_height: 1920,
            output_width: 1080,
            output_height: 1920,
            ..VideoSettings::default()
        };
        let direct_args = build_ffmpeg_native_args(
            "h264_qsv",
            &EncoderSettings::default(),
            1080,
            1920,
            &v30,
            3500,
            None,
            false,
            &["rtmp://live.twitch.tv/app/key".to_string()],
            &AudioOutputSettings::default(),
        );
        assert!(direct_args.contains(&"1080x1920".to_string()));
        assert!(direct_args
            .iter()
            .any(|a| a.starts_with("anullsrc=channel_layout=stereo")));
        assert!(direct_args.contains(&"rtmp://live.twitch.tv/app/key".to_string()));
        assert!(!direct_args.contains(&"pipe:1".to_string()));
    }

    #[test]
    fn slow_encoder_does_not_lower_bitrate() {
        // Rede local perfeita, encoder atrasado (fila cheia + quadros perdidos): antes o ABR
        // derrubava 6000 -> 1500 kbps em ~12 s. Agora a amostra é só de rede.
        let mut abr = DynamicBitrateController::new(6000, DynamicBitrateSettings::default());
        let mut now = Instant::now();
        for _ in 0..12 {
            let (sample, overloaded) = split_congestion(1.0, 0.0, 2.0, 15, 6000);
            assert!(overloaded);
            assert_eq!(abr.evaluate(sample, now), None);
            now += Duration::from_secs(3);
        }
        // Upload congestionado (fila do socket cheia e escrita lenta) continua baixando.
        let mut reduced = None;
        for _ in 0..12 {
            let (sample, _) = split_congestion(0.0, 0.95, 900.0, 0, 6000);
            if let Some(k) = abr.evaluate(sample, now) {
                reduced = Some(k);
                break;
            }
            now += Duration::from_secs(3);
        }
        assert!(reduced.is_some_and(|k| k < 6000), "{reduced:?}");
    }

    #[test]
    fn static_scene_undershoot_does_not_lower_bitrate() {
        // Tela parada: o encoder gera ~400 kbps de 6000, mas o socket está em dia. Antes isso
        // contava como déficit de rede e descia até 1500 kbps, sem nunca recuperar.
        let mut abr = DynamicBitrateController::new(6000, DynamicBitrateSettings::default());
        let mut now = Instant::now();
        for _ in 0..40 {
            let (sample, overloaded) = split_congestion(0.0, 0.0, 3.0, 0, 400);
            assert!(!overloaded);
            assert_eq!(abr.evaluate(sample, now), None);
            now += Duration::from_secs(1);
        }
        // Com o socket atrasado, a vazão baixa volta a contar como rede lenta.
        let mut reduced = None;
        for _ in 0..20 {
            let (sample, _) = split_congestion(0.0, 0.5, 120.0, 0, 1500);
            if let Some(k) = abr.evaluate(sample, now) {
                reduced = Some(k);
                break;
            }
            now += Duration::from_secs(1);
        }
        assert!(reduced.is_some_and(|k| k < 6000), "{reduced:?}");
    }

    #[test]
    fn vertical_group_gets_vertical_output() {
        let h = VideoSettings {
            base_width: 1920,
            base_height: 1080,
            output_width: 1920,
            output_height: 1080,
            ..VideoSettings::default()
        };
        let v = video_for_orientation(&h, CanvasOrientation::Vertical, (1080, 1920));
        assert_eq!((v.base_width, v.base_height), (1080, 1920));
        assert_eq!((v.output_width, v.output_height), (1080, 1920));
        // Saída reduzida (720p) vale para o vertical também: 720x1280.
        let h720 = VideoSettings {
            output_width: 1280,
            output_height: 720,
            ..h.clone()
        };
        let v720 = video_for_orientation(&h720, CanvasOrientation::Vertical, (1080, 1920));
        assert_eq!((v720.output_width, v720.output_height), (720, 1280));
        // Horizontal não muda.
        let same = video_for_orientation(&h720, CanvasOrientation::Horizontal, (1920, 1080));
        assert_eq!((same.output_width, same.output_height), (1280, 720));
        // Os argumentos do grupo vertical escalam para 1080x1920, não para 1920x1080.
        let args = build_ffmpeg_native_args(
            "h264_qsv",
            &EncoderSettings::default(),
            1080,
            1920,
            &v,
            3500,
            None,
            false,
            &["rtmp://127.0.0.1/live/v".to_string()],
            &AudioOutputSettings::default(),
        );
        let vf = args
            .windows(2)
            .find(|w| w[0] == "-vf")
            .map(|w| w[1].clone())
            .unwrap_or_default();
        assert!(vf.contains("scale=1080:1920"), "{vf}");
        assert!(!vf.contains("scale=1920:1080"), "{vf}");
    }

    #[tokio::test]
    async fn test_abr_telemetry_aggregation_and_summary() {
        let mut engine = MultistreamEngine::new();
        assert_eq!(engine.abr_summary(), (false, 0, 0.0));
        assert!(engine.abr_telemetry().is_empty());

        let mut abr_cfg = DynamicBitrateSettings::default();
        abr_cfg.min_bitrate_kbps = 1200;
        engine.set_dynamic_bitrate(abr_cfg.clone());
        assert_eq!(engine.dynamic_bitrate().min_bitrate_kbps, 1200);

        let rt_h = Arc::new(Mutex::new(GroupRuntimeState {
            dest_ids: vec!["twitch".to_string(), "youtube".to_string()],
            orientation: CanvasOrientation::Horizontal,
            state: "live".to_string(),
            started_at: Some(Instant::now()),
            bytes_sent: 100_000,
            dropped_input_chunks: 0,
            progress: FfmpegProgress::default(),
            abr: AbrDestinationTelemetry {
                id: "twitch".to_string(),
                configured_bitrate_kbps: 6000,
                current_bitrate_kbps: 4500,
                observed_bitrate_kbps: 4480,
                congestion_level: 0.62,
                write_latency_ms: 195.0,
                adjustments: 1,
                state: "congested".to_string(),
            },
            error: None,
            reconnect_attempt: 0,
            reconnect_max: 0,
            down: HashMap::new(),
        }));
        let rt_v = Arc::new(Mutex::new(GroupRuntimeState {
            dest_ids: vec!["tiktok".to_string()],
            orientation: CanvasOrientation::Vertical,
            state: "live".to_string(),
            started_at: Some(Instant::now()),
            bytes_sent: 50_000,
            dropped_input_chunks: 0,
            progress: FfmpegProgress::default(),
            abr: AbrDestinationTelemetry {
                id: "tiktok".to_string(),
                configured_bitrate_kbps: 3000,
                current_bitrate_kbps: 3000,
                observed_bitrate_kbps: 2990,
                congestion_level: 0.15,
                write_latency_ms: 22.0,
                adjustments: 0,
                state: "nominal".to_string(),
            },
            error: None,
            reconnect_attempt: 0,
            reconnect_max: 0,
            down: HashMap::new(),
        }));

        let (tx1, _rx1) = mpsc::channel(4);
        let (tx2, _rx2) = mpsc::channel(4);
        let (abr_tx1, _abr_rx1) = watch::channel(abr_cfg.clone());
        let (abr_tx2, _abr_rx2) = watch::channel(abr_cfg);
        let (stop_tx1, _stop_rx1) = watch::channel(false);
        let (stop_tx2, _stop_rx2) = watch::channel(false);

        engine.groups.push(PipelineGroup {
            orientation: CanvasOrientation::Horizontal,
            input_mode: MultistreamInputMode::WebmChunks,
            canvas_size: DEFAULT_CANVAS_H,
            tx: tx1,
            audio_tx: None,
            abr_settings_tx: abr_tx1,
            stop_tx: stop_tx1,
            task: tokio::spawn(async {}),
            runtime: rt_h,
        });
        engine.groups.push(PipelineGroup {
            orientation: CanvasOrientation::Vertical,
            input_mode: MultistreamInputMode::NativeRaw,
            canvas_size: DEFAULT_CANVAS_V,
            tx: tx2,
            audio_tx: None,
            abr_settings_tx: abr_tx2,
            stop_tx: stop_tx2,
            task: tokio::spawn(async {}),
            runtime: rt_v,
        });
        engine.active = true;

        let telemetry = engine.abr_telemetry();
        assert_eq!(telemetry.len(), 3);
        let ids: Vec<&str> = telemetry.iter().map(|t| t.id.as_str()).collect();
        assert!(ids.contains(&"twitch"));
        assert!(ids.contains(&"youtube"));
        assert!(ids.contains(&"tiktok"));

        let (abr_active, target_kbps, max_cong) = engine.abr_summary();
        assert!(abr_active);
        assert_eq!(target_kbps, 7500);
        assert!((max_cong - 0.62).abs() < 0.001);

        // Desabilitar ABR mantém target_kbps visível mas marca abr_active = false
        let mut disabled = engine.dynamic_bitrate().clone();
        disabled.enabled = false;
        engine.set_dynamic_bitrate(disabled);
        let (abr_active_off, target_off, _) = engine.abr_summary();
        assert!(!abr_active_off);
        assert_eq!(target_off, 7500);
    }

    #[test]
    fn test_parse_progress_line() {
        let mut prog = FfmpegProgress::default();
        assert!(parse_progress_line("fps=59.94", &mut prog));
        assert!(parse_progress_line("bitrate=6120.5kbits/s", &mut prog));
        assert!(parse_progress_line("drop_frames=3", &mut prog));
        assert!(parse_progress_line("total_size=1048576", &mut prog));
        assert!(parse_progress_line("progress=continue", &mut prog));
        assert!(!parse_progress_line(
            "[flv @ 0x1] Connection reset",
            &mut prog
        ));

        assert!((prog.fps - 59.94).abs() < 0.01);
        assert_eq!(prog.bitrate_kbps, 6121);
        assert_eq!(prog.dropped_frames, 3);
        assert_eq!(prog.total_size_bytes, 1_048_576);
    }

    #[test]
    fn test_redact_secrets() {
        let msg = "Error opening rtmp://live.twitch.tv/app/live_999_secretkey: I/O error";
        let safe = redact_secrets(msg, &["live_999_secretkey"]);
        assert!(!safe.contains("live_999_secretkey"));
        assert!(safe.contains("••••"));
    }

    #[test]
    fn test_bundled_ffmpeg_candidates_per_os() {
        let win =
            bundled_ffmpeg_candidates(Path::new("C:/Apps/PrismCast/prismcast.exe"), "windows");
        assert_eq!(win.len(), 1);
        assert_eq!(win[0].file_name().unwrap(), "ffmpeg.exe");
        assert_eq!(win[0].parent().unwrap(), Path::new("C:/Apps/PrismCast"));

        let mac = bundled_ffmpeg_candidates(
            Path::new("/Applications/PrismCast.app/Contents/MacOS/prismcast"),
            "macos",
        );
        assert_eq!(mac.len(), 2);
        assert_eq!(mac[0].file_name().unwrap(), "ffmpeg");
        assert!(mac[1].ends_with("Contents/MacOS/../Resources/ffmpeg"));

        let linux = bundled_ffmpeg_candidates(Path::new("/opt/prismcast/bin/prismcast"), "linux");
        assert_eq!(linux.len(), 2);
        assert!(linux[0].ends_with("opt/prismcast/bin/ffmpeg"));
        assert!(linux[1].ends_with("opt/prismcast/bin/../lib/prismcast/ffmpeg"));

        // Caminho sem diretório pai não produz candidatos.
        assert!(bundled_ffmpeg_candidates(Path::new("/"), "linux").is_empty());
    }

    #[test]
    fn embedded_ffmpeg_only_replaces_path_fallback() {
        let emb = || Some(std::path::PathBuf::from("/data/PrismCast/ffmpeg/ffmpeg"));
        assert_eq!(
            prefer_embedded("ffmpeg".into(), emb),
            "/data/PrismCast/ffmpeg/ffmpeg"
        );
        assert_eq!(
            prefer_embedded("/custom/ffmpeg".into(), emb),
            "/custom/ffmpeg"
        );
        assert_eq!(prefer_embedded("ffmpeg".into(), || None), "ffmpeg");
        let mut called = false;
        let _ = prefer_embedded("/opt/ffmpeg".into(), || {
            called = true;
            None
        });
        assert!(!called, "não deve extrair quando já há um binário melhor");
    }

    #[test]
    fn test_resolve_ffmpeg_bin_order() {
        // Caminho customizado sempre vence, inclusive com espaços ao redor.
        assert_eq!(
            resolve_ffmpeg_bin_with(Some("  /custom/ffmpeg  "), None, "linux"),
            "/custom/ffmpeg"
        );
        // Sem exe conhecido e sem custom: cai no PATH.
        assert_eq!(
            resolve_ffmpeg_bin_with(Some("   "), None, "linux"),
            "ffmpeg"
        );
        assert_eq!(resolve_ffmpeg_bin_with(None, None, "windows"), "ffmpeg");

        // Binário empacotado ao lado do executável é preferido ao PATH.
        let dir =
            std::env::temp_dir().join(format!("prismcast-ffmpeg-test-{}", uuid::Uuid::new_v4()));
        let bin_dir = dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join("prismcast");
        assert_eq!(resolve_ffmpeg_bin_with(None, Some(&exe), "linux"), "ffmpeg");
        let bundled = bin_dir.join("ffmpeg");
        std::fs::write(&bundled, b"").unwrap();
        assert_eq!(
            resolve_ffmpeg_bin_with(None, Some(&exe), "linux"),
            bundled.to_string_lossy()
        );
        // Custom continua vencendo o empacotado.
        assert_eq!(
            resolve_ffmpeg_bin_with(Some("/x/ffmpeg"), Some(&exe), "linux"),
            "/x/ffmpeg"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn reconnect_policy(enabled: bool, delay_secs: u64, max: u32) -> ReconnectPolicy {
        ReconnectPolicy {
            enabled,
            delay: Duration::from_secs(delay_secs),
            max_retries: max,
        }
    }

    #[test]
    fn reconnect_disabled_gives_up_on_first_failure() {
        let p = reconnect_policy(false, 10, 20);
        assert_eq!(
            reconnect_decision(&p, 1),
            ReconnectDecision::GiveUp { attempts: 0 }
        );
    }

    #[test]
    fn reconnect_retries_up_to_the_limit_then_gives_up() {
        let p = reconnect_policy(true, 7, 3);
        for n in 1..=3 {
            assert_eq!(
                reconnect_decision(&p, n),
                ReconnectDecision::Retry {
                    attempt: n,
                    delay: Duration::from_secs(7)
                }
            );
        }
        assert_eq!(
            reconnect_decision(&p, 4),
            ReconnectDecision::GiveUp { attempts: 3 }
        );
    }

    #[test]
    fn reconnect_without_limit_never_gives_up() {
        let p = reconnect_policy(true, 1, 0);
        assert!(matches!(
            reconnect_decision(&p, 10_000),
            ReconnectDecision::Retry {
                attempt: 10_000,
                ..
            }
        ));
    }

    #[test]
    fn reconnect_policy_maps_network_settings() {
        let p = ReconnectPolicy::from_settings(&NetworkSettings::default());
        assert!(p.enabled);
        assert_eq!(p.delay, Duration::from_secs(10));
        assert_eq!(p.max_retries, 20);
        let zero = NetworkSettings {
            reconnect_delay_sec: 0,
            ..NetworkSettings::default()
        };
        assert_eq!(
            ReconnectPolicy::from_settings(&zero).delay,
            Duration::from_secs(1)
        );
    }

    #[test]
    fn reconnect_label_shows_attempt_and_limit() {
        assert_eq!(reconnect_label(2, 20), "Reconectando (tentativa 2 de 20)…");
        assert_eq!(
            reconnect_label(5, 0),
            "Reconectando (tentativa 5, sem limite)…"
        );
    }

    #[test]
    fn delay_queue_releases_in_order_once_delay_has_passed() {
        let t0 = Instant::now();
        let mut q = DelayQueue::new(Duration::from_secs(10), 1024);
        assert!(q.push(t0, 1u32, 100).is_empty());
        assert!(q.push(t0 + Duration::from_secs(2), 2u32, 100).is_empty());
        assert_eq!(q.len(), 2);
        assert_eq!(q.buffered_bytes(), 200);
        assert_eq!(q.next_release(), Some(t0 + Duration::from_secs(10)));

        assert_eq!(q.pop_ready(t0 + Duration::from_secs(9)), None);
        assert_eq!(q.pop_ready(t0 + Duration::from_secs(10)), Some(1));
        assert_eq!(q.pop_ready(t0 + Duration::from_secs(11)), None);
        assert_eq!(q.pop_ready(t0 + Duration::from_secs(12)), Some(2));
        assert!(q.is_empty());
        assert_eq!(q.buffered_bytes(), 0);
        assert_eq!(q.next_release(), None);
    }

    #[test]
    fn delay_queue_zero_delay_is_immediate() {
        let t0 = Instant::now();
        let mut q = DelayQueue::new(Duration::ZERO, 1024);
        assert!(q.push(t0, "a", 10).is_empty());
        assert_eq!(q.pop_ready(t0), Some("a"));
    }

    #[test]
    fn delay_queue_releases_oldest_early_when_memory_cap_is_hit() {
        let t0 = Instant::now();
        let mut q = DelayQueue::new(Duration::from_secs(600), 250);
        assert!(q.push(t0, 1u32, 100).is_empty());
        assert!(q.push(t0, 2u32, 100).is_empty());
        // 300 bytes > 250: sai a mais antiga, na ordem certa, sem perder nenhuma.
        assert_eq!(q.push(t0, 3u32, 100), vec![1]);
        assert_eq!(q.buffered_bytes(), 200);
        assert_eq!(q.drain_all(), vec![2, 3]);
        assert_eq!(q.buffered_bytes(), 0);
    }

    #[test]
    fn delay_queue_never_drops_the_only_item_even_if_it_is_huge() {
        let t0 = Instant::now();
        let mut q = DelayQueue::new(Duration::from_secs(5), 10);
        assert!(q.push(t0, 9u32, 500).is_empty());
        assert_eq!(q.len(), 1);
    }

    #[test]
    fn endpoint_rtmp_keeps_existing_validation() {
        let built = build_endpoint("rtmps://a.rtmp.youtube.com/live2", "key-1").unwrap();
        assert_eq!(built.protocol, OutputProtocol::Rtmp);
        assert_eq!(built.url, "rtmps://a.rtmp.youtube.com/live2/key-1");
        assert!(built.token.is_none());
        assert!(build_endpoint("rtmp://host/app", "").is_err());
    }

    #[test]
    fn endpoint_srt_puts_key_in_url_encoded_streamid() {
        let built = build_endpoint("srt://ingest.example.com:9000", "abc-123_x").unwrap();
        assert_eq!(built.protocol, OutputProtocol::Srt);
        assert_eq!(
            built.url,
            "srt://ingest.example.com:9000?streamid=abc-123_x"
        );
        assert!(built.token.is_none());

        let special = build_endpoint("srt://h:9000", "a&b=c").unwrap();
        assert_eq!(special.url, "srt://h:9000?streamid=a%26b%3Dc");
    }

    #[test]
    fn endpoint_srt_appends_streamid_to_existing_query_and_allows_no_key() {
        let built = build_endpoint("srt://h:9000?latency=200", "k").unwrap();
        assert_eq!(built.url, "srt://h:9000?latency=200&streamid=k");
        let no_key = build_endpoint("srt://h:9000", "").unwrap();
        assert_eq!(no_key.url, "srt://h:9000");
    }

    #[test]
    fn endpoint_srt_rejects_malformed_urls() {
        assert!(build_endpoint("srt://", "k").is_err());
        assert!(build_endpoint("srt://host-without-port", "k").is_err());
        assert!(build_endpoint("srt://h:9000?streamid=x", "k").is_err());
        assert!(build_endpoint("srt://h:9000", "has space").is_err());
        assert!(build_endpoint("srt://h:9000", "-flag").is_err());
        assert!(build_endpoint("-srt://h:9000", "k").is_err());
    }

    #[test]
    fn endpoint_whip_maps_schemes_to_https_and_keeps_token_out_of_url() {
        let whip = build_endpoint("whip://example.com/whip/abc", "tok").unwrap();
        assert_eq!(whip.protocol, OutputProtocol::Whip);
        assert_eq!(whip.url, "https://example.com/whip/abc");
        assert_eq!(whip.token.as_deref(), Some("tok"));
        assert!(!whip.url.contains("tok"));

        let whips = build_endpoint("whips://example.com/whip", "").unwrap();
        assert_eq!(whips.url, "https://example.com/whip");
        assert!(whips.token.is_none());

        let https = build_endpoint("https://example.com/whip/x", "t").unwrap();
        assert_eq!(https.url, "https://example.com/whip/x");
    }

    #[test]
    fn endpoint_whip_rejects_plain_http_and_bad_urls_without_leaking_token() {
        let err = build_endpoint("http://example.com/whip", "SEGREDO123").unwrap_err();
        assert!(err.contains("HTTPS"));
        assert!(!err.contains("SEGREDO123"));
        assert!(build_endpoint("whip://", "t").is_err());
        assert!(build_endpoint("https://", "t").is_err());
        assert!(build_endpoint("whip://example.com/w", "bad token").is_err());
    }

    #[test]
    fn endpoint_errors_redact_the_key() {
        let err = build_endpoint("srt://h:9000?streamid=x", "KEY-SECRETO").unwrap_err();
        assert!(!err.contains("KEY-SECRETO"));
    }

    #[test]
    fn protocol_detection_and_badges() {
        assert_eq!(
            output_protocol_for_server("rtmp://a/b"),
            OutputProtocol::Rtmp
        );
        assert_eq!(output_protocol_for_server("SRT://h:1"), OutputProtocol::Srt);
        assert_eq!(
            output_protocol_for_server("whip://h/w"),
            OutputProtocol::Whip
        );
        assert!(key_required("rtmps://a/b"));
        assert!(!key_required("srt://h:9000"));
        assert!(!key_required("whip://h/w"));
        assert_eq!(destination_protocol_badge("rtmp://a/b"), None);
        assert_eq!(destination_protocol_badge("srt://h:9000"), Some("SRT"));
        assert_eq!(destination_protocol_badge("https://h/w"), Some("WHIP"));
    }

    #[test]
    fn muxer_listing_is_parsed_by_name_and_flag() {
        let listing = "File formats:\n D. = Demuxing supported\n .E = Muxing supported\n --\n E  mpegts           MPEG-TS (MPEG-2 Transport Stream)\n E  whip             WHIP ingestion\n D  srt              SubRip subtitle\n";
        assert!(muxer_list_contains(listing, "whip"));
        assert!(muxer_list_contains(listing, "mpegts"));
        assert!(!muxer_list_contains(listing, "srt"));
        assert!(!muxer_list_contains("", "whip"));
    }

    #[test]
    fn srt_protocol_args_use_mpegts_and_whip_uses_opus_and_token() {
        let srt = ProtocolOutput {
            protocol: OutputProtocol::Srt,
            url: "srt://h:9000?streamid=k".to_string(),
            token: None,
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            30,
            3000,
            &srt,
            &AudioOutputSettings::default(),
        );
        let f = args.iter().rposition(|a| a == "-f").expect("-f");
        assert_eq!(args[f + 1], "mpegts");
        assert_eq!(args[f + 2], "srt://h:9000?streamid=k");
        assert!(!args.contains(&"flv".to_string()));
        assert!(args.contains(&"aac".to_string()));

        let whip = ProtocolOutput {
            protocol: OutputProtocol::Whip,
            url: "https://h/whip".to_string(),
            token: Some("tok".to_string()),
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            30,
            3000,
            &whip,
            &AudioOutputSettings::default(),
        );
        let f = args.iter().rposition(|a| a == "whip").expect("muxer whip");
        assert_eq!(args[f - 1], "-f");
        assert_eq!(args[f + 1], "https://h/whip");
        let auth = args
            .iter()
            .position(|a| a == "-authorization")
            .expect("token");
        assert_eq!(args[auth + 1], "tok");
        assert!(args.contains(&"libopus".to_string()));
        assert!(!args.contains(&"aac".to_string()));
    }

    #[test]
    fn libsrt_missing_gets_a_plain_message() {
        let mut log = VecDeque::new();
        log.push_back("srt://h:9000?streamid=k: Protocol not found".to_string());
        let msg = explain_ffmpeg_error(&log, "Canal", &["srt://h:9000?streamid=k".to_string()]);
        assert!(msg.contains("libsrt"));
    }

    #[test]
    fn endpoint_rist_puts_key_in_secret_and_allows_no_key() {
        let built = build_endpoint("rist://ingest.example.com:5000", "segredo-123").unwrap();
        assert_eq!(built.protocol, OutputProtocol::Rist);
        assert_eq!(
            built.url,
            "rist://ingest.example.com:5000?secret=segredo-123"
        );
        assert_eq!(built.token, None);
        let open = build_endpoint("rist://h:5000", "").unwrap();
        assert_eq!(open.url, "rist://h:5000");
        let encoded = build_endpoint("rist://h:5000", "a&b=c").unwrap();
        assert_eq!(encoded.url, "rist://h:5000?secret=a%26b%3Dc");
    }

    #[test]
    fn endpoint_rist_rejects_malformed_urls_and_redacts_key() {
        assert!(build_endpoint("rist://", "k").is_err());
        assert!(build_endpoint("rist://host-without-port", "k").is_err());
        assert!(build_endpoint("rist://h:5000?secret=x", "k").is_err());
        assert!(build_endpoint("rist://h:5000", "has space").is_err());
        assert!(build_endpoint("rist://h:5000", "-flag").is_err());
        let err = build_endpoint("rist://h:5000?secret=x", "KEY-RIST").unwrap_err();
        assert!(!err.contains("KEY-RIST"));
    }

    #[cfg(not(windows))]
    #[test]
    fn endpoint_hls_file_takes_only_an_absolute_folder() {
        let built = build_endpoint("hls+file:///var/www/live", "").unwrap();
        assert_eq!(built.protocol, OutputProtocol::HlsFile);
        assert_eq!(built.url, "/var/www/live/");
        assert_eq!(built.token, None);
        assert_eq!(
            build_endpoint("hls+file:///var/www/live/", "").unwrap().url,
            "/var/www/live/"
        );
        // Caminho de Windows não é absoluto no Unix.
        assert!(build_endpoint("hls+file:///C:/live", "").is_ok_and(|b| b.url == "/C:/live/"));
        assert!(build_endpoint("hls+file://relativa/pasta", "").is_err());
        assert!(build_endpoint("hls+file://", "").is_err());
        assert!(build_endpoint("hls+file:///tmp/100%/x", "").is_err());
        assert!(build_endpoint("hls+file:///tmp/a\nb", "").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn endpoint_hls_file_takes_only_an_absolute_folder() {
        let built = build_endpoint("hls+file:///C:/www/live", "").unwrap();
        assert_eq!(built.protocol, OutputProtocol::HlsFile);
        assert_eq!(built.url, "C:/www/live/");
        assert_eq!(built.token, None);
        assert_eq!(
            build_endpoint("hls+file://C:\\www\\live\\", "")
                .unwrap()
                .url,
            "C:\\www\\live/"
        );
        assert!(build_endpoint("hls+file:///var/www/live", "").is_err());
        assert!(build_endpoint("hls+file://relativa/pasta", "").is_err());
        assert!(build_endpoint("hls+file://", "").is_err());
        assert!(build_endpoint("hls+file:///C:/100%/x", "").is_err());
    }

    #[test]
    fn hls_drive_prefix_detection() {
        assert!(has_drive_prefix("C:/x"));
        assert!(has_drive_prefix("d:\\x"));
        assert!(!has_drive_prefix("/var"));
        assert!(!has_drive_prefix("C:"));
        assert!(!has_drive_prefix("1:/x"));
    }

    #[test]
    fn endpoint_hls_https_adds_trailing_slash_and_bearer_token() {
        let built = build_endpoint("hls+https://cdn.example.com/live/canal1", "tok-1").unwrap();
        assert_eq!(built.protocol, OutputProtocol::HlsHttps);
        assert_eq!(built.url, "https://cdn.example.com/live/canal1/");
        assert_eq!(built.token.as_deref(), Some("tok-1"));
        let open = build_endpoint("hls+https://cdn.example.com/live/", "").unwrap();
        assert_eq!(open.url, "https://cdn.example.com/live/");
        assert_eq!(open.token, None);
    }

    #[test]
    fn endpoint_hls_https_rejects_bad_urls_and_redacts_token() {
        let err = build_endpoint("hls+http://h/live", "SEGREDO-HLS").unwrap_err();
        assert!(err.contains("HTTPS"));
        assert!(!err.contains("SEGREDO-HLS"));
        assert!(build_endpoint("hls+https://", "t").is_err());
        assert!(build_endpoint("hls+https://h/live?x=1", "t").is_err());
        assert!(build_endpoint("hls+https://h/live", "bad token").is_err());
        assert!(build_endpoint("hls+ftp://h/live", "t").is_err());
    }

    #[test]
    fn protocol_detection_and_badges_for_rist_and_hls() {
        assert_eq!(
            output_protocol_for_server("RIST://h:5000"),
            OutputProtocol::Rist
        );
        assert_eq!(
            output_protocol_for_server("hls+file:///x"),
            OutputProtocol::HlsFile
        );
        assert_eq!(
            output_protocol_for_server("hls+https://h/x"),
            OutputProtocol::HlsHttps
        );
        assert!(!key_required("rist://h:5000"));
        assert!(!key_required("hls+https://h/x"));
        assert_eq!(destination_protocol_badge("rist://h:5000"), Some("RIST"));
        assert_eq!(destination_protocol_badge("hls+file:///x"), Some("HLS"));
        assert_eq!(destination_protocol_badge("hls+https://h/x"), Some("HLS"));
    }

    #[test]
    fn protocols_listing_is_read_from_the_output_section() {
        let listing =
            "Supported file protocols:\nInput:   rist   srt   tcp\nOutput:  rist   srt   tcp\n";
        assert!(protocols_listing_has_output(listing, "rist"));
        let input_only = "Supported file protocols:\nInput:   rist\nOutput:  srt\n";
        assert!(!protocols_listing_has_output(input_only, "rist"));
        assert!(!protocols_listing_has_output("", "rist"));
    }

    #[test]
    fn rist_protocol_args_use_mpegts_with_encryption_by_key_length() {
        let open = ProtocolOutput {
            protocol: OutputProtocol::Rist,
            url: "rist://h:5000".to_string(),
            token: None,
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            30,
            3000,
            &open,
            &AudioOutputSettings::default(),
        );
        let f = args.iter().rposition(|a| a == "-f").expect("-f");
        assert_eq!(args[f + 1], "mpegts");
        assert_eq!(args[f + 2], "rist://h:5000");
        assert!(!args.contains(&"-encryption".to_string()));

        let short = ProtocolOutput {
            protocol: OutputProtocol::Rist,
            url: "rist://h:5000?secret=abc12345".to_string(),
            token: None,
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            30,
            3000,
            &short,
            &AudioOutputSettings::default(),
        );
        let e = args
            .iter()
            .position(|a| a == "-encryption")
            .expect("-encryption");
        assert_eq!(args[e + 1], "128");

        let long = ProtocolOutput {
            protocol: OutputProtocol::Rist,
            url: "rist://h:5000?secret=0123456789012345678901234567890123".to_string(),
            token: None,
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            30,
            3000,
            &long,
            &AudioOutputSettings::default(),
        );
        let e = args
            .iter()
            .position(|a| a == "-encryption")
            .expect("-encryption");
        assert_eq!(args[e + 1], "256");
    }

    #[test]
    fn hls_protocol_args_for_file_and_https() {
        let file = ProtocolOutput {
            protocol: OutputProtocol::HlsFile,
            url: "/tmp/live/".to_string(),
            token: None,
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            30,
            3000,
            &file,
            &AudioOutputSettings::default(),
        );
        let f = args.iter().rposition(|a| a == "hls").expect("muxer hls");
        assert_eq!(args[f - 1], "-f");
        assert!(args.contains(&"/tmp/live/seg_%05d.ts".to_string()));
        assert_eq!(
            args.last().map(String::as_str),
            Some("/tmp/live/index.m3u8")
        );
        assert!(!args.contains(&"-method".to_string()));
        assert!(!args.contains(&"-headers".to_string()));

        let https = ProtocolOutput {
            protocol: OutputProtocol::HlsHttps,
            url: "https://cdn.example.com/live/".to_string(),
            token: Some("tok".to_string()),
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            30,
            3000,
            &https,
            &AudioOutputSettings::default(),
        );
        let h = args.iter().position(|a| a == "-headers").expect("-headers");
        assert_eq!(args[h + 1], "Authorization: Bearer tok\r\n");
        let m = args.iter().position(|a| a == "-method").expect("-method");
        assert_eq!(args[m + 1], "PUT");
        let p = args
            .iter()
            .position(|a| a == "-http_persistent")
            .expect("persistente");
        assert_eq!(args[p + 1], "1");
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://cdn.example.com/live/index.m3u8")
        );
    }

    /// Envia um vídeo de teste ao SRT local (listener do próprio FFmpeg). Pula sem libsrt/libx264.
    #[test]
    fn srt_destination_streams_to_local_listener() {
        let bin = resolve_ffmpeg_bin(None);
        let run = |args: &[&str]| {
            std::process::Command::new(&bin)
                .args(args)
                .stdin(Stdio::null())
                .output()
        };
        let Ok(protocols) = run(&["-hide_banner", "-protocols"]) else {
            eprintln!("teste SRT pulado: ffmpeg indisponível");
            return;
        };
        let protocol_text = String::from_utf8_lossy(&protocols.stdout).to_string();
        let has_srt = protocol_text.lines().any(|l| l.trim() == "srt");
        let has_x264 = run(&["-hide_banner", "-encoders"])
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("libx264"))
            .unwrap_or(false);
        if !has_srt || !has_x264 {
            eprintln!("teste SRT pulado: ffmpeg sem libsrt ou libx264");
            return;
        }

        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .and_then(|s| s.local_addr())
            .map(|a| a.port())
            .expect("porta livre");

        // Fonte: 1 s de vídeo em Matroska (formato de entrada de `pipe:0` no modo WebM).
        let source = run(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x240:rate=25",
            "-t",
            "1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "matroska",
            "-",
        ])
        .expect("gerar fonte");
        assert!(source.status.success() && !source.stdout.is_empty());

        // Receptor SRT: aceita uma conexão e grava o que chega. O fim do fluxo sai com erro de I/O,
        // então o código de saída não é checado: o que vale é o arquivo recebido.
        let out_path = std::env::temp_dir().join(format!("prismcast-srt-{port}.ts"));
        let _ = std::fs::remove_file(&out_path);
        let mut listener = std::process::Command::new(&bin)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                &format!("srt://127.0.0.1:{port}?mode=listener"),
                "-c",
                "copy",
                "-t",
                "5",
                "-f",
                "mpegts",
            ])
            .arg(&out_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("listener");
        std::thread::sleep(Duration::from_millis(800));

        let out = ProtocolOutput {
            protocol: OutputProtocol::Srt,
            url: format!("srt://127.0.0.1:{port}?streamid=teste"),
            token: None,
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            25,
            1000,
            &out,
            &AudioOutputSettings::default(),
        );
        // `-re` só no teste: mantém a conexão aberta tempo suficiente para o receptor fazer o probe.
        let mut sender = std::process::Command::new(&bin)
            .arg("-re")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sender");
        {
            use std::io::Write;
            let mut stdin = sender.stdin.take().expect("stdin");
            stdin.write_all(&source.stdout).expect("enviar fonte");
        }
        let sent = sender.wait_with_output().expect("aguardar envio");
        let _ = listener.wait();
        assert!(
            sent.status.success(),
            "envio SRT falhou: {}",
            String::from_utf8_lossy(&sent.stderr)
        );
        let received = std::fs::read(&out_path).unwrap_or_default();
        let _ = std::fs::remove_file(&out_path);
        // Pacotes MPEG-TS começam com o byte de sincronia 0x47 e chegam em múltiplos de 188 bytes.
        assert!(
            received.len() >= 188 && received[0] == 0x47,
            "receptor SRT não recebeu MPEG-TS ({} bytes)",
            received.len()
        );
    }

    /// Pasta temporária única para um teste de HLS.
    fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("prismcast-{tag}-{}-{nanos}", std::process::id()))
    }

    /// Grava 3 s de HLS numa pasta temporária: deve sair `index.m3u8` e ao menos um `.ts`.
    /// Pula sem libx264 (o muxer `hls` é nativo do FFmpeg).
    #[test]
    fn hls_file_destination_writes_playlist_and_segments() {
        let bin = resolve_ffmpeg_bin(None);
        let run = |args: &[&str]| {
            std::process::Command::new(&bin)
                .args(args)
                .stdin(Stdio::null())
                .output()
        };
        let has_x264 = run(&["-hide_banner", "-encoders"])
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("libx264"))
            .unwrap_or(false);
        if !has_x264 {
            eprintln!("teste HLS pulado: ffmpeg indisponível ou sem libx264");
            return;
        }

        let dir = unique_temp_dir("hls");
        let built = build_endpoint(&format!("hls+file://{}", dir.display()), "")
            .expect("endpoint HLS de arquivo");

        // Fonte: 3 s de vídeo em Matroska pelo stdin, como no modo WebM.
        let source = run(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x240:rate=25",
            "-t",
            "3",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "matroska",
            "-",
        ])
        .expect("gerar fonte");
        assert!(source.status.success() && !source.stdout.is_empty());

        // A pasta é criada pela partida do grupo; aqui é criada à mão, como ela faria.
        std::fs::create_dir_all(&dir).expect("pasta HLS");
        let out = ProtocolOutput {
            protocol: built.protocol,
            url: built.url,
            token: built.token,
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            25,
            1000,
            &out,
            &AudioOutputSettings::default(),
        );
        let mut sender = std::process::Command::new(&bin)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sender HLS");
        {
            use std::io::Write;
            let mut stdin = sender.stdin.take().expect("stdin");
            stdin.write_all(&source.stdout).expect("enviar fonte");
        }
        let sent = sender.wait_with_output().expect("aguardar HLS");

        let playlist = std::fs::read_to_string(dir.join("index.m3u8")).unwrap_or_default();
        let segments = std::fs::read_dir(&dir)
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".ts"))
                    .count()
            })
            .unwrap_or(0);
        let _ = std::fs::remove_dir_all(&dir);

        assert!(
            sent.status.success(),
            "gravação HLS falhou: {}",
            String::from_utf8_lossy(&sent.stderr)
        );
        assert!(playlist.starts_with("#EXTM3U"), "playlist HLS ausente");
        assert!(segments >= 1, "nenhum segmento .ts gravado");
    }

    /// Envia um vídeo ao listener RIST local (`rist://@127.0.0.1`). Pula sem librist/libx264.
    /// Ignorado por padrão: no FFmpeg 6.1 com librist 0.2.10 deste ambiente, o handshake RIST
    /// completa, mas o listener recebe no máximo um pacote antes de dar timeout e não grava bytes.
    /// Investigar com `cargo test rist_destination -- --ignored`.
    #[test]
    #[ignore = "librist no FFmpeg 6.1 deste ambiente não entrega dados no loopback; ver comentário"]
    fn rist_destination_streams_to_local_listener() {
        let bin = resolve_ffmpeg_bin(None);
        let run = |args: &[&str]| {
            std::process::Command::new(&bin)
                .args(args)
                .stdin(Stdio::null())
                .output()
        };
        let Ok(protocols) = run(&["-hide_banner", "-protocols"]) else {
            eprintln!("teste RIST pulado: ffmpeg indisponível");
            return;
        };
        if !protocols_listing_has_output(&String::from_utf8_lossy(&protocols.stdout), "rist") {
            eprintln!("teste RIST pulado: ffmpeg sem librist");
            return;
        }
        let has_x264 = run(&["-hide_banner", "-encoders"])
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("libx264"))
            .unwrap_or(false);
        if !has_x264 {
            eprintln!("teste RIST pulado: ffmpeg sem libx264");
            return;
        }

        let port = std::net::UdpSocket::bind("127.0.0.1:0")
            .and_then(|s| s.local_addr())
            .map(|a| a.port())
            .expect("porta livre");

        let source = run(&[
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=320x240:rate=25",
            "-t",
            "1",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-f",
            "matroska",
            "-",
        ])
        .expect("gerar fonte");
        assert!(source.status.success() && !source.stdout.is_empty());

        let out_path = unique_temp_dir("rist").with_extension("ts");
        let _ = std::fs::remove_file(&out_path);
        let mut listener = std::process::Command::new(&bin)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                &format!("rist://@127.0.0.1:{port}"),
                "-c",
                "copy",
                "-t",
                "5",
                "-f",
                "mpegts",
            ])
            .arg(&out_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("listener RIST");
        std::thread::sleep(Duration::from_millis(800));

        let built = build_endpoint(&format!("rist://127.0.0.1:{port}"), "").expect("endpoint");
        let out = ProtocolOutput {
            protocol: built.protocol,
            url: built.url,
            token: built.token,
        };
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            25,
            1000,
            &out,
            &AudioOutputSettings::default(),
        );
        let mut sender = std::process::Command::new(&bin)
            .arg("-re")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("sender RIST");
        {
            use std::io::Write;
            let mut stdin = sender.stdin.take().expect("stdin");
            stdin.write_all(&source.stdout).expect("enviar fonte");
        }
        // Prazo: se o RIST travar no loopback, os dois processos são encerrados em vez de pendurar o teste.
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while std::time::Instant::now() < deadline && sender.try_wait().ok().flatten().is_none() {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = sender.kill();
        let sent = sender.wait_with_output().expect("aguardar envio");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline && listener.try_wait().ok().flatten().is_none() {
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = listener.kill();
        let _ = listener.wait();
        let received = std::fs::read(&out_path).unwrap_or_default();
        let _ = std::fs::remove_file(&out_path);
        assert!(
            sent.status.success(),
            "envio RIST falhou: {}",
            String::from_utf8_lossy(&sent.stderr)
        );
        assert!(
            !received.is_empty() && received[0] == 0x47,
            "receptor RIST não recebeu MPEG-TS ({} bytes)",
            received.len()
        );
    }
}

#[cfg(test)]
mod audio_output_stream_tests {
    use super::*;
    use crate::protocol::{AudioOutputSettings, ChannelLayout};

    fn out(rate: u32, layout: ChannelLayout) -> AudioOutputSettings {
        AudioOutputSettings {
            sample_rate: rate,
            channel_layout: layout,
            ..AudioOutputSettings::default()
        }
    }

    /// Última ocorrência de `flag` (as entradas PCM também têm `-ar`/`-ac`).
    fn value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
        args.iter()
            .rposition(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    }

    fn protocol_out(protocol: OutputProtocol) -> ProtocolOutput {
        ProtocolOutput {
            protocol,
            url: "srt://127.0.0.1:9000".to_string(),
            token: None,
        }
    }

    #[test]
    fn rtmp_stream_clamps_5_1_to_stereo_aac_at_chosen_rate() {
        let audio = out(44_100, ChannelLayout::FivePointOne);
        let args = build_ffmpeg_args(
            "libx264",
            &EncoderSettings::default(),
            &["rtmp://live.example/app/key".to_string()],
            30,
            4500,
            &audio,
        );
        assert_eq!(value(&args, "-c:a"), Some("aac"));
        assert_eq!(value(&args, "-ar"), Some("44100"));
        assert_eq!(value(&args, "-ac"), Some("2"));
        assert!(!args.iter().any(|a| a == "-af"));
    }

    #[test]
    fn srt_stream_uses_aac_and_clamps_channels() {
        let audio = out(48_000, ChannelLayout::SevenPointOne);
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            30,
            3000,
            &protocol_out(OutputProtocol::Srt),
            &audio,
        );
        assert_eq!(value(&args, "-c:a"), Some("aac"));
        assert_eq!(value(&args, "-ac"), Some("2"));
        assert_eq!(value(&args, "-f"), Some("mpegts"));
    }

    #[test]
    fn whip_stream_forces_opus_48k_stereo_even_when_44k_is_chosen() {
        let audio = out(44_100, ChannelLayout::FivePointOne);
        let args = build_ffmpeg_protocol_args(
            "libx264",
            &EncoderSettings::default(),
            30,
            3000,
            &protocol_out(OutputProtocol::Whip),
            &audio,
        );
        assert_eq!(value(&args, "-c:a"), Some("libopus"));
        assert_eq!(value(&args, "-ar"), Some("48000"));
        assert_eq!(value(&args, "-ac"), Some("2"));
        assert!(!args.iter().any(|a| a == "aac"));
        assert_eq!(value(&args, "-f"), Some("whip"));
    }

    #[test]
    fn native_stream_applies_the_same_audio_rules() {
        let audio = out(44_100, ChannelLayout::Mono);
        let args = build_ffmpeg_native_args(
            "libx264",
            &EncoderSettings::default(),
            1280,
            720,
            &VideoSettings::default(),
            3000,
            None,
            true,
            &[],
            &audio,
        );
        // A entrada PCM continua 48 kHz estéreo; a saída segue o que foi escolhido.
        assert_eq!(value(&args, "-ar"), Some("44100"));
        assert_eq!(value(&args, "-ac"), Some("1"));
        assert_eq!(value(&args, "-af"), Some("pan=mono|c0=0.5*c0+0.5*c1"));
    }

    #[test]
    fn engine_normalizes_audio_output_on_set() {
        let mut engine = MultistreamEngine::new();
        let mut settings = out(32_000, ChannelLayout::SevenPointOne);
        engine.set_audio_output(settings.clone());
        assert_eq!(engine.audio_output.sample_rate, 48_000);
        assert_eq!(
            engine.audio_output.channel_layout,
            ChannelLayout::SevenPointOne
        );
        settings.sample_rate = 44_100;
        engine.set_audio_output(settings);
        assert_eq!(engine.audio_output.sample_rate, 44_100);
    }

    fn raw_group(
        cap: usize,
    ) -> (
        PipelineGroup,
        mpsc::Receiver<Bytes>,
        mpsc::Receiver<Bytes>,
        Arc<Mutex<GroupRuntimeState>>,
    ) {
        let (tx, rx) = mpsc::channel(cap);
        let (atx, arx) = mpsc::channel(cap);
        let runtime = Arc::new(Mutex::new(GroupRuntimeState {
            dest_ids: vec!["a".into()],
            orientation: CanvasOrientation::Horizontal,
            state: "live".to_string(),
            started_at: None,
            bytes_sent: 0,
            dropped_input_chunks: 0,
            progress: FfmpegProgress::default(),
            abr: AbrDestinationTelemetry::default(),
            error: None,
            reconnect_attempt: 0,
            reconnect_max: 0,
            down: HashMap::new(),
        }));
        let (abr_settings_tx, _) = watch::channel(DynamicBitrateSettings::default());
        let (stop_tx, _) = watch::channel(false);
        let group = PipelineGroup {
            orientation: CanvasOrientation::Horizontal,
            input_mode: MultistreamInputMode::NativeRaw,
            canvas_size: (2, 2),
            tx,
            audio_tx: Some(atx),
            abr_settings_tx,
            stop_tx,
            task: tokio::spawn(async {}),
            runtime: runtime.clone(),
        };
        (group, rx, arx, runtime)
    }

    #[tokio::test]
    async fn stream_tap_delivers_while_the_engine_is_locked() {
        let mut engine = MultistreamEngine::new();
        let (group, mut rx, mut arx, runtime) = raw_group(2);
        engine.tap.add(&group);
        engine.groups.push(group);
        engine.active = true;
        let tap = engine.tap();
        let engine = AsyncMutex::new(engine);
        let guard = engine.lock().await;

        assert_eq!(tap.wants_frames(), (true, false));
        let frame = Bytes::from(vec![1u8; 16]);
        tap.push_frame(CanvasOrientation::Horizontal, &frame);
        tap.push_audio(&Bytes::from_static(&[0; 8]));
        assert_eq!(
            rx.try_recv().unwrap().as_ptr(),
            frame.as_ptr(),
            "o quadro chega sem cópia"
        );
        assert_eq!(arx.try_recv().unwrap().len(), 8);

        // Tamanho errado e canvas errado não entram; fila cheia conta como descarte.
        tap.push_frame(CanvasOrientation::Horizontal, &Bytes::from_static(&[0; 4]));
        tap.push_frame(CanvasOrientation::Vertical, &frame);
        assert!(rx.try_recv().is_err());
        for _ in 0..3 {
            tap.push_frame(CanvasOrientation::Horizontal, &frame);
        }
        assert_eq!(runtime.lock().unwrap().dropped_input_chunks, 1);

        drop(guard);
        engine.lock().await.stop();
        assert_eq!(tap.wants_frames(), (false, false));
        while rx.try_recv().is_ok() {}
        assert!(rx.is_closed() || rx.recv().await.is_none());
    }

    #[tokio::test]
    async fn stale_native_input_is_dropped_but_webm_packets_are_kept() {
        let fill = || {
            let (tx, rx) = mpsc::channel(16);
            for i in 0..10u8 {
                tx.try_send(Bytes::from(vec![i])).unwrap();
            }
            (tx, rx)
        };
        let (_tx, mut rx) = fill();
        let (_atx, arx) = fill();
        let mut audio = Some(arx);
        drop_stale_input(MultistreamInputMode::NativeRaw, &mut rx, &mut audio);
        assert_eq!(rx.len(), 1);
        assert_eq!(rx.recv().await.unwrap()[0], 9, "fica o quadro mais novo");
        assert_eq!(audio.unwrap().len(), AUDIO_START_BACKLOG);

        let (_tx, mut rx) = fill();
        drop_stale_input(MultistreamInputMode::WebmChunks, &mut rx, &mut None);
        assert_eq!(rx.len(), 10);
    }

    #[tokio::test]
    async fn audio_bridge_starts_from_the_present() {
        let (addr, tx, task) = start_native_audio_bridge(MultistreamInputMode::NativeRaw).await;
        let tx = tx.unwrap();
        for i in 0..100u8 {
            tx.try_send(Bytes::from(vec![i; 4])).unwrap();
        }
        let addr = addr.unwrap();
        let mut sock = tokio::net::TcpStream::connect(addr.trim_start_matches("tcp://"))
            .await
            .unwrap();
        let mut first = [0u8; 4];
        sock.read_exact(&mut first).await.unwrap();
        assert_eq!(first[0], 98, "só os últimos blocos");
        drop(tx);
        let mut rest = Vec::new();
        sock.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, vec![99u8; 4]);
        task.unwrap().await.unwrap();
    }
}

//! Diagnóstico de inicialização, log em disco e aviso nativo em falhas fatais.
//!
//! Em builds release no Windows (`windows_subsystem = "windows"`), `stdout`/`stderr` não têm
//! console anexado. Este módulo garante que toda inicialização, fallback gráfico, erro fatal ou
//! `panic!` seja gravado em `%LOCALAPPDATA%\PrismCast\startup.log` (Linux:
//! `~/.local/share/PrismCast/startup.log`) e, no Windows, exibido ao usuário via `MessageBoxW`
//! quando a interface não consegue abrir.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Quantidade de logs de sessão mantidos em `logs/` (os mais antigos são apagados).
pub const SESSION_LOGS_KEEP: usize = 10;

const MAX_LOG_BYTES: u64 = 256 * 1024;

static LOG_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
static FATAL_DIALOG_SHOWN: AtomicBool = AtomicBool::new(false);

fn log_mutex() -> &'static Mutex<()> {
    LOG_LOCK.get_or_init(|| Mutex::new(()))
}

/// Caminho padrão do arquivo de log de inicialização do PrismCast Studio.
pub fn log_path() -> PathBuf {
    if let Ok(custom) = std::env::var("PRISMCAST_STARTUP_LOG") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(dir) = dirs::data_local_dir() {
        return dir.join("PrismCast").join("startup.log");
    }
    std::env::temp_dir().join("prismcast-startup.log")
}

fn append_to_path(path: &Path, line: &str) {
    let _guard = log_mutex()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    if fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
        let backup = path.with_extension("log.old");
        let _ = fs::rename(path, &backup);
    }

    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}

/// Registra uma linha com timestamp no `startup.log` (nunca falha nem entra em pânico).
pub fn log_line(stage: &str, message: &str) {
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let formatted = format!("[{ts}] [{stage}] {message}");
    append_to_path(&log_path(), &formatted);
}

fn dialogs_suppressed() -> bool {
    std::env::var("PRISMCAST_HEADLESS").as_deref() == Ok("1")
        || std::env::var("PRISMCAST_NO_DIALOG").as_deref() == Ok("1")
        || std::env::args().any(|a| a == "--headless")
}

/// Inicializa o log de sessão e instala o `panic` hook global com persistência em disco
/// e alerta nativo no Windows em caso de pânico não tratado.
pub fn init_startup_diagnostics() {
    let version = env!("CARGO_PKG_VERSION");
    let pid = std::process::id();
    let header = format!(
        "=== PrismCast Studio v{version} | os={} arch={} pid={pid} ===",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    append_to_path(&log_path(), &header);

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current();
        let thread_name = thread.name().unwrap_or("unnamed");
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "desconhecido".to_string());

        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "erro interno sem mensagem".to_string()
        };

        let backtrace = std::backtrace::Backtrace::capture();
        let summary = redact_log_text(&format!(
            "panic na thread '{thread_name}' em {location}: {payload}"
        ));
        log_line("panic", &summary);
        let captured = backtrace.status() == std::backtrace::BacktraceStatus::Captured;
        if captured {
            log_line("panic-bt", &format!("{backtrace}"));
        }
        let bt_text = if captured {
            Some(redact_log_text(&format!("{backtrace}")))
        } else {
            None
        };
        write_crash_report(&summary, bt_text.as_deref());
        eprintln!("[prismcast-panic] {summary}");

        if thread_name == "main" {
            show_fatal_startup_dialog("PrismCast Studio — Erro inesperado", &summary);
        }

        prev_hook(info);
    }));
}

/// Registra um erro fatal de inicialização e, no Windows, exibe uma janela nativa explicando
/// o motivo e o caminho do arquivo de diagnóstico (`startup.log`).
pub fn show_fatal_startup_dialog(title: &str, details: &str) {
    let path = log_path();
    log_line("fatal", details);
    eprintln!("[prismcast-fatal] {title}: {details}");

    if dialogs_suppressed() {
        return;
    }

    if FATAL_DIALOG_SHOWN.swap(true, Ordering::SeqCst) {
        return;
    }

    let body = format_fatal_dialog_body(details, &path);
    show_native_error_box(title, &body);
}

fn format_fatal_dialog_body(details: &str, path: &Path) -> String {
    format!(
        "Não foi possível abrir o PrismCast Studio.\n\n\
         Detalhes:\n{details}\n\n\
         Log completo salvo em:\n{}\n\n\
         Dica: se o problema for driver de vídeo, tente iniciar com a variável de ambiente \
         WGPU_BACKEND=vulkan ou PRISMCAST_RENDERER=glow.",
        path.display()
    )
}

#[cfg(windows)]
fn show_native_error_box(title: &str, body: &str) {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

    let title_w: Vec<u16> = OsStr::new(title).encode_wide().chain(Some(0)).collect();
    let body_w: Vec<u16> = OsStr::new(body).encode_wide().chain(Some(0)).collect();
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(body_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
fn show_native_error_box(_title: &str, _body: &str) {}

// ------------------------------------------------------------------ Logs de sessão e relatórios de falha

static SESSION: OnceLock<SessionLog> = OnceLock::new();

/// Estado do log de sessão instalado como `log::Log` global.
struct SessionLog {
    path: PathBuf,
    file: Mutex<Option<File>>,
}

impl log::Log for SessionLog {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let ts = chrono::Local::now().format("%H:%M:%S%.3f");
        let line = redact_log_text(&format!(
            "[{ts}] {:<5} {}: {}",
            record.level(),
            record.target(),
            record.args()
        ));
        eprintln!("{line}");
        if let Ok(mut guard) = self.file.lock() {
            if let Some(file) = guard.as_mut() {
                let _ = writeln!(file, "{line}");
            }
        }
    }

    fn flush(&self) {
        if let Ok(mut guard) = self.file.lock() {
            if let Some(file) = guard.as_mut() {
                let _ = file.flush();
            }
        }
    }
}

/// Pasta de logs: `<config>/PrismCast/logs` (ou `PRISMCAST_LOGS_DIR`, usada em testes).
pub fn logs_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("PRISMCAST_LOGS_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("PrismCast")
        .join("logs")
}

/// Nível pedido por `PRISMCAST_LOG` (`error`, `warn`, `info`, `debug`, `trace`). Padrão: `info`.
pub fn requested_level() -> log::LevelFilter {
    std::env::var("PRISMCAST_LOG")
        .ok()
        .and_then(|v| v.trim().parse::<log::LevelFilter>().ok())
        .unwrap_or(log::LevelFilter::Info)
}

/// Instala o logger de sessão (arquivo rotativo + stderr). Chamada única no início do processo.
///
/// Cria `logs/prismcast-AAAA-MM-DD_HH-MM-SS.log` e mantém somente os [`SESSION_LOGS_KEEP`] mais
/// recentes. Falhas de disco não impedem o app de abrir: o logger cai para stderr.
pub fn init_session_logging() -> Option<PathBuf> {
    init_session_logging_in(&logs_dir(), requested_level())
}

/// Variante de [`init_session_logging`] com diretório e nível explícitos.
pub fn init_session_logging_in(dir: &Path, level: log::LevelFilter) -> Option<PathBuf> {
    let _ = fs::create_dir_all(dir);
    prune_session_logs(dir, SESSION_LOGS_KEEP);
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let mut path = dir.join(format!("prismcast-{stamp}.log"));
    if path.exists() {
        path = dir.join(format!("prismcast-{stamp}-{}.log", std::process::id()));
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .ok();
    let opened = file.is_some().then(|| path.clone());
    let session = SessionLog {
        path: path.clone(),
        file: Mutex::new(file),
    };
    let _ = SESSION.set(session);
    if let Some(logger) = SESSION.get() {
        if log::set_logger(logger).is_ok() {
            log::set_max_level(level);
        }
    }
    log::info!(
        "PrismCast Studio v{} iniciado (os={}, arch={}, nível={level})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    opened
}

/// Caminho do log da sessão atual, se o logger de arquivo foi aberto.
pub fn current_session_log() -> Option<PathBuf> {
    SESSION.get().map(|s| s.path.clone())
}

/// Remove logs de sessão antigos, mantendo os `keep` mais recentes (nomes ordenam por data).
/// Retorna quantos arquivos foram apagados.
pub fn prune_session_logs(dir: &Path, keep: usize) -> usize {
    let mut names = list_with_prefix(dir, "prismcast-", ".log");
    names.sort();
    let excess = names.len().saturating_sub(keep);
    let mut removed = 0;
    for name in names.into_iter().take(excess) {
        if fs::remove_file(dir.join(&name)).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn list_with_prefix(dir: &Path, prefix: &str, suffix: &str) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(prefix) && n.ends_with(suffix))
        .collect()
}

/// Lista os logs de sessão existentes (mais recentes por último).
pub fn list_session_logs(dir: &Path) -> Vec<PathBuf> {
    let mut names = list_with_prefix(dir, "prismcast-", ".log");
    names.sort();
    names.into_iter().map(|n| dir.join(n)).collect()
}

/// Redige segredos conhecidos por padrão antes de gravar uma linha de log ou relatório:
/// chaves de transmissão (`live_…`, `sk_live_…`), chave no fim de URL RTMP, parâmetros
/// `key=`/`token=` em query strings e tokens `Bearer`.
pub fn redact_log_text(text: &str) -> String {
    static PATTERNS: OnceLock<Vec<(regex_lite::Regex, &'static str)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        let raw: [(&str, &'static str); 4] = [
            (
                r"(?i)\b((?:sk_)?(?:live|test)_)[A-Za-z0-9_\-]{6,}",
                "${1}••••",
            ),
            (
                r"(?i)(rtmps?://[^\s/'\x22]+/[^\s/'\x22]+/)[^\s'\x22]+",
                "${1}••••",
            ),
            (
                r"(?i)([?&](?:key|streamkey|stream_key|token|access_token|password)=)[^\s&'\x22]+",
                "${1}••••",
            ),
            (r"(?i)(bearer\s+)[A-Za-z0-9._~+/\-]+=*", "${1}••••"),
        ];
        raw.iter()
            .filter_map(|(p, r)| regex_lite::Regex::new(p).ok().map(|re| (re, *r)))
            .collect()
    });
    let mut out = text.to_string();
    for (re, rep) in patterns {
        out = re.replace_all(&out, *rep).into_owned();
    }
    out
}

/// Grava `logs/crash-AAAA-MM-DD_HH-MM-SS.txt` com versão, SO, mensagem e backtrace.
/// Nunca falha nem entra em pânico.
pub fn write_crash_report(summary: &str, backtrace: Option<&str>) -> Option<PathBuf> {
    write_crash_report_in(&logs_dir(), summary, backtrace)
}

/// Variante de [`write_crash_report`] com diretório explícito (testes).
pub fn write_crash_report_in(
    dir: &Path,
    summary: &str,
    backtrace: Option<&str>,
) -> Option<PathBuf> {
    fs::create_dir_all(dir).ok()?;
    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let path = dir.join(format!("crash-{stamp}-{}.txt", std::process::id()));
    let body = format!(
        "PrismCast Studio — relatório de falha\n\
         versão: {}\n\
         sistema: {} ({})\n\
         data: {}\n\
         log da sessão: {}\n\n\
         Mensagem:\n{}\n\n\
         Backtrace:\n{}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
        current_session_log()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(indisponível)".to_string()),
        redact_log_text(summary),
        backtrace
            .map(redact_log_text)
            .unwrap_or_else(|| "(backtrace não capturado; use RUST_BACKTRACE=1)".to_string()),
    );
    fs::write(&path, body).ok()?;
    Some(path)
}

/// Relatórios de falha existentes, do mais recente para o mais antigo.
pub fn list_crash_reports(dir: &Path) -> Vec<PathBuf> {
    let mut names = list_with_prefix(dir, "crash-", ".txt");
    names.sort();
    names.reverse();
    names.into_iter().map(|n| dir.join(n)).collect()
}

const CRASH_SEEN_MARKER: &str = ".crash-seen";

/// Relatório de uma falha da sessão anterior que o usuário ainda não viu (ou `None`).
pub fn pending_crash_report(dir: &Path) -> Option<PathBuf> {
    let latest = list_crash_reports(dir).into_iter().next()?;
    let name = latest.file_name()?.to_string_lossy().into_owned();
    let seen = fs::read_to_string(dir.join(CRASH_SEEN_MARKER)).unwrap_or_default();
    (seen.trim() != name).then_some(latest)
}

/// Marca um relatório como visto para não reexibir o aviso no próximo início.
pub fn mark_crash_seen(dir: &Path, report: &Path) {
    if let Some(name) = report.file_name() {
        let _ = fs::write(
            dir.join(CRASH_SEEN_MARKER),
            name.to_string_lossy().as_bytes(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_and_rotate_startup_log() {
        let dir = std::env::temp_dir().join(format!(
            "prismcast-startup-log-test-{}",
            uuid::Uuid::new_v4()
        ));
        let path = dir.join("startup.log");

        append_to_path(&path, "linha 1");
        append_to_path(&path, "linha 2");
        let content = fs::read_to_string(&path).expect("ler startup.log");
        assert!(content.contains("linha 1"));
        assert!(content.contains("linha 2"));

        // Simula rotação quando o arquivo excede MAX_LOG_BYTES
        let big = vec![b'x'; (MAX_LOG_BYTES as usize) + 64];
        fs::write(&path, big).expect("escrever log grande");
        append_to_path(&path, "apos rotacao");

        let rotated = fs::read_to_string(&path).expect("ler log rotacionado");
        assert!(rotated.contains("apos rotacao"));
        assert!(rotated.len() < 128);
        assert!(path.with_extension("log.old").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fatal_dialog_body_contains_details_and_path() {
        let p = PathBuf::from("/tmp/PrismCast/startup.log");
        let body = format_fatal_dialog_body("falha DX12", &p);
        assert!(body.contains("falha DX12"));
        assert!(body.contains("startup.log"));
        assert!(body.contains("PRISMCAST_RENDERER=glow"));
    }

    #[test]
    fn redact_log_text_hides_stream_keys_and_tokens() {
        let line = "rtmp://live.example.com/app/live_123456789_abcdef key=sk_live_ABCDEF123456 \
                    https://x.test/cb?token=SECRETVALUE&a=1 Authorization: Bearer abc.def-ghi=";
        let out = redact_log_text(line);
        assert!(!out.contains("live_123456789_abcdef"), "{out}");
        assert!(!out.contains("ABCDEF123456"), "{out}");
        assert!(!out.contains("SECRETVALUE"), "{out}");
        assert!(!out.contains("abc.def-ghi"), "{out}");
        assert!(out.contains("rtmp://live.example.com/app/"), "{out}");
        assert!(out.contains("a=1"), "{out}");
        assert_eq!(redact_log_text("nada sensível aqui"), "nada sensível aqui");
    }

    #[test]
    fn session_logs_are_pruned_to_keep_most_recent() {
        let dir = std::env::temp_dir().join(format!("prismcast-prune-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("criar pasta");
        for i in 0..13 {
            fs::write(
                dir.join(format!("prismcast-2026-01-{:02}_00-00-00.log", i + 1)),
                "x",
            )
            .expect("escrever");
        }
        assert_eq!(prune_session_logs(&dir, 10), 3);
        let left = list_session_logs(&dir);
        assert_eq!(left.len(), 10);
        assert!(left[0].ends_with("prismcast-2026-01-04_00-00-00.log"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_report_is_written_and_seen_once() {
        let dir = std::env::temp_dir().join(format!("prismcast-crash-{}", uuid::Uuid::new_v4()));
        assert!(pending_crash_report(&dir).is_none());
        let report = write_crash_report_in(&dir, "panic em teste: live_SEGREDO123456", None)
            .expect("gravar relatório");
        let text = fs::read_to_string(&report).expect("ler relatório");
        assert!(text.contains("panic em teste"));
        assert!(!text.contains("SEGREDO123456"));
        assert_eq!(
            pending_crash_report(&dir).as_deref(),
            Some(report.as_path())
        );
        mark_crash_seen(&dir, &report);
        assert!(pending_crash_report(&dir).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}

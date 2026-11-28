//! Diagnóstico de inicialização, log em disco e aviso nativo em falhas fatais.
//!
//! Em builds release no Windows (`windows_subsystem = "windows"`), `stdout`/`stderr` não têm
//! console anexado. Este módulo garante que toda inicialização, fallback gráfico, erro fatal ou
//! `panic!` seja gravado em `%LOCALAPPDATA%\PrismCast\startup.log` (Linux:
//! `~/.local/share/PrismCast/startup.log`) e, no Windows, exibido ao usuário via `MessageBoxW`
//! quando a interface não consegue abrir.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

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
        let summary = format!("panic na thread '{thread_name}' em {location}: {payload}");
        log_line("panic", &summary);
        if backtrace.status() == std::backtrace::BacktraceStatus::Captured {
            log_line("panic-bt", &format!("{backtrace}"));
        }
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
}

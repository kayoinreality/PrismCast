#![cfg_attr(
    all(not(debug_assertions), feature = "native-ui"),
    windows_subsystem = "windows"
)]

use prismcast_core::{
    protocol::RUST_RPC_PORT,
    rpc::{generate_session_token, run_rpc_server, AppEngine, RpcServerConfig},
    startup_log,
};
use std::io::Read;
use std::process::ExitCode;
use tokio_util::sync::CancellationToken;

#[tokio::main]
async fn main() -> ExitCode {
    // macOS: o gerenciador de atalhos globais precisa ser criado na thread principal, antes do
    // run loop do eframe (que entrega os eventos Carbon). O corpo de `main` roda nessa thread.
    #[cfg(target_os = "macos")]
    prismcast_core::hotkeys::init_main_thread_manager();
    startup_log::init_startup_diagnostics();
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    // Log de sessão com arquivo rotativo em `logs/` (stderr incluso); substitui o env_logger.
    startup_log::init_session_logging();
    // .exe portátil com FFmpeg embutido: extrai em segundo plano para o primeiro probe não esperar.
    if prismcast_core::ffmpeg_embed::is_embedded() {
        std::thread::spawn(|| {
            let _ = prismcast_core::ffmpeg_embed::ensure_extracted();
        });
    }

    let port = std::env::var("PRISMCAST_RPC_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(RUST_RPC_PORT);

    let token = std::env::var("PRISMCAST_RPC_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(generate_session_token);

    println!("====================================================");
    println!(
        " PrismCast Studio v{} — 100% Rust Native Studio",
        env!("CARGO_PKG_VERSION")
    );
    println!(" RPC / Event Bridge listening on 127.0.0.1:{}", port);
    println!("====================================================");

    #[cfg(feature = "native-ui")]
    let headless = std::env::var("PRISMCAST_HEADLESS").as_deref() == Ok("1")
        || std::env::args().any(|a| a == "--headless");

    #[cfg(feature = "native-ui")]
    let engine = if headless {
        startup_log::log_line("startup", "Iniciando AppEngine em modo headless");
        AppEngine::new()
    } else {
        startup_log::log_line(
            "startup",
            "Iniciando AppEngine (pipeline GPU/DXGI adiado para após abertura da UI)",
        );
        AppEngine::new_deferred_gpu()
    };

    #[cfg(not(feature = "native-ui"))]
    let engine = {
        startup_log::log_line("startup", "Iniciando AppEngine (build sem native-ui)");
        AppEngine::new()
    };

    let shutdown = CancellationToken::new();

    // Encerra graciosamente em Ctrl+C / SIGTERM ou quando o stdin do processo pai fecha (EOF).
    let shutdown_sig = shutdown.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        shutdown_sig.cancel();
    });

    if std::env::var("PRISMCAST_WATCH_STDIN").as_deref() == Ok("1") {
        let shutdown_stdin = shutdown.clone();
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; 64];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => {
                        shutdown_stdin.cancel();
                        break;
                    }
                    Ok(_) => {}
                }
            }
        });
    }

    #[cfg(feature = "native-ui")]
    if !headless {
        let eng_rpc = engine.clone();
        let shutdown_rpc = shutdown.clone();
        tokio::spawn(async move {
            let _ = run_rpc_server(eng_rpc, RpcServerConfig { port, token }, shutdown_rpc).await;
        });

        let rt_handle = tokio::runtime::Handle::current();
        let exit_code = match prismcast_core::native_ui::run_native_app(engine.clone(), rt_handle) {
            Ok(()) => {
                startup_log::log_line("shutdown", "Interface nativa encerrada normalmente");
                ExitCode::SUCCESS
            }
            Err(err) => {
                startup_log::show_fatal_startup_dialog("PrismCast Studio — Falha ao iniciar", &err);
                ExitCode::FAILURE
            }
        };
        shutdown.cancel();
        engine.shutdown().await;
        return exit_code;
    }

    let exit_code = match run_rpc_server(
        engine.clone(),
        RpcServerConfig { port, token },
        shutdown.clone(),
    )
    .await
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            startup_log::log_line("rpc", &format!("Erro no servidor RPC: {err}"));
            eprintln!("[prismcast-rust] {err}");
            ExitCode::FAILURE
        }
    };

    engine.shutdown().await;
    exit_code
}

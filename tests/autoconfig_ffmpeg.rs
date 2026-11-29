//! Teste de integração do assistente de auto-configuração contra o FFmpeg real.
//!
//! Não toca em serviços externos: sobe um receptor RTMP local (`ffmpeg -listen 1`) e mede um
//! degrau de teste contra ele. Pula silenciosamente se o FFmpeg não estiver instalado.

use prismcast_core::autoconfig::{probe_hardware, run_step};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn ffmpeg_available() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("porta livre")
}

#[tokio::test]
async fn bandwidth_step_measures_local_rtmp_stream() {
    if !ffmpeg_available() {
        eprintln!("ffmpeg ausente: teste ignorado");
        return;
    }
    let port = free_port();
    let url = format!("rtmp://127.0.0.1:{port}/live/teste");
    let mut receiver = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-listen",
            "1",
            "-i",
            &url,
            "-t",
            "14",
            "-f",
            "null",
            "-",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("iniciar receptor");
    tokio::time::sleep(Duration::from_millis(1200)).await;

    let cancel = CancellationToken::new();
    let result = run_step("ffmpeg", "libx264", &url, "", 1500, &cancel).await;
    let _ = receiver.kill();
    let _ = receiver.wait();

    let step = result.expect("degrau de teste local");
    assert_eq!(step.target_kbps, 1500);
    assert!(step.achieved_kbps > 300.0, "vazão medida: {step:?}");
    assert!(step.speed > 0.0, "speed medido: {step:?}");
}

#[tokio::test]
async fn cancelling_a_step_stops_ffmpeg_quickly() {
    if !ffmpeg_available() {
        return;
    }
    let port = free_port();
    let url = format!("rtmp://127.0.0.1:{port}/live/cancel");
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        token.cancel();
    });
    let started = std::time::Instant::now();
    // Sem receptor a conexão falha; o cancelamento deve encerrar o teste sem esperar o degrau.
    let res = run_step("ffmpeg", "libx264", &url, "", 1500, &cancel).await;
    let _ = handle.await;
    assert!(res.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(12),
        "{:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn hardware_probe_reports_threads_and_speed() {
    if !ffmpeg_available() {
        return;
    }
    let probe = probe_hardware("ffmpeg", vec!["libx264".to_string()]).await;
    assert!(probe.cpu_threads >= 1);
    assert_eq!(probe.encoder_name, "libx264");
    assert!(!probe.hardware);
    assert!(probe.speed_1080p60.is_some_and(|s| s > 0.0), "{probe:?}");
}

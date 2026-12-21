//! Pipes de stdin/stdout/stderr para processos filhos que ficam abertos por muito tempo
//! (FFmpeg de transmissão e gravação, captura de áudio).
//!
//! No Windows, os pipes de `tokio::process` são lidos com I/O síncrona numa thread de bloqueio,
//! sobre um handle aberto em modo overlapped. Se essa leitura voltar ainda pendente, o std do
//! Rust aborta o processo inteiro ("operation failed to complete synchronously", rust#81357):
//! o PrismCast fechava sozinho no meio da transmissão. Aqui o lado do PrismCast é um named pipe
//! do tokio, com I/O overlapped de verdade pela IOCP, sem espera síncrona. O filho recebe a outra
//! ponta como um handle comum. Fora do Windows, usa os pipes normais do tokio.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::{Child, Command};

/// Ponta de leitura (stdout ou stderr do filho).
pub type PipeReader = Box<dyn AsyncRead + Send + Unpin>;

/// Quais pipes abrir. Os que ficarem `false` não são tocados: valem o que o `Command` já tiver.
#[derive(Debug, Clone, Copy, Default)]
pub struct Pipes {
    pub stdin: bool,
    pub stdout: bool,
    pub stderr: bool,
}

/// Ponta de escrita (stdin do filho). `shutdown` fecha o pipe, e o filho vê fim de arquivo.
pub struct PipeWriter {
    inner: Option<Box<dyn AsyncWrite + Send + Unpin>>,
}

impl PipeWriter {
    fn new(inner: Box<dyn AsyncWrite + Send + Unpin>) -> Self {
        Self { inner: Some(inner) }
    }
}

/// Buffer do stdin do filho. Um quadro 1080p BGRA tem ~8 MiB: com os 64 KiB de fábrica cada
/// quadro custava ~130 trocas de contexto; com 1 MiB, cerca de 8.
#[cfg(any(windows, target_os = "linux"))]
const STDIN_BUFFER: u32 = 1024 * 1024;
#[cfg(windows)]
const READ_BUFFER: u32 = 256 * 1024;

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "pipe fechado")
}

impl AsyncWrite for PipeWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.inner.as_mut() {
            Some(w) => Pin::new(w).poll_write(cx, buf),
            None => Poll::Ready(Err(closed())),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.inner.as_mut() {
            Some(w) => Pin::new(w).poll_flush(cx),
            None => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let Some(w) = self.inner.as_mut() else {
            return Poll::Ready(Ok(()));
        };
        let res = std::task::ready!(Pin::new(w).poll_shutdown(cx));
        // Soltar o handle é o que entrega o fim de arquivo ao filho.
        self.inner = None;
        Poll::Ready(res)
    }
}

/// Pipes do filho, já abertos.
#[derive(Default)]
pub struct ChildPipes {
    pub stdin: Option<PipeWriter>,
    pub stdout: Option<PipeReader>,
    pub stderr: Option<PipeReader>,
}

/// Inicia `cmd` com os pipes pedidos.
pub async fn spawn(cmd: &mut Command, want: Pipes) -> io::Result<(Child, ChildPipes)> {
    imp::spawn(cmd, want).await
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    use std::process::Stdio;

    /// Aumenta o buffer do pipe. Se o sistema recusar (limite do usuário), fica o de fábrica.
    #[cfg(target_os = "linux")]
    fn widen(pipe: &tokio::process::ChildStdin) {
        use std::os::fd::AsRawFd;
        // SAFETY: o descritor é válido enquanto `pipe` existir, e F_SETPIPE_SZ só muda o buffer.
        unsafe {
            libc::fcntl(pipe.as_raw_fd(), libc::F_SETPIPE_SZ, STDIN_BUFFER as i32);
        }
    }

    pub async fn spawn(cmd: &mut Command, want: Pipes) -> io::Result<(Child, ChildPipes)> {
        if want.stdin {
            cmd.stdin(Stdio::piped());
        }
        if want.stdout {
            cmd.stdout(Stdio::piped());
        }
        if want.stderr {
            cmd.stderr(Stdio::piped());
        }
        let mut child = cmd.spawn()?;
        #[cfg(target_os = "linux")]
        if let Some(stdin) = &child.stdin {
            widen(stdin);
        }
        let pipes = ChildPipes {
            stdin: child
                .stdin
                .take()
                .map(|w| PipeWriter::new(Box::new(w) as Box<dyn AsyncWrite + Send + Unpin>)),
            stdout: child.stdout.take().map(|r| Box::new(r) as PipeReader),
            stderr: child.stderr.take().map(|r| Box::new(r) as PipeReader),
        };
        Ok((child, pipes))
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::process::Stdio;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    /// Cria um named pipe de uma instância só. `parent_reads` diz o sentido: o PrismCast lê
    /// (stdout/stderr) ou escreve (stdin). Devolve a ponta do PrismCast e a do filho.
    async fn pair(parent_reads: bool) -> io::Result<(NamedPipeServer, File)> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let name = format!(
            r"\\.\pipe\prismcast-{}-{}-{nanos}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        );
        let server = ServerOptions::new()
            .first_pipe_instance(true)
            .max_instances(1)
            .reject_remote_clients(true)
            .pipe_mode(PipeMode::Byte)
            .access_inbound(parent_reads)
            .access_outbound(!parent_reads)
            .in_buffer_size(READ_BUFFER)
            .out_buffer_size(STDIN_BUFFER)
            .create(&name)?;
        // O filho usa a ponta cliente como um arquivo comum (síncrono): é o que ele espera.
        let client = OpenOptions::new()
            .read(!parent_reads)
            .write(parent_reads)
            .open(&name)?;
        // O cliente já está ligado: isto volta na hora, mas é o que faz o tokio começar a ler.
        server.connect().await?;
        Ok((server, client))
    }

    async fn maybe_pair(
        wanted: bool,
        parent_reads: bool,
    ) -> io::Result<Option<(NamedPipeServer, File)>> {
        if wanted {
            pair(parent_reads).await.map(Some)
        } else {
            Ok(None)
        }
    }

    pub async fn spawn(cmd: &mut Command, want: Pipes) -> io::Result<(Child, ChildPipes)> {
        let stdin = maybe_pair(want.stdin, false).await?;
        let stdout = maybe_pair(want.stdout, true).await?;
        let stderr = maybe_pair(want.stderr, true).await?;

        let mut pipes = ChildPipes::default();
        if let Some((server, client)) = stdin {
            cmd.stdin(Stdio::from(client));
            pipes.stdin = Some(PipeWriter::new(Box::new(server)));
        }
        if let Some((server, client)) = stdout {
            cmd.stdout(Stdio::from(client));
            pipes.stdout = Some(Box::new(server));
        }
        if let Some((server, client)) = stderr {
            cmd.stderr(Stdio::from(client));
            pipes.stderr = Some(Box::new(server));
        }

        let spawned = cmd.spawn();
        // O `Command` guarda as pontas do filho: se ficassem abertas aqui, o PrismCast nunca
        // veria o fim de arquivo quando o filho terminasse.
        if want.stdin {
            cmd.stdin(Stdio::null());
        }
        if want.stdout {
            cmd.stdout(Stdio::null());
        }
        if want.stderr {
            cmd.stderr(Stdio::null());
        }
        Ok((spawned?, pipes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn echo_command() -> Command {
        // Copia stdin para stdout e escreve uma linha em stderr.
        #[cfg(windows)]
        {
            let mut c = Command::new("powershell");
            c.args([
                "-NoProfile",
                "-Command",
                "[Console]::Error.WriteLine('err-ok'); $i=[Console]::OpenStandardInput(); $o=[Console]::OpenStandardOutput(); $i.CopyTo($o)",
            ]);
            c
        }
        #[cfg(not(windows))]
        {
            let mut c = Command::new("sh");
            c.args(["-c", "echo err-ok >&2; exec cat"]);
            c
        }
    }

    #[tokio::test]
    async fn roundtrip_reaches_eof_after_shutdown_and_exit() {
        let mut cmd = echo_command();
        let (mut child, pipes) = spawn(
            &mut cmd,
            Pipes {
                stdin: true,
                stdout: true,
                stderr: true,
            },
        )
        .await
        .expect("spawn");
        let mut stdin = pipes.stdin.expect("stdin");
        let mut stdout = pipes.stdout.expect("stdout");
        let mut stderr = pipes.stderr.expect("stderr");

        let payload: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let to_send = payload.clone();
        let writer = tokio::spawn(async move {
            stdin.write_all(&to_send).await.expect("write");
            stdin.shutdown().await.expect("shutdown");
        });
        let mut got = Vec::new();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            stdout.read_to_end(&mut got),
        )
        .await;
        assert!(read.is_ok(), "stdout nunca chegou ao fim de arquivo");
        writer.await.unwrap();
        assert_eq!(got, payload);

        let mut err = String::new();
        stderr.read_to_string(&mut err).await.unwrap();
        assert!(err.contains("err-ok"), "stderr: {err:?}");
        assert!(child.wait().await.unwrap().success());
    }

    #[tokio::test]
    async fn killed_child_ends_reads_without_aborting() {
        let mut cmd = echo_command();
        let (mut child, pipes) = spawn(
            &mut cmd,
            Pipes {
                stdin: true,
                stdout: true,
                stderr: false,
            },
        )
        .await
        .expect("spawn");
        let _stdin = pipes.stdin.expect("stdin");
        let mut stdout = pipes.stdout.expect("stdout");
        let reader = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        child.kill().await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), reader)
            .await
            .expect("a leitura não terminou depois do kill")
            .unwrap();
    }
}

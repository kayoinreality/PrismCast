//! FFmpeg embutido no executável (feature `embed-ffmpeg`, usada no `.exe` portátil avulso).
//!
//! O binário vai dentro do executável e é extraído uma vez para a pasta de dados local do usuário
//! (`<data_local>/PrismCast/ffmpeg/<versão>-<tamanho>/ffmpeg(.exe)`). A escrita é atômica
//! (arquivo temporário + rename), então uma extração interrompida nunca deixa um binário pela metade.
//! Sem a feature, [`ensure_extracted`] devolve sempre `None`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[cfg(feature = "embed-ffmpeg")]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/ffmpeg_embed_gen.rs"));
}

/// Nome do binário no SO atual.
pub fn binary_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// Diretório versionado onde o binário embutido é extraído dentro de `base`.
pub fn extract_dir(base: &Path, len: u64) -> PathBuf {
    base.join("PrismCast")
        .join("ffmpeg")
        .join(format!("{}-{len}", env!("CARGO_PKG_VERSION")))
}

/// Grava `bytes` em `dir/name` de forma atômica, reaproveitando um arquivo já extraído
/// com o mesmo tamanho. Devolve o caminho final.
pub fn extract_to(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let target = dir.join(name);
    if let Ok(meta) = std::fs::metadata(&target) {
        if meta.is_file() && meta.len() == bytes.len() as u64 {
            return Ok(target);
        }
    }
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    match std::fs::rename(&tmp, &target) {
        Ok(()) => Ok(target),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            // Outra instância pode ter terminado a extração primeiro.
            match std::fs::metadata(&target) {
                Ok(m) if m.len() == bytes.len() as u64 => Ok(target),
                _ => Err(e),
            }
        }
    }
}

/// `true` quando este executável traz o FFmpeg embutido.
pub fn is_embedded() -> bool {
    cfg!(feature = "embed-ffmpeg")
}

/// Extrai (uma vez por processo) o FFmpeg embutido e devolve o caminho; `None` sem a feature
/// ou se a extração falhar (o erro vai para o log de inicialização).
pub fn ensure_extracted() -> Option<PathBuf> {
    static CACHE: OnceLock<Option<PathBuf>> = OnceLock::new();
    CACHE.get_or_init(extract_now).clone()
}

#[cfg(feature = "embed-ffmpeg")]
fn extract_now() -> Option<PathBuf> {
    let base = dirs::data_local_dir().or_else(|| {
        std::env::current_exe()
            .ok()?
            .parent()
            .map(Path::to_path_buf)
    })?;
    let dir = extract_dir(&base, generated::FFMPEG_LEN);
    match extract_to(&dir, binary_name(), generated::FFMPEG_BYTES) {
        Ok(path) => Some(path),
        Err(e) => {
            crate::startup_log::log_line(
                "ffmpeg",
                &format!(
                    "Falha ao extrair o FFmpeg embutido em {}: {e}",
                    dir.display()
                ),
            );
            None
        }
    }
}

#[cfg(not(feature = "embed-ffmpeg"))]
fn extract_now() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_is_atomic_and_reused() {
        let base = std::env::temp_dir().join(format!("prismcast-ffembed-{}", uuid::Uuid::new_v4()));
        let dir = extract_dir(&base, 5);
        let p = extract_to(&dir, "ffmpeg", b"hello").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"hello");
        // Mesmo tamanho: reaproveita sem regravar.
        let again = extract_to(&dir, "ffmpeg", b"world").unwrap();
        assert_eq!(again, p);
        assert_eq!(std::fs::read(&p).unwrap(), b"hello");
        // Tamanho diferente: substitui.
        extract_to(&dir, "ffmpeg", b"longer!").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"longer!");
        let leftovers = std::fs::read_dir(&dir)
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == "tmp")
            })
            .count();
        assert_eq!(leftovers, 0);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn without_feature_nothing_is_extracted() {
        if !is_embedded() {
            assert!(ensure_extracted().is_none());
        }
    }
}

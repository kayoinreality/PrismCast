//! Transporte de quadros e PCM entre o compositor/mixer e os encoders.
//!
//! Um quadro 1080p BGRA ocupa ~8 MiB. Antes, cada saída ativa (gravação, cada grupo de
//! transmissão, câmera virtual, NDI) fazia a própria cópia, às vezes duas, e cada cópia era uma
//! alocação nova: com transmissão e gravação a 60 fps eram ~2 GB/s de memória copiada e devolvida
//! ao sistema. Aqui o quadro é copiado uma vez por tick, para um buffer reaproveitado, e as saídas
//! dividem a mesma cópia por contagem de referência ([`Bytes`]).

use bytes::Bytes;
use std::sync::{Arc, Mutex, MutexGuard};

/// Buffers livres guardados por padrão. Os buffers em uso não contam: quem limita esses é o
/// tamanho das filas de cada saída.
const DEFAULT_MAX_FREE: usize = 6;

/// Reserva de buffers de quadro. Quando a última saída solta o quadro, o buffer volta para cá.
#[derive(Debug)]
pub struct FramePool {
    free: Mutex<Vec<Vec<u8>>>,
    max_free: usize,
}

impl Default for FramePool {
    fn default() -> Self {
        Self::with_max_free(DEFAULT_MAX_FREE)
    }
}

/// Buffer emprestado da reserva; volta para ela ao ser solto.
struct Pooled {
    buf: Vec<u8>,
    pool: Arc<FramePool>,
}

impl AsRef<[u8]> for Pooled {
    fn as_ref(&self) -> &[u8] {
        &self.buf
    }
}

impl Drop for Pooled {
    fn drop(&mut self) {
        self.pool.give_back(std::mem::take(&mut self.buf));
    }
}

impl FramePool {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn with_max_free(max_free: usize) -> Self {
        Self {
            free: Mutex::new(Vec::new()),
            max_free,
        }
    }

    fn free(&self) -> MutexGuard<'_, Vec<Vec<u8>>> {
        self.free.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Copia `src` para um buffer da reserva e devolve um quadro compartilhável.
    pub fn copy(self: &Arc<Self>, src: &[u8]) -> Bytes {
        if src.is_empty() {
            return Bytes::new();
        }
        let mut buf = self.take(src.len());
        buf.clear();
        buf.extend_from_slice(src);
        Bytes::from_owner(Pooled {
            buf,
            pool: self.clone(),
        })
    }

    /// Buffer com capacidade próxima de `len`. Um muito maior (resolução antiga) não serve:
    /// ficaria preso guardando memória que ninguém usa.
    fn take(&self, len: usize) -> Vec<u8> {
        let mut free = self.free();
        let fits = |cap: usize| cap >= len && cap / 2 <= len;
        match free.iter().rposition(|b| fits(b.capacity())) {
            Some(idx) => free.swap_remove(idx),
            None => {
                // Mudou de resolução: os buffers do tamanho antigo não voltam a ser usados.
                free.retain(|b| fits(b.capacity()));
                drop(free);
                Vec::with_capacity(len)
            }
        }
    }

    fn give_back(&self, buf: Vec<u8>) {
        let mut free = self.free();
        if free.len() < self.max_free {
            free.push(buf);
        }
    }

    /// Devolve ao sistema a memória dos buffers livres (nenhuma saída ativa).
    pub fn trim(&self) {
        let freed = std::mem::take(&mut *self.free());
        drop(freed);
    }

    /// Quantidade de buffers livres na reserva.
    pub fn free_len(&self) -> usize {
        self.free().len()
    }
}

/// Converte PCM f32 intercalado em bytes little-endian (`f32le`) para o FFmpeg. Amostras inválidas
/// viram silêncio e o resto fica em [-1, 1].
pub fn pcm_to_bytes(pcm: &[f32]) -> Bytes {
    let mut out = Vec::with_capacity(pcm.len() * 4);
    for &sample in pcm {
        let safe = if sample.is_finite() {
            sample.clamp(-1.0, 1.0)
        } else {
            0.0
        };
        out.extend_from_slice(&safe.to_le_bytes());
    }
    Bytes::from(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_returns_to_the_pool_only_after_the_last_output_drops_it() {
        let pool = FramePool::new();
        let frame = pool.copy(&[7u8; 4096]);
        let (record, stream) = (frame.clone(), frame.clone());
        assert_eq!(
            record.as_ptr(),
            stream.as_ptr(),
            "saídas dividem a mesma cópia"
        );
        drop(frame);
        drop(record);
        assert_eq!(pool.free_len(), 0, "ainda em uso pela transmissão");
        let ptr = stream.as_ptr();
        drop(stream);
        assert_eq!(pool.free_len(), 1);

        let next = pool.copy(&[9u8; 4096]);
        assert_eq!(next.as_ptr(), ptr, "o buffer foi reaproveitado");
        assert!(next.iter().all(|&b| b == 9));
        assert_eq!(pool.free_len(), 0);
    }

    #[test]
    fn pool_drops_buffers_of_an_old_resolution_and_respects_the_limit() {
        let pool = Arc::new(FramePool::with_max_free(2));
        let big: Vec<_> = (0..4).map(|_| pool.copy(&[1u8; 64_000])).collect();
        drop(big);
        assert_eq!(pool.free_len(), 2);
        let small = pool.copy(&[2u8; 1_000]);
        assert_eq!(small.len(), 1_000);
        assert_eq!(pool.free_len(), 0, "buffers grandes demais são liberados");
        drop(small);
        assert_eq!(pool.free_len(), 1);
        pool.trim();
        assert_eq!(pool.free_len(), 0);
    }

    #[test]
    fn pcm_bytes_are_finite_and_in_range() {
        let bytes = pcm_to_bytes(&[0.5, 2.0, -3.0, f32::NAN]);
        let back: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        assert_eq!(back, vec![0.5, 1.0, -1.0, 0.0]);
    }
}
